//! What toca changes on disk, shared by every tab: the files cut or copied, the copy or move
//! in progress, and the changes Ctrl+Z takes back. A tab can close mid-copy; this can't.

use std::{
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::Duration,
};

use crate::{
    activity::{self, Activity, Unit},
    clipboard,
};
use futures::StreamExt;
use gpui::{App, AppContext, ClipboardItem, Context, Entity, EntityId, EventEmitter, Global, SharedString, Task};
use toca_core::{
    archive, fmt,
    ops::{self, Done, Mode, Partial, Progress, Undo},
    trash::{self, Trash},
};

const NOTICE_TIME: Duration = Duration::from_secs(4);
const PROGRESS_EVERY: Duration = Duration::from_millis(100);
const UNDO_DEPTH: usize = 50;

pub struct Ops(pub Entity<FileOps>);

impl Global for Ops {}

/// Quits, first stopping a copy or move in progress and letting it put its unfinished file in
/// the trash.
pub fn quit(cx: &mut App) {
    if may_close(cx) {
        cx.quit();
    }
}

/// Whether the window can close now. With a copy running it can't yet: the copy is stopped,
/// and the app quits once it has cleaned up.
pub fn may_close(cx: &mut App) -> bool {
    let ops = cx.global::<Ops>().0.clone();
    ops.update(cx, |ops, cx| {
        let Some(job) = &ops.job else { return true };
        let what = match job.work {
            Work::Transfer(_) => "the copy",
            Work::Extract => "the extraction",
        };
        let line = format!("Stopping {what} before quitting…");
        ops.stop();
        ops.quit_when_done = true;
        ops.tell(line, cx);
        false
    })
}

pub fn init(cx: &mut App) {
    let ops = cx.new(|_| FileOps {
        clipboard: None,
        copies: Arc::default(),
        offering: None,
        undo: Vec::new(),
        job: None,
        notice: None,
        _notice: None,
        busy: false,
        quit_when_done: false,
        home_trash: Trash::home(),
        _removing: None,
    });
    cx.set_global(Ops(ops));
}

/// Files waiting to be pasted, and the text written to the system clipboard for them: when
/// the clipboard holds something else by paste time, something newer was copied.
struct Clip {
    mode: Mode,
    paths: Vec<PathBuf>,
    text: String,
    /// The same paths, to look one up as each row is drawn.
    cut: std::collections::HashSet<PathBuf>,
}

/// What the job going on does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Work {
    Transfer(Mode),
    Extract,
}

pub struct Job {
    pub work: Work,
    pub label: String,
    pub progress: Progress,
    cancel: Arc<AtomicBool>,
    _progress: Task<()>,
    _work: Task<()>,
}

pub enum OpsEvent {
    /// These paths are new or back: a tab showing their folder reads it and selects them.
    Placed(Vec<PathBuf>),
    /// Files went away, as to the trash: search results may list them still.
    Changed,
    /// Files or folders moved or renamed, each from the first path to the second: a tab inside
    /// a folder that moved follows it.
    Moved(Vec<(PathBuf, PathBuf)>),
    /// An archive wants a password, which the tab `asker` that asked to take it apart asks
    /// for; `rest` were picked with it and not reached yet. `wrong` when one was given.
    Locked { asker: EntityId, archive: PathBuf, rest: Vec<PathBuf>, wrong: bool },
}

impl EventEmitter<OpsEvent> for FileOps {}

pub struct FileOps {
    clipboard: Option<Clip>,
    /// Counts the cuts and copies, so one still being put on the clipboard gives way to a
    /// later one.
    copies: Arc<AtomicU64>,
    /// The cut or copy still on its way to the desktop's clipboard, which holds what was
    /// before it until then: a paste meanwhile goes by toca's own.
    offering: Option<u64>,
    undo: Vec<Undo>,
    pub job: Option<Job>,
    /// The latest outcome, for the status bar of whichever tab is showing.
    pub notice: Option<SharedString>,
    _notice: Option<Task<()>>,
    /// An undo or a trash is running; another one waits rather than interleave with it.
    busy: bool,
    /// Quitting waits for a stopped copy to clean up, or a half-written file would be left
    /// under its final name.
    quit_when_done: bool,
    home_trash: Trash,
    /// Says how far a trash or a deletion of several items has got, while it runs.
    _removing: Option<Task<()>>,
}

