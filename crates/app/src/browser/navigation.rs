//! Where the view is and how it gets there: folders, the Computer view, history, and reading a folder from disk.

use super::*;

/// A build or a copy can touch a folder hundreds of times a second; one reload per burst is
/// enough.
pub(super) const WATCH_DEBOUNCE: Duration = Duration::from_millis(150);

/// How long the last folder's files stay in the list while the next is read.
const UNLIST_AFTER: Duration = Duration::from_millis(150);

impl Browser {
    pub(super) fn location(&self) -> Location {
        if self.computer.is_some() { Location::Computer } else { Location::Folder(self.dir.clone()) }
    }

    /// Opens `dir` in this view, recording where it came from.
    pub fn navigate(&mut self, dir: PathBuf, cx: &mut Context<Self>) {
        self.visit(Location::Folder(dir), None, cx);
    }

    pub fn show_computer(&mut self, cx: &mut Context<Self>) {
        self.visit(Location::Computer, None, cx);
    }

    /// Goes to `target`, recording where it came from. `focus` picks the row to land on;
    /// without one, a folder opens on the row it had when it was last left.
    pub(super) fn visit(&mut self, target: Location, focus: Option<Focus>, cx: &mut Context<Self>) {
        if target == self.location() {
            return;
        }
        self.leave();
        self.back.push(self.location());
        self.forward.clear();
        self.enter(target, focus, cx);
    }

    /// Shows `target` without touching the history.
    pub(super) fn enter(&mut self, target: Location, focus: Option<Focus>, cx: &mut Context<Self>) {
        match target {
            Location::Folder(dir) => {
                self.computer = None;
                self.thumbs.update(cx, |thumbs, _| thumbs.forget_pending());
                let focus =
                    focus.unwrap_or_else(|| self.remembered.get(&dir).cloned().map_or(Focus::First, Focus::Name));
                self.dir = dir.clone();
                self.load(dir, focus, cx);
            }
            Location::Computer => {
                self.computer = Some(Computer {
                    drives: Vec::new(),
                    selected: None,
                    loading: true,
                    asking: HashSet::new(),
                    silent: HashSet::new(),
                    _load: None,
                });
                self.load_drives(cx);
                cx.notify();
            }
        }
    }

    pub(super) fn leave(&mut self) {
        if self.computer.is_none()
            && let Some(entry) = self.folder_entry()
        {
            self.remembered.insert(self.dir.clone(), entry.name.clone());
        }
        if self.search.take().is_some() {
            self.refocus_list = true;
        }
        if self.renaming.take().is_some() || self.location_edit.take().is_some() {
            self.refocus_list = true;
        }
    }

    /// Reads the drives again, keeping the selected one. With nothing selected yet, it lands on
    /// the drive the view came from, so going up from `/` selects the system drive.
    /// The drives show at once, and each one's space as it comes: a drive that doesn't answer,
    /// as a cloud account the service is holding back, holds up nothing else.
    pub(super) fn load_drives(&mut self, cx: &mut Context<Self>) {
        let Some(computer) = &mut self.computer else { return };
        let read = cx.background_spawn(async { drives::load() });
        computer._load = Some(cx.spawn(async move |this, cx| {
            let mut drives = read.await;
            let asked = this
                .update(cx, |this, cx| {
                    let dir = this.dir.clone();
                    let Some(computer) = &mut this.computer else { return Vec::new() };
                    // What was known of each drive's space shows until it's told again.
                    for drive in &mut drives {
                        drive.space = computer.drives.iter().find(|d| d.mount == drive.mount).and_then(|d| d.space);
                    }
                    let kept = computer.selected.and_then(|ix| computer.drives.get(ix)).map(|d| d.mount.clone());
                    let from = drives
                        .iter()
                        .enumerate()
                        .filter(|(_, d)| dir.starts_with(&d.mount))
                        .max_by_key(|(_, d)| d.mount.components().count())
                        .map(|(ix, _)| ix);
                    computer.selected = kept
                        .and_then(|mount| drives.iter().position(|d| d.mount == mount))
                        .or(from)
                        .or((!drives.is_empty()).then_some(0));
                    computer.asking = drives.iter().map(|d| d.mount.clone()).collect();
                    let asked = drives.iter().map(|d| (d.mount.clone(), d.is_cloud())).collect();
                    computer.drives = drives;
                    computer.loading = false;
                    cx.notify();
                    asked
                })
                .unwrap_or_default();
            let mut answers: futures::stream::FuturesUnordered<_> = (asked.into_iter())
                .map(|(mount, cloud)| {
                    let asking = mount.clone();
                    let answer =
                        cx.background_spawn(async move { drives::measure(&asking, toca_core::cloud::MOUNT_PATIENCE) });
                    async move { (mount, cloud, answer.await) }
                })
                .collect();
            while let Some((mount, cloud, answer)) = answers.next().await {
                this.update(cx, |this, cx| this.measured(mount, cloud, answer, cx)).ok();
            }
        }));
    }