/// What an extraction did: each archive taken apart and where it went, the one it stopped at
/// and why, and those after it that it didn't reach.
struct Extraction {
    made: Vec<(PathBuf, PathBuf)>,
    unfinished: Option<(PathBuf, archive::Unfinished)>,
    rest: Vec<PathBuf>,
}

/// The sidebar's entry for the copy or move going on.
const JOB: &str = "file-ops";

/// The sidebar's entry for the trash or deletion going on.
const REMOVING: &str = "file-ops-removing";

fn name(path: &Path) -> String {
    path.file_name().map_or_else(|| path.display().to_string(), |n| n.to_string_lossy().into_owned())
}

fn items(paths: &[PathBuf]) -> String {
    match paths {
        [one] => name(one),
        _ => format!("{} items", paths.len()),
    }
}

impl FileOps {
    pub fn has_clipboard(&self) -> bool {
        self.clipboard.is_some()
    }

    /// Whether `path` was cut and waits to be pasted, which the list shows faded.
    pub fn is_cut(&self, path: &Path) -> bool {
        self.clipboard.as_ref().is_some_and(|clip| clip.mode == Mode::Move && clip.cut.contains(path))
    }

    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty() && self.job.is_none() && !self.busy
    }

    pub fn tell(&mut self, text: impl Into<SharedString>, cx: &mut Context<Self>) {
        let text = text.into();
        self.notice = Some(text.clone());
        self._notice = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(NOTICE_TIME).await;
            this.update(cx, |this, cx| {
                if this.notice.as_ref() == Some(&text) {
                    this.notice = None;
                    cx.notify();
                }
            })
            .ok();
        }));
        cx.notify();
    }

    fn remember(&mut self, undo: Undo) {
        self.undo.push(undo);
        if self.undo.len() > UNDO_DEPTH {
            self.undo.remove(0);
        }
    }

    /// Cut or copy: the paths go on toca's clipboard, and the files on the desktop's, for
    /// other programs to paste. Where the compositor doesn't allow that, the paths go on it as
    /// text.
    pub fn put_on_clipboard(&mut self, mode: Mode, paths: Vec<PathBuf>, cx: &mut Context<Self>) {
        if paths.is_empty() {
            return;
        }
        let text = paths.iter().map(|p| p.display().to_string()).collect::<Vec<_>>().join("\n");
        let copy = self.copies.fetch_add(1, Ordering::SeqCst) + 1;
        let copies = self.copies.clone();
        let (files, as_text) = (paths.clone(), text.clone());
        let offered = cx.background_spawn(async move {
            let mut forms = clipboard::forms(mode, &files, &as_text);
            forms.extend(clipboard::picture(&files));
            if copies.load(Ordering::SeqCst) != copy {
                return Ok(());
            }
            clipboard::offer(forms)
        });
        self.offering = Some(copy);
        cx.spawn(async move |this, cx| {
            let result = offered.await;
            this.update(cx, |this, cx| {
                if let Err(error) = result {
                    log::warn!("couldn't put the files on the clipboard, only their paths: {error}");
                    cx.write_to_clipboard(ClipboardItem::new_string(text));
                }
                if this.offering == Some(copy) {
                    this.offering = None;
                }
            })
            .ok();
        })
        .detach();
        let text = paths.iter().map(|p| p.display().to_string()).collect::<Vec<_>>().join("\n");
        let verb = if mode == Mode::Move { "Cut" } else { "Copied" };
        self.tell(format!("{verb} {}: Ctrl+V pastes", items(&paths)), cx);
        let cut = paths.iter().cloned().collect();
        self.clipboard = Some(Clip { mode, paths, text, cut });
        cx.notify();
    }

    /// Pastes into `dest` what was cut or copied, in toca or, as paths, anywhere else.
    pub fn paste(&mut self, dest: PathBuf, cx: &mut Context<Self>) {
        if self.waits_on_job(cx) {
            return;
        }
        // While a cut or copy is still on its way there, the desktop's clipboard holds what was
        // before it, which mustn't be pasted in its place.
        let system = if self.offering.is_some() { None } else { cx.read_from_clipboard().and_then(|item| item.text()) };
        let (mode, sources) = match (&self.clipboard, system) {
            (Some(clip), Some(text)) if text == clip.text => (clip.mode, clip.paths.clone()),
            (Some(clip), None) => (clip.mode, clip.paths.clone()),
            (_, Some(text)) => match ops::parse_pasted(&text) {
                Some(paths) => (Mode::Copy, paths),
                None => return self.tell("Nothing to paste: copy or cut files first", cx),
            },
            (None, None) => return self.tell("Nothing to paste: copy or cut files first", cx),
        };
        if mode == Mode::Move {
            // The files leave where they were, so pasting them again would find nothing.
            self.clipboard = None;
        }
        self.start(mode, sources, dest, cx);
    }

    /// Moves or copies `sources` into `dest`, as files dropped on a folder are.
    pub fn transfer(&mut self, mode: Mode, sources: Vec<PathBuf>, dest: PathBuf, cx: &mut Context<Self>) {
        if self.waits_on_job(cx) {
            return;
        }
        self.start(mode, sources, dest, cx);
    }

    /// One job runs at a time: with one going, says so and gives true.
    fn waits_on_job(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(job) = &self.job else { return false };
        let line = match job.work {
            Work::Transfer(_) => "Wait for the current copy to finish, or stop it",
            Work::Extract => "Wait for the extraction to finish, or stop it",
        };
        self.tell(line, cx);
        true
    }

    fn start(&mut self, mode: Mode, sources: Vec<PathBuf>, dest: PathBuf, cx: &mut Context<Self>) {
        let verb = if mode == Mode::Move { "Moving" } else { "Copying" };
        let label = format!("{verb} {}", items(&sources));
        let cancel = Arc::new(AtomicBool::new(false));
        let (tx, rx) = futures::channel::mpsc::unbounded::<Progress>();
        let home = self.home_trash.clone();
        let work = cx.background_spawn({
            let cancel = cancel.clone();
            let dest = dest.clone();
            async move {
                ops::transfer(mode, &sources, &dest, &home, &fmt::now(), &cancel, &mut |p| {
                    let _ = tx.unbounded_send(p.clone());
                })
            }
        });
        let progress = Self::follow(rx, cx);
        let finish = cx.spawn(async move |this, cx| {
            let (done, error) = work.await;
            this.update(cx, |this, cx| this.finish(mode, done, error, cx)).ok();
        });
        let work = Work::Transfer(mode);
        self.job = Some(Job { work, label, progress: Progress::default(), cancel, _progress: progress, _work: finish });
        self.publish_job(cx);
        cx.notify();
    }

    /// Hands the job going on what its work says of how far it's got. Progress comes as fast
    /// as the disk goes; the bar moves ten times a second at most.
    fn follow(mut rx: futures::channel::mpsc::UnboundedReceiver<Progress>, cx: &mut Context<Self>) -> Task<()> {
        cx.spawn(async move |this, cx| {
            while let Some(mut latest) = rx.next().await {
                while let Ok(newer) = rx.try_recv() {
                    latest = newer;
                }
                let alive = this.update(cx, |this, cx| {
                    if let Some(job) = &mut this.job {
                        job.progress = latest;
                        this.publish_job(cx);
                        cx.notify();
                    }
                });
                if alive.is_err() {
                    break;
                }
                cx.background_executor().timer(PROGRESS_EVERY).await;
            }
        })
    }

    /// Takes what each archive holds out beside it, one after the other, as a job the status
    /// bar follows and Esc stops. `passphrase` opens those locked with it; one locked with
    /// another stops the job there, and the tab `asker` asks for its password.
    pub fn extract(
        &mut self,
        archives: Vec<PathBuf>,
        passphrase: Option<String>,
        asker: EntityId,
        cx: &mut Context<Self>,
    ) {
        if archives.is_empty() || self.waits_on_job(cx) {
            return;
        }
        let label = format!("Extracting {}", items(&archives));
        let cancel = Arc::new(AtomicBool::new(false));
        let (tx, rx) = futures::channel::mpsc::unbounded::<Progress>();
        let given = passphrase.is_some();
        let work = cx.background_spawn({
            let cancel = cancel.clone();
            async move {
                let sizes: Vec<u64> = archives.iter().map(|a| a.metadata().map_or(0, |m| m.len())).collect();
                let total = sizes.iter().sum();
                let (mut before, mut made) = (0, Vec::new());
                for (at, (archive, size)) in archives.iter().zip(sizes).enumerate() {
                    let result = archive::extract(archive, passphrase.as_deref(), &cancel, &mut |read, _| {
                        let _ = tx.unbounded_send(Progress { done: before + read, total, ..Progress::default() });
                    });
                    match result {
                        Ok(placed) => made.push((archive.clone(), placed)),
                        Err(unfinished) => {
                            let rest = archives[at + 1..].to_vec();
                            return Extraction { made, unfinished: Some((archive.clone(), unfinished)), rest };
                        }
                    }
                    before += size;
                }
                Extraction { made, unfinished: None, rest: Vec::new() }
            }
        });
        let progress = Self::follow(rx, cx);
        let finish = cx.spawn(async move |this, cx| {
            let extraction = work.await;
            this.update(cx, |this, cx| this.extracted(extraction, asker, given, cx)).ok();
        });
        let work = Work::Extract;
        self.job = Some(Job { work, label, progress: Progress::default(), cancel, _progress: progress, _work: finish });
        self.publish_job(cx);
        cx.notify();
    }

    /// Says how the extraction went, offers Ctrl+Z for what came out, and points the tabs at it.
    /// An archive that wants a password goes back to the tab that asked, to ask for it.
    fn extracted(&mut self, extraction: Extraction, asker: EntityId, given: bool, cx: &mut Context<Self>) {
        self.job = None;
        activity::end(JOB, cx);
        let Extraction { made, unfinished, rest } = extraction;
        let placed: Vec<PathBuf> = made.iter().map(|(_, placed)| placed.clone()).collect();
        if !placed.is_empty() {
            self.remember(Undo::Extracted(placed.clone()));
            cx.emit(OpsEvent::Placed(placed));
        }
        let locked = unfinished.as_ref().is_some_and(|(_, u)| u.locked);
        let mut message = match (&unfinished, made.as_slice()) {
            (Some((archive, _)), _) if locked && given => format!("That password didn't open {}", name(archive)),
            (Some((archive, _)), _) if locked => format!("{} is protected by a password", name(archive)),
            (None, [(archive, placed)]) if name(placed) == ops::split_extension(&name(archive)).0 => {
                format!("Extracted {}: Ctrl+Z undoes it", name(archive))
            }
            (None, [(archive, placed)]) => format!("Extracted {} as {}: Ctrl+Z undoes it", name(archive), name(placed)),
            (None, _) => format!("Extracted {} archives: Ctrl+Z undoes it", made.len()),
            (Some((_, u)), _) if u.error.kind() == std::io::ErrorKind::Interrupted => match made.len() {
                0 => "Stopped".to_string(),
                n => format!("Stopped after {n} of them"),
            },
            (Some((archive, u)), _) => format!("Couldn't extract {}: {}", name(archive), u.error),
        };
        if let Some(left) = unfinished.as_ref().and_then(|(_, u)| u.left.as_ref()) {
            message.push_str(&format!("; what came out is at {}", left.display()));
        }
        self.tell(message, cx);
        if let Some((archive, _)) = unfinished.filter(|_| locked && !self.quit_when_done) {
            cx.emit(OpsEvent::Locked { asker, archive, rest, wrong: given });
        }
        if self.quit_when_done {
            cx.quit();
        }
    }

    /// Tells the sidebar how far the copy or move going on has got.
    fn publish_job(&self, cx: &mut App) {
        let Some(job) = &self.job else { return activity::end(JOB, cx) };
        let p = &job.progress;
        let stop: std::rc::Rc<dyn Fn(&mut App)> = std::rc::Rc::new(|cx: &mut App| {
            let ops = cx.global::<Ops>().0.clone();
            ops.update(cx, |ops, _| ops.stop());
        });
        let activity = Activity {
            done: p.done,
            total: p.total,
            stage: p.stage.clone(),
            eta: p.eta,
            stop: Some(stop),
            ..Activity::new(job.label.clone())
        };
        activity::set(JOB, activity, cx);
    }

    /// Tells the sidebar how far a trash or a deletion of several items has got, as `done`
    /// counts them, until the work ends and the task this gives is dropped.
    fn follow_removing(&mut self, label: String, total: usize, done: Arc<AtomicU64>, cx: &mut Context<Self>) {
        // One folder has no count to go by without walking it.
        let total = if total > 1 { total as u64 } else { 0 };
        let says = move |done| Activity { done, total, unit: Unit::Items, ..Activity::new(label.clone()) };
        activity::set(REMOVING, says(0), cx);
        self._removing = Some(cx.spawn(async move |_, cx| {
            loop {
                cx.background_executor().timer(PROGRESS_EVERY * 2).await;
                let done = done.load(Ordering::Relaxed);
                let _ = cx.update(|cx| activity::set(REMOVING, says(done), cx));
            }
        }));
    }

    fn removed(&mut self, cx: &mut App) {
        self._removing = None;
        activity::end(REMOVING, cx);
    }

    pub fn stop(&mut self) {
        if let Some(job) = &self.job {
            job.cancel.store(true, Ordering::Relaxed);
        }
    }

    fn finish(&mut self, mode: Mode, done: Done, error: Option<std::io::Error>, cx: &mut Context<Self>) {
        self.job = None;
        activity::end(JOB, cx);
        let placed: Vec<PathBuf> = done.placed.iter().map(|(_, to)| to.clone()).collect();
        let sources: Vec<PathBuf> = done.placed.iter().map(|(from, _)| from.clone()).collect();
        let moved = done.placed.clone();
        let verb = if mode == Mode::Move { "Moved" } else { "Copied" };
        // A move between cloud accounts left its originals in the service's trash, which toca
        // can't take them back out of: there's nothing for Ctrl+Z to put back.
        let between = done.between.clone();
        let undoable = !(mode == Mode::Move && between.is_some());
        let mut message = match (&error, placed.is_empty(), &between) {
            (None, true, _) => "Nothing to do: the files are already here".to_string(),
            (None, false, Some(between)) if mode == Mode::Move => {
                format!("Moved {} to {}; the originals are in {}'s trash", items(&sources), between.to, between.from)
            }
            (None, false, _) => format!("{verb} {}: Ctrl+Z undoes it", items(&sources)),
            (Some(e), _, _) if e.kind() == std::io::ErrorKind::Interrupted => match placed.len() {
                0 => "Stopped".to_string(),
                n => format!("Stopped after {n} of them"),
            },
            (Some(e), _, _) => format!("Couldn't finish: {e}"),
        };
        if let Some(stayed) = between.as_ref().and_then(|between| between.stayed.as_ref()) {
            message.push_str(&format!("; {stayed}"));
        }
        if done.skipped > 0 {
            message.push_str(&format!("; skipped {} special files", done.skipped));
        }
        match &done.partial {
            Some(Partial::LeftAt(path)) => message.push_str(&format!("; the unfinished copy is at {}", path.display())),
            Some(Partial::Trashed(_)) => message.push_str("; the unfinished copy went to the trash"),
            Some(Partial::Removed(account)) => {
                message.push_str(&format!("; the unfinished copy was taken out of {account}"))
            }
            None => {}
        }
        if undoable && (!done.placed.is_empty() || !done.trashed.is_empty()) {
            self.remember(Undo::Transferred { mode, done });
        }
        self.tell(message, cx);
        if mode == Mode::Move && !moved.is_empty() {
            cx.emit(OpsEvent::Moved(moved));
        }
        if !placed.is_empty() {
            cx.emit(OpsEvent::Placed(placed));
        }
        if self.quit_when_done {
            cx.quit();
        }
    }

    pub fn trash(&mut self, paths: Vec<PathBuf>, cx: &mut Context<Self>) {
        if paths.is_empty() || self.busy {
            return;
        }
        if paths.iter().any(|p| trash::is_in_trash(p)) {
            return self.tell("That's in the trash already", cx);
        }
        self.busy = true;
        let home = self.home_trash.clone();
        let count = Arc::new(AtomicU64::new(0));
        self.follow_removing(format!("Moving {} to the trash", items(&paths)), paths.len(), count.clone(), cx);
        let work = cx.background_spawn(async move {
            let now = fmt::now();
            let mut trashed = Vec::new();
            for path in &paths {
                match Trash::for_path(path, &home).and_then(|t| t.put(path, &now)) {
                    Ok(item) => trashed.push(item),
                    Err(e) => return (trashed, Some((name(path), e))),
                }
                count.fetch_add(1, Ordering::Relaxed);
            }
            (trashed, None)
        });
        cx.spawn(async move |this, cx| {
            let (trashed, error) = work.await;
            this.update(cx, |this, cx| {
                this.busy = false;
                this.removed(cx);
                let originals: Vec<PathBuf> = trashed.iter().map(|t| t.original.clone()).collect();
                // A cloud account's own trash has them, which toca can't take them back out of.
                let service = trashed.iter().find_map(|t| t.service.clone());
                let message = match (error, service) {
                    (Some((name, e)), _) => format!("Couldn't move {name} to the trash: {e}"),
                    (None, Some(service)) => format!("Moved {} to {service}'s trash", items(&originals)),
                    (None, None) => format!("Moved {} to the trash: Ctrl+Z undoes it", items(&originals)),
                };
                if !originals.is_empty() {
                    cx.emit(OpsEvent::Changed);
                }
                let undoable: Vec<_> = trashed.into_iter().filter(|t| t.service.is_none()).collect();
                if !undoable.is_empty() {
                    this.remember(Undo::Trashed(undoable));
                }
                this.tell(message, cx);
            })
            .ok();
        })
        .detach();
    }

    /// Deletes for good, after the window has asked: nothing to undo, and nothing in the trash.
    pub fn delete_forever(&mut self, paths: Vec<PathBuf>, cx: &mut Context<Self>) {
        if paths.is_empty() || self.busy {
            return;
        }
        self.busy = true;
        let count = Arc::new(AtomicU64::new(0));
        self.follow_removing(format!("Deleting {} for good", items(&paths)), paths.len(), count.clone(), cx);
        let work = cx.background_spawn(async move {
            for (n, path) in paths.iter().enumerate() {
                if let Err(e) = trash::delete_forever(path) {
                    return (n, Some((name(path), e)), paths);
                }
                count.fetch_add(1, Ordering::Relaxed);
            }
            (paths.len(), None, paths)
        });
        cx.spawn(async move |this, cx| {
            let (deleted, error, paths) = work.await;
            this.update(cx, |this, cx| {
                this.busy = false;
                this.removed(cx);
                let message = match error {
                    Some((name, e)) => format!("Couldn't delete {name}: {e}"),
                    None => format!("Deleted {} for good", items(&paths)),
                };
                if deleted > 0 {
                    cx.emit(OpsEvent::Changed);
                }
                this.tell(message, cx);
            })
            .ok();
        })
        .detach();
    }

    pub fn rename(&mut self, path: &Path, new_name: &str, cx: &mut Context<Self>) -> Result<PathBuf, String> {
        let renamed = ops::rename(path, new_name.trim()).map_err(|e| e.to_string())?;
        if renamed != path {
            self.remember(Undo::Renamed { from: path.to_path_buf(), to: renamed.clone() });
            cx.emit(OpsEvent::Moved(vec![(path.to_path_buf(), renamed.clone())]));
            cx.notify();
        }
        Ok(renamed)
    }

    pub fn new_folder(&mut self, dir: &Path, cx: &mut Context<Self>) -> Result<PathBuf, String> {
        let path = ops::free_name(dir, "New Folder");
        let made = ops::new_folder(dir, &name(&path)).map_err(|e| e.to_string())?;
        self.remember(Undo::Created(made.clone()));
        cx.notify();
        Ok(made)
    }

    pub fn undo(&mut self, cx: &mut Context<Self>) {
        if self.job.is_some() || self.busy {
            return self.tell("Wait for the current change to finish", cx);
        }
        let Some(undo) = self.undo.pop() else {
            return self.tell("Nothing to undo", cx);
        };
        self.busy = true;
        let home = self.home_trash.clone();
        let work = cx.background_spawn(async move {
            let result = undo.run(&home, &fmt::now());
            (undo, result)
        });
        cx.spawn(async move |this, cx| {
            let (undo, result) = work.await;
            this.update(cx, |this, cx| {
                this.busy = false;
                match result {
                    Ok(()) => {
                        this.tell(undo.describe(), cx);
                        let back: Vec<PathBuf> = match &undo {
                            Undo::Trashed(items) => items.iter().map(|t| t.original.clone()).collect(),
                            Undo::Renamed { from, .. } => vec![from.clone()],
                            Undo::Transferred { mode: Mode::Move, done } => {
                                done.placed.iter().map(|(from, _)| from.clone()).collect()
                            }
                            Undo::Created(_) | Undo::Extracted(_) | Undo::Transferred { mode: Mode::Copy, .. } => {
                                Vec::new()
                            }
                        };
                        let moved: Vec<(PathBuf, PathBuf)> = match &undo {
                            Undo::Renamed { from, to } => vec![(to.clone(), from.clone())],
                            Undo::Transferred { mode: Mode::Move, done } => {
                                done.placed.iter().map(|(from, to)| (to.clone(), from.clone())).collect()
                            }
                            _ => Vec::new(),
                        };
                        if !moved.is_empty() {
                            cx.emit(OpsEvent::Moved(moved));
                        }
                        cx.emit(if back.is_empty() { OpsEvent::Changed } else { OpsEvent::Placed(back) });
                    }
                    Err(e) => this.tell(format!("Couldn't undo: {e}"), cx),
                }
            })
            .ok();
        })
        .detach();
    }

    /// The status bar's line for a copy, move or extraction going on, and how far it's got,
    /// when that's known: a move that only renames has nothing to count.
    pub fn job_line(&self) -> Option<(String, Option<f32>)> {
        let job = self.job.as_ref()?;
        let p = &job.progress;
        let part = (p.total > 0).then(|| (p.done as f64 / p.total as f64).min(1.) as f32);
        if let Some(stage) = &p.stage {
            let dots = if part.is_some() { "" } else { "…" };
            return Some((format!("{}: {stage}{dots}", job.label), part));
        }
        Some(match p.total {
            0 => (format!("{}…", job.label), None),
            total => {
                let mut line = format!("{}: {} of {}", job.label, fmt::size(p.done), fmt::size(total));
                if let Some(eta) = p.eta.filter(|eta| *eta >= 60) {
                    line.push_str(&format!(", about {} left", fmt::span(eta)));
                }
                (line, part)
            }
        })
    }
}