    /// Takes how full the drive at `mount` is, or that it didn't say. A cloud account's is
    /// kept with what's known of the account, which asks it again while it's in trouble, and
    /// comes back from there.
    fn measured(&mut self, mount: PathBuf, cloud: bool, answer: drives::Measured, cx: &mut Context<Self>) {
        let Some(computer) = &mut self.computer else { return };
        computer.asking.remove(&mount);
        if cloud {
            cloud_mounts::measured(&mount, answer, cx);
            return;
        }
        match answer {
            drives::Measured::Space(space) => {
                computer.silent.remove(&mount);
                if let Some(drive) = computer.drives.iter_mut().find(|d| d.mount == mount) {
                    drive.space = Some(space);
                }
            }
            _ => {
                computer.silent.insert(mount);
            }
        }
        cx.notify();
    }

    pub(super) fn load(&mut self, dir: PathBuf, focus: Focus, cx: &mut Context<Self>) {
        let sort = layout::saved(cx).sort;
        self.loading = true;
        cx.notify();
        // Another folder: the last one's files stay a moment, so a folder read at once doesn't
        // flash an empty list, and then go, so one slow to read, as a cloud account's, isn't
        // shown with them, nor are they there to be opened or deleted from it.
        self._unlist = (self.listed != dir).then(|| {
            let target = dir.clone();
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(UNLIST_AFTER).await;
                this.update(cx, |this, cx| {
                    if this.loading && this.dir == target && this.listed != target {
                        this.unlist(cx);
                    }
                })
                .ok();
            })
        });
        let read = cx.background_spawn({
            let dir = dir.clone();
            let mimes = self.mimes.clone();
            async move {
                listing::read_dir(&dir).map(|mut entries| {
                    listing::name_types(&mut entries, &mimes.mime);
                    listing::sort_entries(&mut entries, sort);
                    entries
                })
            }
        });
        self._load = Some(cx.spawn(async move |this, cx| {
            let result = read.await;
            this.update(cx, |this, cx| {
                this.sorted_with = sort;
                this.finish_load(dir, result, focus, cx)
            })
            .ok();
        }));
    }

    pub(super) fn finish_load(
        &mut self,
        dir: PathBuf,
        result: std::io::Result<Vec<Entry>>,
        focus: Focus,
        cx: &mut Context<Self>,
    ) {
        let watched = self._watch.as_ref().is_some_and(|(watched, ..)| *watched == dir);
        self.listed = dir.clone();
        self._unlist = None;
        self.dir = dir;
        self.loading = false;
        self.in_cloud = toca_core::cloud::holds(&self.dir);
        self.in_drive = self.in_cloud
            && toca_core::cloud::holding(&self.dir)
                .and_then(|(name, _)| cloud_trash::account(&name, cx))
                .is_some_and(|(remote, _)| remote.kind == "drive");
        self.now = fmt::now();
        match result {
            Ok(entries) => {
                self.entries = Arc::new(entries);
                self.error = None;
            }
            Err(error) => {
                self.entries = Arc::default();
                self.error = Some(fmt::folder_error(&error).into());
            }
        }
        self.refilter(focus);
        if let Some(renaming) = &self.renaming
            && renaming.path.parent() == Some(self.dir.as_path())
            && !self.entries.iter().any(|e| e.path == renaming.path)
        {
            // Renamed, moved or deleted by something else meanwhile.
            self.renaming = None;
            self.refocus_list = true;
        }
        if !watched {
            self.watch(cx);
            self.forget_sizes();
        } else if layout::saved(cx).sort.key == SortKey::Size && !self.folder_sizes.is_empty() {
            self.resort(cx);
        }
        self.refresh_git(cx);
        self.count_folders(cx);
        cx.notify();
    }

    /// Empties the list of the folder left, while the next is still being read.
    fn unlist(&mut self, cx: &mut Context<Self>) {
        self.entries = Arc::default();
        self.listed = PathBuf::new();
        self.error = None;
        self.chosen.clear();
        self.git = None;
        self.git_states.clear();
        self.refilter(Focus::First);
        cx.notify();
    }

    /// Re-reads the folder keeping the selected row, for changes made outside toca.
    pub(super) fn reload(&mut self, cx: &mut Context<Self>) {
        let focus = match (self.folder_entry(), self.selected) {
            (Some(entry), Some(index)) => Focus::Keep { name: entry.name.clone(), index },
            _ => Focus::First,
        };
        self.load(self.dir.clone(), focus, cx);
    }

    /// Follows the open folder through inotify: a file created, removed, renamed or written
    /// there shows up without a key press. Opening and reading files are left out, or the
    /// listing's own read of the folder would trigger the next reload forever.
    pub(super) fn watch(&mut self, cx: &mut Context<Self>) {
        self._watch = None;
        let (tx, mut rx) = futures::channel::mpsc::unbounded::<()>();
        let watcher = notify::recommended_watcher(move |event: notify::Result<notify::Event>| {
            if let Ok(event) = event
                && matches!(event.kind, EventKind::Create(_) | EventKind::Remove(_) | EventKind::Modify(_))
            {
                let _ = tx.unbounded_send(());
            }
        });
        let Ok(mut watcher) = watcher else { return };
        let dir = self.dir.clone();
        if watcher.watch(&dir, RecursiveMode::NonRecursive).is_err() {
            return;
        }
        let task = cx.spawn(async move |this, cx| {
            while rx.next().await.is_some() {
                cx.background_executor().timer(WATCH_DEBOUNCE).await;
                while rx.try_recv().is_ok() {}
                if this.update(cx, |this, cx| this.reload(cx)).is_err() {
                    break;
                }
            }
        });
        self._watch = Some((dir, watcher, task));
    }

    /// Up one folder, landing on the one it came from. Up from `/` is the Computer view, as up
    /// from a drive's root is "This PC" on Windows.
    pub(super) fn go_parent(&mut self, cx: &mut Context<Self>) {
        if self.computer.is_some() {
            return;
        }
        match self.dir.parent().map(Path::to_path_buf) {
            Some(parent) => {
                let child = self.dir.file_name().map(|n| n.to_string_lossy().into_owned());
                self.visit(Location::Folder(parent), child.map(Focus::Name), cx);
            }
            None => self.show_computer(cx),
        }
    }

    pub fn go_history(&mut self, backwards: bool, cx: &mut Context<Self>) {
        let target = if backwards { self.back.pop() } else { self.forward.pop() };
        let Some(target) = target else { return };
        self.leave();
        let current = self.location();
        if backwards {
            self.forward.push(current)
        } else {
            self.back.push(current)
        }
        self.enter(target, None, cx);
    }
}
