//! One folder view: the list, the keyboard on it, and the history behind it.

use std::{
    cell::Cell,
    collections::{HashMap, VecDeque},
    ops::Range,
    path::{Path, PathBuf},
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use futures::StreamExt;
use gpui::{
    Anchor, AnyElement, App, ClickEvent, ClipboardItem, Context, Div, Entity, EventEmitter, FocusHandle, Focusable,
    Hsla, KeyDownEvent, MouseButton, MouseDownEvent, ObjectFit, Pixels, Point, ScrollStrategy, SharedString, Stateful,
    StyledImage, Subscription, Task, UniformList, UniformListScrollHandle, Window, actions, anchored, canvas, deferred,
    div, img, prelude::*, px, relative, uniform_list,
};
use jiff::Zoned;
use notify::{EventKind, RecursiveMode, Watcher};
use toca_core::{
    drives::{self, Drive},
    fmt,
    git::{self, FileState, RepoStatus},
    launch,
    layout::{View, ZOOM_MAX},
    listing::{self, Entry, Filter, Sort, SortKey},
    ops::{self, Mode},
    places,
    search::{self, Hit, Query},
    theme::Hue,
    thumbnails::{self, Size},
    trash,
};

use crate::{
    context_menu::{ContextMenu, MenuEvent, MenuItem},
    dev_tools::DevTools,
    file_ops::{FileOps, Ops, OpsEvent},
    icons, layout,
    mount_watch::Mounts,
    prefs,
    text_input::{InputEvent, TextInput},
    theme::Theme,
    thumbs::{self, ThumbStore, Thumbs},
};

actions!(
    browser,
    [
        SelectNext,
        SelectPrev,
        SelectFirst,
        SelectLast,
        PageDown,
        PageUp,
        Open,
        OpenInNewTab,
        GoParent,
        GoBack,
        GoForward,
        GoHome,
        ToggleHidden,
        Reload,
        Find,
        CloseSearch,
        Reveal,
        TogglePreview,
        ViewList,
        ViewDetails,
        ViewGrid,
        ZoomIn,
        ZoomOut,
        ZoomReset,
        SelectLeft,
        SelectRight,
        OpenTerminal,
        OpenInEditor,
        CopyPath,
        OpenMenu,
        MoveToTrash,
        Rename,
        CutFiles,
        CopyFiles,
        PasteFiles,
        Undo,
        NewFolder,
        EditLocation,
    ]
);

const ROW_HEIGHT: f32 = 28.;
const PAGE: usize = 15;
/// Sizes by zoom, from the smallest icons to the largest.
const LIST_ICON: [f32; 3] = [24., 32., 44.];
const LIST_HEIGHT: [f32; 3] = [36., 46., 58.];
const GRID_ICON: [f32; 3] = [48., 72., 112.];
const GRID_TILE: [f32; 3] = [96., 124., 172.];
/// A tile's height beyond its icon: padding, and two lines for the name.
const GRID_EXTRA: f32 = 60.;
const TYPEAHEAD_RESET: Duration = Duration::from_millis(900);
/// A build or a copy can touch a folder hundreds of times a second; one reload per burst is
/// enough.
const WATCH_DEBOUNCE: Duration = Duration::from_millis(150);
/// Moving through a list with the arrow held down doesn't read every file it passes: the
/// preview waits for the selection to rest.
const PREVIEW_DELAY: Duration = Duration::from_millis(70);
/// How much of a text file the preview reads and shows.
const PREVIEW_BYTES: usize = 8 * 1024;
const PREVIEW_LINES: usize = 60;
/// Typing a word doesn't start a walk per letter: the search waits for a short pause.
const SEARCH_DEBOUNCE: Duration = Duration::from_millis(120);

/// What a folder view asks of the window around it.
pub enum BrowserEvent {
    OpenInNewTab(PathBuf),
}

/// A search under the open folder. While one is open, the list shows its results instead of the
/// folder; the folder's own rows and selection are kept for when it closes.
struct Search {
    input: Entity<TextInput>,
    hits: Vec<Hit>,
    selected: Option<usize>,
    /// Whether the user has moved the selection; until then it stays on the best match as
    /// better ones arrive.
    moved: bool,
    running: bool,
    cancel: Arc<AtomicBool>,
    _run: Option<Task<()>>,
    _input_events: Subscription,
}

impl Drop for Search {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

/// A command in the open context menu: what it does to the view it was opened on.
type MenuAction = Rc<dyn Fn(&mut Browser, &mut Window, &mut Context<Browser>)>;

struct Menu {
    view: Entity<ContextMenu>,
    position: Point<Pixels>,
    /// The corner of the menu at `position`: menus at the foot of the window open upwards.
    corner: Anchor,
    /// One per item, `None` for separators.
    actions: Vec<Option<MenuAction>>,
    _events: gpui::Subscription,
}

#[derive(Default)]
struct MenuBuilder {
    items: Vec<MenuItem>,
    actions: Vec<Option<MenuAction>>,
}

impl MenuBuilder {
    fn entry(
        &mut self,
        label: impl Into<SharedString>,
        hint: Option<&'static str>,
        action: impl Fn(&mut Browser, &mut Window, &mut Context<Browser>) + 'static,
    ) {
        self.items.push(MenuItem::Entry { label: label.into(), hint: hint.map(Into::into), checked: None });
        self.actions.push(Some(Rc::new(action)));
    }

    /// A choice, marked when it's the one in effect.
    fn check(
        &mut self,
        label: impl Into<SharedString>,
        checked: bool,
        hint: Option<&'static str>,
        action: impl Fn(&mut Browser, &mut Window, &mut Context<Browser>) + 'static,
    ) {
        self.items.push(MenuItem::Entry { label: label.into(), hint: hint.map(Into::into), checked: Some(checked) });
        self.actions.push(Some(Rc::new(action)));
    }

    fn separator(&mut self) {
        if self.items.last().is_some_and(|i| matches!(i, MenuItem::Entry { .. })) {
            self.items.push(MenuItem::Separator);
            self.actions.push(None);
        }
    }
}

/// Folders being counted. Dropping it, as leaving the folder does, stops the count midway.
struct SizeJob {
    stop: Arc<AtomicBool>,
    _task: Task<()>,
}

impl Drop for SizeJob {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

/// What the preview pane knows about the selected entry beyond its listing: read from disk off
/// the UI thread.
struct PreviewInfo {
    path: PathBuf,
    modified: Option<std::time::SystemTime>,
    dimensions: Option<(u32, u32)>,
    text: Option<Vec<String>>,
    items: Option<usize>,
}

/// Where a view can be: a folder, or the Computer view listing the drives.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Location {
    Folder(PathBuf),
    Computer,
}

/// The drives, the way Windows shows "This PC": each one with how full it is.
struct Computer {
    drives: Vec<Drive>,
    selected: Option<usize>,
    loading: bool,
    _load: Option<Task<()>>,
}

/// Which row to select once a folder has been read.
enum Focus {
    First,
    Name(String),
    /// A re-read of the same folder: the same entry, or the row it was on if it's gone, so
    /// deleting a file leaves the selection on its neighbour rather than at the top.
    Keep {
        name: String,
        index: usize,
    },
}

/// The address bar while it's typed into: the folder's path, all selected, ready to copy or to
/// replace with another.
struct LocationEdit {
    input: Entity<TextInput>,
    _subscriptions: [gpui::Subscription; 2],
}

/// An entry's name being edited in its row.
struct Renaming {
    path: PathBuf,
    input: Entity<TextInput>,
    _subscriptions: [gpui::Subscription; 2],
}

pub struct Browser {
    focus: FocusHandle,
    dir: PathBuf,
    entries: Arc<Vec<Entry>>,
    /// Indices into `entries` that are shown: hidden files are filtered here, not re-read.
    visible: Vec<usize>,
    /// Index into `visible`.
    selected: Option<usize>,
    /// The order `entries` is in. The window's order can change under it, from another tab.
    sorted_with: Sort,
    /// The type of file the list is narrowed to, in this tab.
    filter: Filter,
    show_hidden: bool,
    back: Vec<Location>,
    forward: Vec<Location>,
    /// The row each folder had selected when it was left, so going back lands on it again.
    remembered: HashMap<PathBuf, String>,
    error: Option<SharedString>,
    loading: bool,
    now: Zoned,
    scroll: UniformListScrollHandle,
    typeahead: String,
    typeahead_at: Option<Instant>,
    search: Option<Search>,
    /// Shown instead of the folder while the view is on the Computer view; `dir` keeps the
    /// folder it came from.
    computer: Option<Computer>,
    thumbs: Entity<Thumbs>,
    /// The repository the folder is in, if any, and the state of each of its entries.
    git: Option<RepoStatus>,
    git_states: HashMap<String, FileState>,
    _git: Option<Task<()>>,
    /// How much each folder in the list holds, when the preference for it is on, counted one
    /// folder after another in the background.
    folder_sizes: HashMap<PathBuf, u64>,
    size_queue: VecDeque<PathBuf>,
    /// The folder being counted now.
    counting: Option<PathBuf>,
    sizing: Option<SizeJob>,
    _prefs: Subscription,
    menu: Option<Menu>,
    ops: Entity<FileOps>,
    _ops: [gpui::Subscription; 2],
    renaming: Option<Renaming>,
    location_edit: Option<LocationEdit>,
    /// How wide the path's row was when last drawn, to know how many steps fit in it.
    crumbs_width: Rc<Cell<f32>>,
    /// How wide the list was when last drawn, and how many tiles a row of the grid held then.
    list_width: Rc<Cell<f32>>,
    columns: usize,
    /// File types by name, for the filter.
    mimes: Arc<thumbs::Shared>,
    preview: Option<PreviewInfo>,
    /// The entry the preview is being read for, so a render doesn't start the same read twice.
    preview_loading: Option<PathBuf>,
    _preview_load: Option<Task<()>>,
    _thumbs_ready: gpui::Subscription,
    /// Set when the list should take keyboard focus back at the next render, as when a search
    /// closes from code that has no window at hand.
    refocus_list: bool,
    _load: Option<Task<()>>,
    /// The folder being watched, with the watcher and the task that reloads on its events.
    _watch: Option<(PathBuf, notify::RecommendedWatcher, Task<()>)>,
    _mounts: gpui::Subscription,
}

impl Browser {
    pub fn new(dir: PathBuf, select: Option<String>, cx: &mut Context<Self>) -> Self {
        let thumbs = cx.global::<ThumbStore>().0.clone();
        let mimes = thumbs.read(cx).shared();
        let ops = cx.global::<Ops>().0.clone();
        let mut this = Self {
            focus: cx.focus_handle(),
            dir: dir.clone(),
            entries: Arc::default(),
            visible: Vec::new(),
            selected: None,
            sorted_with: layout::saved(cx).sort,
            filter: Filter::All,
            show_hidden: false,
            back: Vec::new(),
            forward: Vec::new(),
            remembered: HashMap::new(),
            error: None,
            loading: true,
            now: fmt::now(),
            scroll: UniformListScrollHandle::new(),
            typeahead: String::new(),
            typeahead_at: None,
            search: None,
            computer: None,
            _thumbs_ready: cx.observe(&thumbs, |_, _, cx| cx.notify()),
            thumbs,
            git: None,
            git_states: HashMap::new(),
            _git: None,
            folder_sizes: HashMap::new(),
            size_queue: VecDeque::new(),
            counting: None,
            sizing: None,
            _prefs: cx.observe_global::<prefs::Prefs>(|this, cx| this.apply_prefs(cx)),
            menu: None,
            _ops: [
                cx.observe(&ops, |_, _, cx| cx.notify()),
                cx.subscribe(&ops, |this, _, event: &OpsEvent, cx| this.on_ops_event(event, cx)),
            ],
            ops,
            renaming: None,
            location_edit: None,
            crumbs_width: Rc::default(),
            list_width: Rc::default(),
            columns: 1,
            mimes,
            preview: None,
            preview_loading: None,
            _preview_load: None,
            refocus_list: false,
            _load: None,
            _watch: None,
            _mounts: cx.observe_global::<Mounts>(|this, cx| {
                if this.computer.is_some() {
                    this.load_drives(cx);
                }
            }),
        };
        this.load(dir, select.map_or(Focus::First, Focus::Name), cx);
        this
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    pub fn showing_computer(&self) -> bool {
        self.computer.is_some()
    }

    /// What the tab and the window are called while this view is in front.
    pub fn title(&self) -> String {
        if self.computer.is_some() { "Computer".into() } else { folder_name(&self.dir) }
    }

    fn location(&self) -> Location {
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
    fn visit(&mut self, target: Location, focus: Option<Focus>, cx: &mut Context<Self>) {
        if target == self.location() {
            return;
        }
        self.leave();
        self.back.push(self.location());
        self.forward.clear();
        self.enter(target, focus, cx);
    }

    /// Shows `target` without touching the history.
    fn enter(&mut self, target: Location, focus: Option<Focus>, cx: &mut Context<Self>) {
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
                self.computer = Some(Computer { drives: Vec::new(), selected: None, loading: true, _load: None });
                self.load_drives(cx);
                cx.notify();
            }
        }
    }

    fn leave(&mut self) {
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
    fn load_drives(&mut self, cx: &mut Context<Self>) {
        let Some(computer) = &mut self.computer else { return };
        let read = cx.background_spawn(async { drives::load() });
        computer._load = Some(cx.spawn(async move |this, cx| {
            let drives = read.await;
            this.update(cx, |this, cx| {
                let dir = this.dir.clone();
                let Some(computer) = &mut this.computer else { return };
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
                computer.drives = drives;
                computer.loading = false;
                cx.notify();
            })
            .ok();
        }));
    }

    fn load(&mut self, dir: PathBuf, focus: Focus, cx: &mut Context<Self>) {
        let sort = layout::saved(cx).sort;
        self.loading = true;
        cx.notify();
        let read = cx.background_spawn({
            let dir = dir.clone();
            async move {
                listing::read_dir(&dir).map(|mut entries| {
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

    fn finish_load(&mut self, dir: PathBuf, result: std::io::Result<Vec<Entry>>, focus: Focus, cx: &mut Context<Self>) {
        let watched = self._watch.as_ref().is_some_and(|(watched, ..)| *watched == dir);
        self.dir = dir;
        self.loading = false;
        self.now = fmt::now();
        match result {
            Ok(entries) => {
                self.entries = Arc::new(entries);
                self.error = None;
            }
            Err(error) => {
                self.entries = Arc::default();
                self.error = Some(describe_io_error(&error).into());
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
            self.stop_counting();
            self.folder_sizes.clear();
        } else if layout::saved(cx).sort.key == SortKey::Size && !self.folder_sizes.is_empty() {
            self.resort(cx);
        }
        self.refresh_git(cx);
        self.count_folders(cx);
        cx.notify();
    }

    /// A preference changed, perhaps in another tab: what it governs starts or stops here too.
    fn apply_prefs(&mut self, cx: &mut Context<Self>) {
        if !prefs::get(cx).folder_sizes {
            self.folder_sizes.clear();
        }
        self.count_folders(cx);
        self.refresh_git(cx);
        cx.notify();
    }

    /// Queues the folders on screen that aren't counted yet, and counts the queue one folder
    /// after another. A new listing of the same folder adds to the queue rather than starting
    /// over, so a folder that keeps changing doesn't keep a big count from finishing.
    fn count_folders(&mut self, cx: &mut Context<Self>) {
        if !prefs::get(cx).folder_sizes || self.computer.is_some() {
            self.stop_counting();
            return;
        }
        for &ix in &self.visible {
            let entry = &self.entries[ix];
            if entry.is_dir()
                && !entry.symlink
                && !self.folder_sizes.contains_key(&entry.path)
                && self.counting.as_ref() != Some(&entry.path)
                && !self.size_queue.contains(&entry.path)
            {
                self.size_queue.push_back(entry.path.clone());
            }
        }
        if self.sizing.is_some() || self.size_queue.is_empty() {
            return;
        }
        let stop = Arc::new(AtomicBool::new(false));
        let task = cx.spawn({
            let stop = stop.clone();
            async move |this, cx| {
                loop {
                    let next = this.update(cx, |this, cx| {
                        this.counting = this.size_queue.pop_front();
                        if this.counting.is_none() {
                            this.sizing = None;
                            // The order by size waits for the counts rather than moving with each.
                            if layout::saved(cx).sort.key == SortKey::Size {
                                this.resort(cx);
                            }
                        }
                        this.counting.clone()
                    });
                    let Ok(Some(folder)) = next else { return };
                    let size = cx
                        .background_spawn({
                            let (folder, stop) = (folder.clone(), stop.clone());
                            async move { listing::folder_size(&folder, &stop) }
                        })
                        .await;
                    let Some(size) = size else { return };
                    let counted = this.update(cx, |this, cx| {
                        this.counting = None;
                        this.folder_sizes.insert(folder, size);
                        cx.notify();
                    });
                    if counted.is_err() {
                        return;
                    }
                }
            }
        });
        self.sizing = Some(SizeJob { stop, _task: task });
    }

    /// Stops the count midway and forgets what was waiting for it.
    fn stop_counting(&mut self) {
        self.sizing = None;
        self.counting = None;
        self.size_queue.clear();
    }

    /// What a folder holds, for the list: nothing with the preference off, an ellipsis until
    /// it's counted.
    fn folder_size_text(&self, entry: &Entry, cx: &App) -> Option<String> {
        if !prefs::get(cx).folder_sizes || entry.symlink {
            return None;
        }
        Some(self.folder_sizes.get(&entry.path).map_or_else(|| "…".to_string(), |size| fmt::size(*size)))
    }

    /// Asks git about the folder's repository, after every read of the folder: a file saved or
    /// a commit made in a terminal shows on the next change the folder sees.
    fn refresh_git(&mut self, cx: &mut Context<Self>) {
        if !prefs::get(cx).git_status {
            self._git = None;
            self.git = None;
            self.git_states.clear();
            return;
        }
        let dir = self.dir.clone();
        self._git = Some(cx.spawn(async move |this, cx| {
            let status =
                cx.background_spawn(async move { git::find_root(&dir).and_then(|root| git::status(&root).ok()) }).await;
            this.update(cx, |this, cx| {
                this.git_states = status.as_ref().map(|s| s.children_of(&this.dir)).unwrap_or_default();
                this.git = status;
                cx.notify();
            })
            .ok();
        }));
    }

    fn git_state(&self, name: &str) -> Option<FileState> {
        self.git_states.get("").or_else(|| self.git_states.get(name)).copied()
    }

    /// Shows a short message in the status bar for a few seconds. Every tab shares it, like
    /// the outcome of a copy, so the latest message is the one shown.
    fn flash(&mut self, text: impl Into<SharedString>, cx: &mut Context<Self>) {
        let text = text.into();
        self.ops.update(cx, |ops, cx| ops.tell(text, cx));
    }

    fn on_ops_event(&mut self, event: &OpsEvent, cx: &mut Context<Self>) {
        if self.computer.is_some() {
            return;
        }
        match event {
            OpsEvent::Placed(paths) if self.search.is_none() => {
                if let Some(name) =
                    paths.iter().find(|p| p.parent() == Some(self.dir.as_path())).and_then(|p| p.file_name())
                {
                    self.load(self.dir.clone(), Focus::Name(name.to_string_lossy().into_owned()), cx);
                }
            }
            OpsEvent::Placed(_) | OpsEvent::Changed => {
                if self.search.is_some() {
                    self.run_search(cx);
                }
            }
        }
    }

    /// Where pasting and new folders go: the folder on screen, unless it's showing search
    /// results or drives.
    fn paste_target(&mut self, cx: &mut Context<Self>) -> Option<PathBuf> {
        if self.computer.is_some() || self.search.is_some() {
            self.flash("Open a folder first", cx);
            return None;
        }
        if !self.can_change(&self.dir.clone(), cx) {
            return None;
        }
        Some(self.dir.clone())
    }

    /// Files in a trash stay as they are: each has a note beside it saying where it came from,
    /// and renaming it, or adding files next to it, would leave the note pointing at nothing.
    fn can_change(&mut self, path: &Path, cx: &mut Context<Self>) -> bool {
        let allowed = !trash::is_in_trash(path);
        if !allowed {
            self.flash("Files in the trash can't be changed", cx);
        }
        allowed
    }

    fn selected_paths(&self) -> Vec<PathBuf> {
        self.selected_entry().map(|e| vec![e.path.clone()]).unwrap_or_default()
    }

    fn trash(&mut self, paths: Vec<PathBuf>, cx: &mut Context<Self>) {
        self.ops.update(cx, |ops, cx| ops.trash(paths, cx));
    }

    fn put_on_clipboard(&mut self, mode: Mode, paths: Vec<PathBuf>, cx: &mut Context<Self>) {
        if mode == Mode::Move && paths.iter().any(|p| !self.can_change(p, cx)) {
            return;
        }
        self.ops.update(cx, |ops, cx| ops.put_on_clipboard(mode, paths, cx));
    }

    fn paste_into(&mut self, dest: PathBuf, cx: &mut Context<Self>) {
        self.ops.update(cx, |ops, cx| ops.paste(dest, cx));
    }

    fn undo(&mut self, cx: &mut Context<Self>) {
        self.ops.update(cx, |ops, cx| ops.undo(cx));
    }

    fn new_folder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(dir) = self.paste_target(cx) else { return };
        match self.ops.update(cx, |ops, cx| ops.new_folder(&dir, cx)) {
            Ok(path) => {
                let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                self.load(dir, Focus::Name(name), cx);
                self.start_rename(path, window, cx);
            }
            Err(error) => self.flash(format!("Couldn't make a folder: {error}"), cx),
        }
    }

    /// Edits the entry's name in its row, with the part before the extension selected so
    /// typing replaces only that.
    fn start_rename(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        if !self.can_change(&path, cx) {
            return;
        }
        let Some(name) = path.file_name().map(|n| n.to_string_lossy().into_owned()) else { return };
        let stem = if path.is_dir() { name.len() } else { ops::split_extension(&name).0.len() };
        let input = cx.new(|cx| {
            let mut input = TextInput::new("", cx);
            input.set_text(name, 0..stem, cx);
            input
        });
        let handle = input.read(cx).focus_handle(cx);
        let events = cx.subscribe_in(&input, window, |this, _, event: &InputEvent, window, cx| match event {
            InputEvent::Submit => this.commit_rename(true, window, cx),
            InputEvent::Cancel => this.end_rename(window, cx),
            InputEvent::Changed => {}
        });
        // Clicking elsewhere keeps the new name, as in other file managers.
        let blur = cx.on_blur(&handle, window, |this, window, cx| this.commit_rename(false, window, cx));
        handle.focus(window, cx);
        self.renaming = Some(Renaming { path, input, _subscriptions: [events, blur] });
        cx.notify();
    }

    /// Renames to what was typed. A refused name keeps the field open after Enter, so it can
    /// be fixed; after a click elsewhere, the field closes and says why.
    fn commit_rename(&mut self, keep_open_on_error: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(renaming) = &self.renaming else { return };
        let path = renaming.path.clone();
        let text = renaming.input.read(cx).text().to_string();
        match self.ops.update(cx, |ops, cx| ops.rename(&path, &text, cx)) {
            Ok(renamed) => {
                self.end_rename(window, cx);
                if self.search.is_some() {
                    self.run_search(cx);
                } else if renamed.parent() == Some(self.dir.as_path())
                    && let Some(name) = renamed.file_name()
                {
                    self.load(self.dir.clone(), Focus::Name(name.to_string_lossy().into_owned()), cx);
                }
            }
            Err(error) => {
                self.flash(error, cx);
                if !keep_open_on_error {
                    self.end_rename(window, cx);
                }
            }
        }
    }

    /// Turns the address bar into a field holding the folder's path, all of it selected.
    fn edit_location(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.location_edit.is_some() {
            return;
        }
        let text = if self.computer.is_some() { String::new() } else { self.dir.display().to_string() };
        let input = cx.new(|cx| {
            let mut input = TextInput::new("Type a folder's path", cx);
            let len = text.len();
            input.set_text(text, 0..len, cx);
            input
        });
        let handle = input.read(cx).focus_handle(cx);
        let events = cx.subscribe_in(&input, window, |this, _, event: &InputEvent, window, cx| match event {
            InputEvent::Submit => this.go_to_typed(window, cx),
            InputEvent::Cancel => this.end_location_edit(window, cx),
            InputEvent::Changed => {}
        });
        // Leaving the field puts the path back as it was, as address bars do.
        let blur = cx.on_blur(&handle, window, |this, window, cx| this.end_location_edit(window, cx));
        handle.focus(window, cx);
        self.location_edit = Some(LocationEdit { input, _subscriptions: [events, blur] });
        cx.notify();
    }

    fn end_location_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.location_edit.take().is_some() {
            self.restore_focus(window, cx);
            cx.notify();
        }
    }

    /// Goes where the address bar says: a folder opens, a file opens its folder with the file
    /// selected, and a path that isn't there keeps the field open to fix it.
    fn go_to_typed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(edit) = &self.location_edit else { return };
        let typed = edit.input.read(cx).text().trim().to_string();
        if typed.is_empty() {
            return self.end_location_edit(window, cx);
        }
        let path = places::resolve_typed(&typed, &self.dir, &places::home());
        match std::fs::metadata(&path) {
            Ok(meta) if meta.is_dir() => {
                self.end_location_edit(window, cx);
                self.navigate(path, cx);
            }
            Ok(_) => {
                let (Some(parent), Some(name)) = (path.parent(), path.file_name()) else { return };
                let (parent, focus) = (parent.to_path_buf(), Focus::Name(name.to_string_lossy().into_owned()));
                self.end_location_edit(window, cx);
                if Location::Folder(parent.clone()) == self.location() {
                    self.load(parent, focus, cx);
                } else {
                    self.visit(Location::Folder(parent), Some(focus), cx);
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                self.flash(format!("Nothing at {}", path.display()), cx)
            }
            Err(error) => self.flash(format!("Can't open {}: {}", path.display(), describe_io_error(&error)), cx),
        }
    }

    fn end_rename(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.renaming.take().is_some() {
            self.restore_focus(window, cx);
            cx.notify();
        }
    }

    fn report(&mut self, result: std::io::Result<()>, what: &str, cx: &mut Context<Self>) {
        if let Err(error) = result {
            self.flash(format!("Couldn't open {what}: {error}"), cx);
        }
    }

    fn copy_text(&mut self, text: String, message: &'static str, cx: &mut Context<Self>) {
        cx.write_to_clipboard(ClipboardItem::new_string(text));
        self.flash(message, cx);
    }

    fn toggle_hidden(&mut self, cx: &mut Context<Self>) {
        self.show_hidden = !self.show_hidden;
        let focus = self.folder_entry().map_or(Focus::First, |e| Focus::Name(e.name.clone()));
        self.refilter(focus);
        self.count_folders(cx);
        self.run_search(cx);
        cx.notify();
    }

    /// The keyboard and the search field get back what they had before a menu opened.
    fn restore_focus(&self, window: &mut Window, cx: &mut Context<Self>) {
        match (&self.renaming, &self.search) {
            (Some(renaming), _) => renaming.input.read(cx).focus_handle(cx).focus(window, cx),
            (None, Some(search)) => search.input.read(cx).focus_handle(cx).focus(window, cx),
            (None, None) => self.focus.focus(window, cx),
        }
    }

    fn open_terminal(&mut self, dir: PathBuf, cx: &mut Context<Self>) {
        self.report(launch::open_terminal(&dir), "the terminal", cx);
    }

    /// Opens the folder on screen in the preferred editor: the project, not the selected file.
    fn open_in_editor(&mut self, cx: &mut Context<Self>) {
        let tools = cx.global::<DevTools>();
        let dir = self.dir.clone();
        if let Some(editor) = tools.editors.first().cloned() {
            self.report(launch::open_with(&editor.program, &dir), editor.name, cx);
        } else if tools.omarchy_editor.is_some() {
            self.report(launch::open_in_omarchy_editor(&dir), "the editor", cx);
        } else {
            self.flash("No editor found: install Cursor, Zed or VS Code", cx);
        }
    }

    /// The menu from the keyboard (Shift+F10 or the Menu key): under the selected row, or at
    /// the top of the list when nothing is selected.
    fn open_menu_from_keys(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.computer.is_some() {
            return;
        }
        let (bounds, offset) = {
            let state = self.scroll.0.borrow();
            (state.base_handle.bounds(), state.base_handle.offset())
        };
        let row = self.selected_row();
        let columns = self.columns.max(1);
        let tile = f32::from(bounds.size.width) / columns as f32;
        let y = match row {
            Some(ix) => bounds.origin.y + offset.y + px(self.item_height(cx) * ((ix / columns) as f32 + 1.)),
            None => bounds.origin.y + px(8.),
        };
        let x = bounds.origin.x + px(48. + row.map_or(0., |ix| (ix % columns) as f32 * tile));
        let position = gpui::point(x, y.clamp(bounds.top(), bounds.bottom()));
        self.open_menu(position, row.is_some(), window, cx);
    }

    /// The menu for the selected entry when `on_entry`, and for the folder itself otherwise.
    fn open_menu(&mut self, position: Point<Pixels>, on_entry: bool, window: &mut Window, cx: &mut Context<Self>) {
        let mut menu = MenuBuilder::default();
        let (has_clipboard, can_undo, copying) = {
            let ops = self.ops.read(cx);
            (ops.has_clipboard(), ops.can_undo(), ops.job.as_ref().map(|job| job.mode))
        };
        let tools = cx.global::<DevTools>();
        let editors = tools.editors.clone();
        let omarchy_editor = tools.omarchy_editor.clone();
        let in_trash = trash::is_in_trash(&self.dir);
        if let Some(mode) = copying {
            let label = if mode == Mode::Move { "Stop Moving" } else { "Stop Copying" };
            menu.entry(label, Some("Esc"), |this, _, cx| this.ops.update(cx, |ops, _| ops.stop()));
            menu.separator();
        }
        let entry = if on_entry { self.selected_entry().cloned() } else { None };
        match entry {
            Some(entry) => {
                menu.entry("Open", Some("Enter"), |this, _, cx| this.open_selected(cx));
                if entry.is_dir() {
                    menu.entry("Open in New Tab", Some("Ctrl+Enter"), |this, _, cx| this.open_selected_in_new_tab(cx));
                }
                if self.search.is_some() {
                    menu.entry("Show in Folder", Some("Alt+Enter"), |this, _, cx| this.reveal_selected(cx));
                }
                menu.separator();
                let dir = if entry.is_dir() {
                    entry.path.clone()
                } else {
                    entry.path.parent().unwrap_or(&self.dir).to_path_buf()
                };
                menu.entry("Open Terminal Here", None, move |this, _, cx| this.open_terminal(dir.clone(), cx));
                for editor in editors {
                    let path = entry.path.clone();
                    menu.entry(format!("Open in {}", editor.name), None, move |this, _, cx| {
                        this.report(launch::open_with(&editor.program, &path), editor.name, cx)
                    });
                }
                if let Some(name) = omarchy_editor {
                    let path = entry.path.clone();
                    menu.entry(format!("Open in {name}"), None, move |this, _, cx| {
                        this.report(launch::open_in_omarchy_editor(&path), "the editor", cx)
                    });
                }
                menu.separator();
                let changeable = !trash::is_in_trash(&entry.path);
                if changeable {
                    let path = entry.path.clone();
                    menu.entry("Cut", Some("Ctrl+X"), move |this, _, cx| {
                        this.put_on_clipboard(Mode::Move, vec![path.clone()], cx)
                    });
                }
                let path = entry.path.clone();
                menu.entry("Copy", Some("Ctrl+C"), move |this, _, cx| {
                    this.put_on_clipboard(Mode::Copy, vec![path.clone()], cx)
                });
                if entry.is_dir() && has_clipboard && changeable {
                    let dir = entry.path.clone();
                    menu.entry("Paste Into Folder", None, move |this, _, cx| this.paste_into(dir.clone(), cx));
                }
                if changeable {
                    menu.separator();
                    let path = entry.path.clone();
                    menu.entry("Rename…", Some("F2"), move |this, window, cx| {
                        this.start_rename(path.clone(), window, cx)
                    });
                    let path = entry.path.clone();
                    menu.entry("Move to Trash", Some("Delete"), move |this, _, cx| this.trash(vec![path.clone()], cx));
                }
                menu.separator();
                let path = entry.path.display().to_string();
                menu.entry("Copy Path", Some("Ctrl+Shift+C"), move |this, _, cx| {
                    this.copy_text(path.clone(), "Copied the path", cx)
                });
                let name = entry.name.clone();
                menu.entry("Copy Name", None, move |this, _, cx| this.copy_text(name.clone(), "Copied the name", cx));
            }
            None => {
                let dir = self.dir.clone();
                if !in_trash {
                    menu.entry("New Folder", Some("Ctrl+Shift+N"), |this, window, cx| this.new_folder(window, cx));
                    if has_clipboard {
                        let dir = dir.clone();
                        menu.entry("Paste", Some("Ctrl+V"), move |this, _, cx| this.paste_into(dir.clone(), cx));
                    }
                }
                if can_undo {
                    menu.entry("Undo", Some("Ctrl+Z"), |this, _, cx| this.undo(cx));
                }
                menu.separator();
                menu.entry("Open Terminal Here", Some("Ctrl+Alt+T"), {
                    let dir = dir.clone();
                    move |this, _, cx| this.open_terminal(dir.clone(), cx)
                });
                for (i, editor) in editors.into_iter().enumerate() {
                    let dir = dir.clone();
                    menu.entry(
                        format!("Open Folder in {}", editor.name),
                        (i == 0).then_some("Ctrl+Alt+E"),
                        move |this, _, cx| this.report(launch::open_with(&editor.program, &dir), editor.name, cx),
                    );
                }
                if let Some(name) = omarchy_editor {
                    let dir = dir.clone();
                    menu.entry(format!("Open Folder in {name}"), None, move |this, _, cx| {
                        this.report(launch::open_in_omarchy_editor(&dir), "the editor", cx)
                    });
                }
                menu.separator();
                let path = dir.display().to_string();
                menu.entry("Copy Folder Path", None, move |this, _, cx| {
                    this.copy_text(path.clone(), "Copied the folder's path", cx)
                });
                let hidden = if self.show_hidden { "Hide Hidden Files" } else { "Show Hidden Files" };
                menu.entry(hidden, Some("Ctrl+H"), |this, _, cx| this.toggle_hidden(cx));
                menu.entry("Reload", Some("F5"), |this, _, cx| this.reload(cx));
            }
        }
        self.show_menu(menu, position, Anchor::TopLeft, window, cx);
    }

    fn show_menu(
        &mut self,
        menu: MenuBuilder,
        position: Point<Pixels>,
        corner: Anchor,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let view = cx.new(|cx| ContextMenu::new(menu.items, cx));
        let events = cx.subscribe_in(&view, window, |this, _, event: &MenuEvent, window, cx| {
            let Some(menu) = this.menu.take() else { return };
            this.restore_focus(window, cx);
            if let MenuEvent::Confirm(ix) = event
                && let Some(Some(action)) = menu.actions.get(*ix)
            {
                action(this, window, cx);
            }
            cx.notify();
        });
        view.read(cx).focus_handle(cx).focus(window, cx);
        self.menu = Some(Menu { view, position, corner, actions: menu.actions, _events: events });
        cx.notify();
    }

    /// Re-reads the folder keeping the selected row, for changes made outside toca.
    fn reload(&mut self, cx: &mut Context<Self>) {
        let focus = match (self.folder_entry(), self.selected) {
            (Some(entry), Some(index)) => Focus::Keep { name: entry.name.clone(), index },
            _ => Focus::First,
        };
        self.load(self.dir.clone(), focus, cx);
    }

    /// Follows the open folder through inotify: a file created, removed, renamed or written
    /// there shows up without a key press. Opening and reading files are left out, or the
    /// listing's own read of the folder would trigger the next reload forever.
    fn watch(&mut self, cx: &mut Context<Self>) {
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

    fn refilter(&mut self, focus: Focus) {
        let filter = self.filter;
        self.visible = (0..self.entries.len())
            .filter(|&i| {
                let entry = &self.entries[i];
                (self.show_hidden || !entry.hidden)
                    && (filter == Filter::All || filter.admits(entry.is_dir(), self.mimes.mime.for_name(&entry.name)))
            })
            .collect();
        let named = |name: &String| self.visible.iter().position(|&i| &self.entries[i].name == name);
        let found = match &focus {
            Focus::Name(name) => named(name),
            Focus::Keep { name, index } => named(name).or(Some(*index)),
            Focus::First => None,
        };
        let last = self.visible.len().checked_sub(1);
        self.selected = last.map(|last| found.unwrap_or(0).min(last));
        // The list is showing search results, which a reload of the folder doesn't move. A
        // re-read of the same folder only scrolls if the selection went out of sight.
        if let Some(ix) = self.selected
            && self.search.is_none()
        {
            let strategy =
                if matches!(focus, Focus::Keep { .. }) { ScrollStrategy::Nearest } else { ScrollStrategy::Center };
            self.scroll.scroll_to_item(ix / self.columns.max(1), strategy);
        }
    }

    /// The selected row of the folder, whether or not a search is showing.
    fn folder_entry(&self) -> Option<&Entry> {
        self.selected.map(|ix| &self.entries[self.visible[ix]])
    }

    /// The selected row of whatever the list is showing. The Computer view lists drives, not
    /// entries, so there is none there, rather than the hidden folder's.
    fn selected_entry(&self) -> Option<&Entry> {
        match (&self.computer, &self.search) {
            (Some(_), _) => None,
            (None, Some(search)) => search.selected.map(|ix| &search.hits[ix].entry),
            (None, None) => self.folder_entry(),
        }
    }

    fn row_count(&self) -> usize {
        match (&self.computer, &self.search) {
            (Some(computer), _) => computer.drives.len(),
            (None, Some(search)) => search.hits.len(),
            (None, None) => self.visible.len(),
        }
    }

    fn selected_row(&self) -> Option<usize> {
        match (&self.computer, &self.search) {
            (Some(computer), _) => computer.selected,
            (None, Some(search)) => search.selected,
            (None, None) => self.selected,
        }
    }

    fn selected_drive(&self) -> Option<&Drive> {
        let computer = self.computer.as_ref()?;
        computer.selected.and_then(|ix| computer.drives.get(ix))
    }

    fn select(&mut self, ix: usize, cx: &mut Context<Self>) {
        let count = self.row_count();
        if count == 0 {
            return;
        }
        let ix = ix.min(count - 1);
        match (&mut self.computer, &mut self.search) {
            (Some(computer), _) => computer.selected = Some(ix),
            (None, Some(search)) => {
                search.selected = Some(ix);
                search.moved = true;
            }
            (None, None) => self.selected = Some(ix),
        }
        self.scroll.scroll_to_item(ix / self.columns.max(1), ScrollStrategy::Nearest);
        cx.notify();
    }

    /// A click on the empty space around the entries lets go of the selection.
    fn deselect(&mut self, cx: &mut Context<Self>) {
        match (&mut self.computer, &mut self.search) {
            (Some(computer), _) => computer.selected = None,
            (None, Some(search)) => {
                search.selected = None;
                search.moved = true;
            }
            (None, None) => self.selected = None,
        }
        cx.notify();
    }

    /// With nothing selected, the keys start from the first entry, or the last going back.
    fn step(&mut self, delta: isize, cx: &mut Context<Self>) {
        let last = self.row_count().saturating_sub(1) as isize;
        let next = match self.selected_row() {
            Some(current) => current as isize + delta,
            None if delta < 0 => last,
            None => 0,
        };
        self.select(next.clamp(0, last) as usize, cx);
    }

    fn open_selected(&mut self, cx: &mut Context<Self>) {
        if let Some(drive) = self.selected_drive() {
            let mount = drive.mount.clone();
            self.navigate(mount, cx);
            return;
        }
        let Some(entry) = self.selected_entry().cloned() else { return };
        if entry.is_dir() {
            self.navigate(entry.path, cx);
        } else if let Err(error) = launch::open(&entry.path) {
            self.flash(format!("Couldn't open {}: {error}", entry.name), cx);
        }
    }

    /// Opens the selected folder in a new tab; a file has nowhere else to open, so it opens as
    /// usual.
    fn open_selected_in_new_tab(&mut self, cx: &mut Context<Self>) {
        if let Some(drive) = self.selected_drive() {
            cx.emit(BrowserEvent::OpenInNewTab(drive.mount.clone()));
            return;
        }
        match self.selected_entry() {
            Some(entry) if entry.is_dir() => cx.emit(BrowserEvent::OpenInNewTab(entry.path.clone())),
            _ => self.open_selected(cx),
        }
    }

    /// Shows a search result in its folder, selected: the way from a file found deep down to
    /// the files beside it.
    fn reveal_selected(&mut self, cx: &mut Context<Self>) {
        let Some(entry) = self.selected_entry().cloned() else { return };
        let Some(parent) = entry.path.parent().map(Path::to_path_buf) else { return };
        if Location::Folder(parent.clone()) == self.location() {
            self.leave();
            self.load(parent, Focus::Name(entry.name), cx);
        } else {
            self.visit(Location::Folder(parent), Some(Focus::Name(entry.name)), cx);
        }
    }

    fn open_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // A search runs under a folder, and the Computer view isn't one.
        if self.computer.is_some() {
            return;
        }
        if let Some(search) = &self.search {
            let input = search.input.clone();
            input.update(cx, |input, cx| input.select_everything(cx));
            input.read(cx).focus_handle(cx).focus(window, cx);
            return;
        }
        let place = breadcrumbs(&self.dir).pop().map_or_else(String::new, |(label, _)| label);
        let input = cx.new(|cx| TextInput::new(format!("Search in {place}"), cx));
        let events = cx.subscribe(&input, |this, _, event: &InputEvent, cx| match event {
            InputEvent::Changed => this.run_search(cx),
            InputEvent::Submit => this.open_selected(cx),
            InputEvent::Cancel => this.close_search(cx),
        });
        input.read(cx).focus_handle(cx).focus(window, cx);
        self.search = Some(Search {
            input,
            hits: Vec::new(),
            selected: None,
            moved: false,
            running: false,
            cancel: Arc::default(),
            _run: None,
            _input_events: events,
        });
        self.scroll.scroll_to_item(0, ScrollStrategy::Top);
        cx.notify();
    }

    fn close_search(&mut self, cx: &mut Context<Self>) {
        if self.search.take().is_none() {
            return;
        }
        self.refocus_list = true;
        if let Some(ix) = self.selected {
            self.scroll.scroll_to_item(ix / self.columns.max(1), ScrollStrategy::Center);
        }
        cx.notify();
    }

    /// Starts over with what's in the search field: the walk in flight is told to stop, and a
    /// new one starts once typing pauses. Results come in batches while it runs.
    fn run_search(&mut self, cx: &mut Context<Self>) {
        let root = self.dir.clone();
        // Ctrl+H shows what's normally out of the way: hidden files, and those git ignores
        // (node_modules, build output), which otherwise bury what was looked for.
        let options = search::Options {
            show_hidden: self.show_hidden,
            respect_gitignore: !self.show_hidden,
            ..Default::default()
        };
        let Some(state) = self.search.as_mut() else { return };
        state.cancel.store(true, Ordering::Relaxed);
        let cancel = Arc::new(AtomicBool::new(false));
        state.cancel = cancel.clone();
        state.hits.clear();
        state.selected = None;
        state.moved = false;
        let Some(query) = Query::new(state.input.read(cx).text()) else {
            state.running = false;
            state._run = None;
            cx.notify();
            return;
        };
        state.running = true;
        state._run = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(SEARCH_DEBOUNCE).await;
            let (tx, mut rx) = futures::channel::mpsc::unbounded::<Vec<Hit>>();
            // The walk runs on its own threads rather than the app's pool: a search from the
            // home folder can take seconds, and the pool has other work to do meanwhile.
            std::thread::spawn(move || {
                search::search(&root, &query, options, &cancel, |batch| {
                    let _ = tx.unbounded_send(batch);
                })
            });
            while let Some(mut batch) = rx.next().await {
                while let Ok(more) = rx.try_recv() {
                    batch.extend(more);
                }
                if this.update(cx, |this, cx| this.add_hits(batch, cx)).is_err() {
                    return;
                }
            }
            this.update(cx, |this, cx| {
                if let Some(search) = &mut this.search {
                    search.running = false;
                    cx.notify();
                }
            })
            .ok();
        }));
        cx.notify();
    }

    fn add_hits(&mut self, batch: Vec<Hit>, cx: &mut Context<Self>) {
        let Some(search) = &mut self.search else { return };
        let kept = search.selected.filter(|_| search.moved).map(|ix| search.hits[ix].entry.path.clone());
        search.hits.extend(batch);
        search::rank(&mut search.hits);
        // Until the user picks, the best match is selected; after, theirs is kept, or none.
        search.selected = match search.moved {
            true => kept.and_then(|path| search.hits.iter().position(|hit| hit.entry.path == path)),
            false => Some(0),
        };
        if !search.moved {
            self.scroll.scroll_to_item(0, ScrollStrategy::Top);
        }
        cx.notify();
    }

    /// Up one folder, landing on the one it came from. Up from `/` is the Computer view, as up
    /// from a drive's root is "This PC" on Windows.
    fn go_parent(&mut self, cx: &mut Context<Self>) {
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

    /// A click on a column: by it, or the other way round if it already sorts.
    fn set_sort(&mut self, key: SortKey, cx: &mut Context<Self>) {
        self.change_sort(cx, |sort| {
            sort.descending = sort.key == key && !sort.descending;
            sort.key = key;
        });
    }

    /// Changes the window's order, which every tab follows, and puts this tab's list in it.
    fn change_sort(&mut self, cx: &mut Context<Self>, change: impl FnOnce(&mut Sort)) {
        layout::change(cx, |saved| change(&mut saved.sort));
        self.resort(cx);
    }

    fn resort(&mut self, cx: &mut Context<Self>) {
        let sort = layout::saved(cx).sort;
        let focus = self.folder_entry().map_or(Focus::First, |e| Focus::Name(e.name.clone()));
        let mut entries = (*self.entries).clone();
        // Folders are sorted by what they hold once it's counted.
        for entry in entries.iter_mut().filter(|e| e.is_dir()) {
            if let Some(size) = self.folder_sizes.get(&entry.path) {
                entry.size = *size;
            }
        }
        listing::sort_entries(&mut entries, sort);
        self.entries = Arc::new(entries);
        self.sorted_with = sort;
        self.refilter(focus);
        cx.notify();
    }

    fn set_filter(&mut self, filter: Filter, cx: &mut Context<Self>) {
        self.filter = filter;
        let focus = self.folder_entry().map_or(Focus::First, |e| Focus::Name(e.name.clone()));
        self.refilter(focus);
        self.count_folders(cx);
        cx.notify();
    }

    fn set_view(&mut self, view: View, cx: &mut Context<Self>) {
        layout::change(cx, |saved| saved.view = view);
        cx.notify();
    }

    fn zoom(&mut self, by: i8, cx: &mut Context<Self>) {
        layout::change(cx, |saved| {
            saved.zoom = match by {
                0 => 1,
                by => saved.zoom.saturating_add_signed(by).min(ZOOM_MAX),
            }
        });
        cx.notify();
    }

    /// How the list shows what it has: search results keep the table, whose column of folders
    /// says where each one was found.
    fn view(&self, cx: &App) -> View {
        if self.search.is_some() { View::Details } else { layout::saved(cx).view }
    }

    fn item_height(&self, cx: &App) -> f32 {
        let zoom = layout::saved(cx).zoom as usize;
        match self.view(cx) {
            View::Details => ROW_HEIGHT,
            View::List => LIST_HEIGHT[zoom],
            View::Grid => GRID_ICON[zoom] + GRID_EXTRA + 4.,
        }
    }

    /// About a page of the list's height, in entries: rows, or rows of tiles.
    fn page(&self, cx: &App) -> isize {
        let rows = ((PAGE as f32 * ROW_HEIGHT) / self.item_height(cx)).floor().max(1.) as usize;
        (rows * self.columns.max(1)) as isize
    }

    /// Typing a name jumps to it, as in most file managers; a pause starts a new name.
    fn on_key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        // Keys typed into the search field come through here too, on their way up.
        if self.search.is_some() || self.computer.is_some() || !self.focus.is_focused(window) {
            return;
        }
        let keystroke = &event.keystroke;
        let m = keystroke.modifiers;
        if m.control || m.alt || m.platform || m.function {
            return;
        }
        let Some(text) = keystroke.key_char.as_deref() else { return };
        if text.chars().count() != 1 || text.chars().any(|c| c.is_control() || c == ' ') {
            return;
        }
        let now = Instant::now();
        if self.typeahead_at.is_none_or(|at| now - at > TYPEAHEAD_RESET) {
            self.typeahead.clear();
        }
        self.typeahead_at = Some(now);
        self.typeahead.push_str(&text.to_lowercase());
        let prefix = &self.typeahead;
        if let Some(ix) =
            self.visible.iter().position(|&i| self.entries[i].name.to_lowercase().starts_with(prefix.as_str()))
        {
            self.select(ix, cx);
        }
        cx.stop_propagation();
    }

    fn render_rows(&mut self, range: Range<usize>, _: &mut Window, cx: &mut Context<Self>) -> Vec<Stateful<Div>> {
        let theme = cx.global::<Theme>().clone();
        let thumbnails = layout::saved(cx).thumbnails;
        range
            .map(|ix| {
                let (entry, folder) = match &self.search {
                    Some(search) => (&search.hits[ix].entry, Some(search.hits[ix].folder.clone())),
                    None => (&self.entries[self.visible[ix]], None),
                };
                let selected = self.selected_row() == Some(ix);
                let git = if folder.is_none() { self.git_state(&entry.name) } else { None };
                let ignored = git == Some(FileState::Ignored);
                let size = match entry.is_dir() {
                    true if folder.is_none() => self.folder_size_text(entry, cx).unwrap_or_default(),
                    true => String::new(),
                    false => fmt::size(entry.size),
                };
                let modified = entry.modified.map(|t| fmt::modified(t, &self.now)).unwrap_or_default();
                let row = div()
                    .id(ix)
                    .w_full()
                    .h(px(ROW_HEIGHT))
                    .px_2()
                    .gap_2()
                    .flex()
                    .items_center()
                    .rounded(theme.small_radius())
                    .when(selected, |row| row.bg(theme.selection))
                    .when(!selected, |row| row.hover(|row| row.bg(theme.hover)))
                    .when(entry.hidden || ignored, |row| row.opacity(0.6));
                Self::item_events(row, ix, cx)
                    .child(self.render_icon(entry, 20., Size::Normal, thumbnails, &theme, cx))
                    .child(match self.rename_field(entry, &theme) {
                        Some(field) => div().flex_1().min_w_0().child(field),
                        None => div().flex_1().min_w_0().truncate().child(entry.name.clone()),
                    })
                    .when_some(git.filter(|s| *s != FileState::Ignored), |row, state| {
                        row.child(
                            div()
                                .w(px(14.))
                                .flex_shrink_0()
                                .text_size(px(11.))
                                .font_weight(gpui::FontWeight::BOLD)
                                .text_color(git_color(state, &theme))
                                .child(state.letter()),
                        )
                    })
                    .when_some(folder, |row, folder| {
                        row.child(div().flex_1().min_w_0().truncate().text_color(theme.muted).child(folder))
                    })
                    .child(div().w(px(84.)).flex_shrink_0().text_right().text_color(theme.muted).child(size))
                    .child(
                        div()
                            .w(px(150.))
                            .flex_shrink_0()
                            .pl_4()
                            .text_right()
                            .text_color(theme.muted)
                            .truncate()
                            .child(modified),
                    )
            })
            .collect()
    }

    /// What the mouse does to an entry, in every view: a click selects it, a double click opens
    /// it, the middle button or Ctrl opens a folder in a new tab, the right one shows its menu.
    fn item_events(item: Stateful<Div>, ix: usize, cx: &mut Context<Self>) -> Stateful<Div> {
        item.on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
            // The list around the entry would take the click as one on its empty space.
            cx.stop_propagation();
            // While searching, the field keeps the keyboard, so typing goes on.
            if this.search.is_none() {
                this.focus.focus(window, cx);
            }
            this.select(ix, cx);
            if event.modifiers().control {
                this.open_selected_in_new_tab(cx);
            } else if event.click_count() >= 2 {
                this.open_selected(cx);
            }
        }))
        .on_mouse_down(
            MouseButton::Middle,
            cx.listener(move |this, _, _, cx| {
                this.select(ix, cx);
                this.open_selected_in_new_tab(cx);
            }),
        )
        .on_mouse_down(
            MouseButton::Right,
            cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                cx.stop_propagation();
                this.select(ix, cx);
                this.open_menu(event.position, true, window, cx);
            }),
        )
    }

    /// An entry's thumbnail, or the glyph for its type in the middle of the same square.
    fn render_icon(
        &self,
        entry: &Entry,
        side: f32,
        size: Size,
        thumbnails: bool,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> Div {
        let frame =
            div().w(icon_column(side, theme)).h(px(side)).flex().flex_shrink_0().items_center().justify_center();
        let thumb = if thumbnails { self.thumbs.update(cx, |thumbs, cx| thumbs.get(entry, size, cx)) } else { None };
        match thumb {
            // A small thumbnail fills its square; a large one keeps the picture's shape.
            Some(image) if side <= 20. => {
                frame.child(img(image).size(px(side)).object_fit(ObjectFit::Cover).rounded(px(3.)))
            }
            Some(image) => frame.child(img(image).size(px(side)).object_fit(ObjectFit::Contain).rounded(px(4.))),
            None => {
                let (glyph, tint) = icons::entry_in(entry, theme, cx);
                frame.text_color(tint).child(icons::glyph(glyph, icon_text(side, theme), theme))
            }
        }
    }

    /// The list around the entries: a click on its empty space lets go of the selection.
    fn list_space(&self, list: UniformList, cx: &mut Context<Self>) -> AnyElement {
        div()
            .id("list-space")
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .on_click(cx.listener(|this, _, _, cx| this.deselect(cx)))
            .child(list.track_scroll(&self.scroll).flex_1().px_1().pb_1())
            .into_any_element()
    }

    /// The name field when this entry is being renamed.
    fn rename_field(&self, entry: &Entry, theme: &Theme) -> Option<gpui::AnyElement> {
        let renaming = self.renaming.as_ref().filter(|r| r.path == entry.path)?;
        Some(
            div()
                .w_full()
                .min_w_0()
                .h(px(22.))
                .px_1()
                .flex()
                .items_center()
                .rounded(theme.small_radius())
                .border_1()
                .border_color(theme.accent)
                .bg(theme.bg)
                .text_size(theme.text_size)
                // A click in the field places the caret; it isn't a click on the entry.
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_mouse_up(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(renaming.input.clone())
                .into_any_element(),
        )
    }

    /// The List view: a larger icon, the name, and a line with the size and the date.
    fn render_list_rows(&mut self, range: Range<usize>, _: &mut Window, cx: &mut Context<Self>) -> Vec<Stateful<Div>> {
        let theme = cx.global::<Theme>().clone();
        let saved = layout::saved(cx);
        let zoom = saved.zoom as usize;
        range
            .map(|ix| {
                let entry = &self.entries[self.visible[ix]];
                let selected = self.selected == Some(ix);
                let git = self.git_state(&entry.name);
                let ignored = git == Some(FileState::Ignored);
                let modified = entry.modified.map(|t| fmt::modified(t, &self.now)).unwrap_or_default();
                let about = match entry.is_dir() {
                    true => match self.folder_size_text(entry, cx) {
                        Some(size) => format!("Folder  ·  {size}  ·  {modified}"),
                        None => format!("Folder  ·  {modified}"),
                    },
                    false => format!("{}  ·  {modified}", fmt::size(entry.size)),
                };
                let row = div()
                    .id(ix)
                    .w_full()
                    .h(px(LIST_HEIGHT[zoom]))
                    .px_2()
                    .gap_3()
                    .flex()
                    .items_center()
                    .rounded(theme.small_radius())
                    .when(selected, |row| row.bg(theme.selection))
                    .when(!selected, |row| row.hover(|row| row.bg(theme.hover)))
                    .when(entry.hidden || ignored, |row| row.opacity(0.6));
                let name = self
                    .rename_field(entry, &theme)
                    .unwrap_or_else(|| div().truncate().child(entry.name.clone()).into_any_element());
                Self::item_events(row, ix, cx)
                    .child(self.render_icon(entry, LIST_ICON[zoom], Size::Normal, saved.thumbnails, &theme, cx))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .child(name)
                            .child(div().text_size(px(12.)).text_color(theme.muted).truncate().child(about)),
                    )
                    .when_some(git.filter(|s| *s != FileState::Ignored), |row, state| {
                        row.child(
                            div()
                                .w(px(14.))
                                .flex_shrink_0()
                                .text_size(px(11.))
                                .font_weight(gpui::FontWeight::BOLD)
                                .text_color(git_color(state, &theme))
                                .child(state.letter()),
                        )
                    })
            })
            .collect()
    }

    /// The Grid view: rows of tiles, each a large thumbnail or icon with the name under it.
    fn render_grid_rows(&mut self, range: Range<usize>, _: &mut Window, cx: &mut Context<Self>) -> Vec<Stateful<Div>> {
        let theme = cx.global::<Theme>().clone();
        let saved = layout::saved(cx);
        let zoom = saved.zoom as usize;
        let (icon, columns) = (GRID_ICON[zoom], self.columns.max(1));
        // The tiles share the row's width, so the grid has no ragged gap on the right.
        let measured = self.list_width.get();
        let tile = if measured > 0. { ((measured - 8.) / columns as f32).floor() } else { GRID_TILE[zoom] };
        let size = if icon > 100. { Size::Large } else { Size::Normal };
        range
            .map(|row_ix| {
                let first = row_ix * columns;
                let last = (first + columns).min(self.visible.len());
                let tiles: Vec<_> = (first..last)
                    .map(|ix| {
                        let entry = &self.entries[self.visible[ix]];
                        let selected = self.selected == Some(ix);
                        let git = self.git_state(&entry.name);
                        let ignored = git == Some(FileState::Ignored);
                        let item = div()
                            .id(("tile", ix))
                            .relative()
                            .w(px(tile))
                            .h(px(icon + GRID_EXTRA))
                            .flex_shrink_0()
                            .p_2()
                            .gap_1p5()
                            .flex()
                            .flex_col()
                            .items_center()
                            .rounded(theme.radius.max(px(4.)))
                            .when(selected, |tile| tile.bg(theme.selection))
                            .when(!selected, |tile| tile.hover(|tile| tile.bg(theme.hover)))
                            .when(entry.hidden || ignored, |tile| tile.opacity(0.6));
                        let name = self.rename_field(entry, &theme).unwrap_or_else(|| {
                            div()
                                .w_full()
                                .text_center()
                                .text_size(px(12.))
                                .line_height(px(16.))
                                .line_clamp(2)
                                .child(entry.name.clone())
                                .into_any_element()
                        });
                        Self::item_events(item, ix, cx)
                            .child(self.render_icon(entry, icon, size, saved.thumbnails, &theme, cx))
                            .child(name)
                            .when_some(git.filter(|s| *s != FileState::Ignored), |tile, state| {
                                tile.child(
                                    div()
                                        .absolute()
                                        .top_1()
                                        .right_2()
                                        .text_size(px(11.))
                                        .font_weight(gpui::FontWeight::BOLD)
                                        .text_color(git_color(state, &theme))
                                        .child(state.letter()),
                                )
                            })
                    })
                    .collect();
                div().id(("grid-row", row_ix)).w_full().h(px(icon + GRID_EXTRA + 4.)).flex().children(tiles)
            })
            .collect()
    }

    fn render_header(&self, cx: &mut Context<Self>) -> Div {
        let sort = layout::saved(cx).sort;
        let theme = cx.global::<Theme>();
        let column = |id: &'static str, label: &'static str, key: SortKey| {
            let arrow = (sort.key == key).then_some(if sort.descending { icons::SORT_DOWN } else { icons::SORT_UP });
            div()
                .id(id)
                .flex()
                .gap_1()
                .cursor_pointer()
                .hover(|s| s.text_color(theme.fg))
                .on_click(cx.listener(move |this, _, _, cx| this.set_sort(key, cx)))
                .child(label)
                .children(arrow)
        };
        let row = div()
            .h(px(26.))
            .mx_1()
            .px_2()
            .flex_shrink_0()
            .gap_2()
            .flex()
            .items_center()
            .text_color(theme.muted)
            .text_size(px(12.))
            .child(div().w(icon_column(20., theme)).flex_shrink_0());
        // Results are in order of how well they match, which a click on a column would undo.
        if self.search.is_some() {
            return row
                .child(div().flex_1().child("Name"))
                .child(div().flex_1().child("Folder"))
                .child(div().w(px(84.)).text_right().child("Size"))
                .child(div().w(px(150.)).pl_4().text_right().child("Modified"));
        }
        row.child(div().flex_1().child(column("sort-name", "Name", SortKey::Name)))
            .child(div().w(px(84.)).flex().justify_end().child(column("sort-size", "Size", SortKey::Size)))
            .child(div().w(px(150.)).pl_4().flex().justify_end().child(column(
                "sort-modified",
                "Modified",
                SortKey::Modified,
            )))
    }

    fn render_toolbar(&self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.global::<Theme>().clone();
        let button = |id: &'static str, glyph: &'static str, enabled: bool| {
            div()
                .id(id)
                .size(px(28.))
                .flex()
                .flex_shrink_0()
                .items_center()
                .justify_center()
                .rounded(theme.small_radius())
                .text_color(if enabled { theme.fg } else { theme.muted.opacity(0.5) })
                .when(enabled, |b| b.cursor_pointer().hover(|s| s.bg(theme.hover)))
                .child(glyph)
        };
        let location = match &self.location_edit {
            Some(edit) => div()
                .flex_1()
                .min_w_0()
                .px_1()
                // Clicks in the field place the caret; anywhere else ends editing.
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(edit.input.clone())
                .into_any_element(),
            None => self.render_crumbs(window, cx).into_any_element(),
        };
        let editing = self.location_edit.is_some();
        div()
            .h(px(44.))
            .px_2()
            .gap_1()
            .flex()
            .items_center()
            .flex_shrink_0()
            .child(
                button("back", icons::BACK, !self.back.is_empty())
                    .on_click(cx.listener(|this, _, _, cx| this.go_history(true, cx))),
            )
            .child(
                button("forward", icons::FORWARD, !self.forward.is_empty())
                    .on_click(cx.listener(|this, _, _, cx| this.go_history(false, cx))),
            )
            // The address bar: the path as buttons, and the whole strip a field to type a path
            // into, or to copy this one from, when clicked between them.
            .child(
                div()
                    .id("location")
                    .ml_1()
                    .flex_1()
                    .min_w_0()
                    .h(px(30.))
                    .px_1()
                    .flex()
                    .items_center()
                    .rounded(theme.small_radius())
                    .bg(theme.surface)
                    .border_1()
                    .border_color(if editing { theme.accent } else { theme.border })
                    .when(!editing, |bar| {
                        bar.cursor_text().on_click(cx.listener(|this, _, window, cx| this.edit_location(window, cx)))
                    })
                    .child(location),
            )
            .when_some(self.git.as_ref().filter(|_| self.computer.is_none()), |bar, git| {
                let mut counts = Vec::new();
                if git.ahead > 0 {
                    counts.push(format!("↑{}", git.ahead));
                }
                if git.behind > 0 {
                    counts.push(format!("↓{}", git.behind));
                }
                let changed = git.changed();
                bar.child(
                    // Framed like the address bar beside it, and as tall.
                    div()
                        .ml_1()
                        .h(px(30.))
                        .px_2p5()
                        .gap_1p5()
                        .flex()
                        .flex_shrink_0()
                        .items_center()
                        .rounded(theme.small_radius())
                        .bg(theme.surface)
                        .border_1()
                        .border_color(theme.border)
                        .text_size(px(12.))
                        .child(div().text_color(theme.hue(Hue::Magenta)).child(icons::BRANCH))
                        .child(git.branch.clone().unwrap_or_else(|| "detached".into()))
                        .when(!counts.is_empty(), |chip| {
                            chip.child(div().text_color(theme.muted).child(counts.join(" ")))
                        })
                        .when(changed > 0, |chip| {
                            chip.child(div().text_color(theme.hue(Hue::Yellow)).child(format!("● {changed}")))
                        }),
                )
            })
            .when(self.computer.is_none(), |bar| bar.child(self.render_view_buttons(cx)))
    }

    /// The buttons for how the list shows the folder: filter and order, the three views, the
    /// preview, and the options for icons.
    fn render_view_buttons(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.global::<Theme>().clone();
        let window_layout = layout::get(cx);
        let (saved, preview) = (window_layout.saved, window_layout.preview);
        let button = |id: &'static str, on: bool| {
            div()
                .id(id)
                .size(px(28.))
                .flex()
                .flex_shrink_0()
                .items_center()
                .justify_center()
                .rounded(theme.small_radius())
                .cursor_pointer()
                .text_color(if on { theme.fg } else { theme.muted })
                .when(on, |b| b.bg(theme.hover))
                .hover(|s| s.bg(theme.hover).text_color(theme.fg))
        };
        let divider = || div().w(px(1.)).h(px(16.)).mx_1().flex_shrink_0().bg(theme.border);
        let icon = |glyph| icons::glyph(glyph, theme.text_size, &theme);
        let view_button = |id: &'static str, glyph: &'static str, view: View| {
            button(id, saved.view == view)
                .on_click(cx.listener(move |this, _, _, cx| this.set_view(view, cx)))
                .child(icon(glyph))
        };
        let filtered = self.filter != Filter::All;
        div()
            .ml_1()
            .flex()
            .flex_shrink_0()
            .items_center()
            .gap_0p5()
            .child(
                button("filter", filtered)
                    .when(filtered, |b| b.text_color(theme.accent))
                    .on_click(cx.listener(|this, event: &ClickEvent, window, cx| {
                        this.open_filter_menu(event.position(), window, cx)
                    }))
                    .child(icon(icons::FILTER)),
            )
            .child({
                let glyph = if saved.sort.descending { icons::SORTED_DOWN } else { icons::SORTED_UP };
                button("sort", false)
                    .on_click(cx.listener(|this, event: &ClickEvent, window, cx| {
                        this.open_sort_menu(event.position(), window, cx)
                    }))
                    .child(icon(glyph))
            })
            .child(divider())
            .child(view_button("view-list", icons::VIEW_LIST, View::List))
            .child(view_button("view-details", icons::VIEW_DETAILS, View::Details))
            .child(view_button("view-grid", icons::VIEW_GRID, View::Grid))
            .child(divider())
            .child(
                button("view-options", false)
                    .on_click(cx.listener(|this, event: &ClickEvent, window, cx| {
                        this.open_options_menu(event.position(), window, cx)
                    }))
                    .child(icon(icons::OPTIONS)),
            )
            // Last, over the pane it opens.
            .child(
                button("toolbar-preview", preview)
                    .on_click(cx.listener(|this, _, _, cx| this.toggle_preview(cx)))
                    .child(icon(icons::PREVIEW_PANE)),
            )
    }

    /// Menus open under the button that asked for them.
    fn below(position: Point<Pixels>) -> Point<Pixels> {
        gpui::point(position.x - px(12.), position.y + px(18.))
    }

    fn open_filter_menu(&mut self, position: Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        let mut menu = MenuBuilder::default();
        for filter in Filter::ALL {
            menu.check(filter.label(), self.filter == filter, None, move |this, _, cx| this.set_filter(filter, cx));
            if filter == Filter::Folders {
                menu.separator();
            }
        }
        menu.separator();
        menu.check("Hidden Files", self.show_hidden, Some("Ctrl+H"), |this, _, cx| this.toggle_hidden(cx));
        self.show_menu(menu, Self::below(position), Anchor::TopLeft, window, cx);
    }

    fn open_sort_menu(&mut self, position: Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        let sort = layout::saved(cx).sort;
        let mut menu = MenuBuilder::default();
        for key in SortKey::ALL {
            menu.check(key.label(), sort.key == key, None, move |this, _, cx| this.change_sort(cx, |s| s.key = key));
        }
        menu.separator();
        menu.check("Ascending", !sort.descending, None, |this, _, cx| this.change_sort(cx, |s| s.descending = false));
        menu.check("Descending", sort.descending, None, |this, _, cx| this.change_sort(cx, |s| s.descending = true));
        menu.separator();
        menu.check("Folders First", sort.folders_first, None, |this, _, cx| {
            this.change_sort(cx, |s| s.folders_first = !s.folders_first)
        });
        self.show_menu(menu, Self::below(position), Anchor::TopLeft, window, cx);
    }

    fn open_options_menu(&mut self, position: Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        let saved = layout::saved(cx);
        let mut menu = MenuBuilder::default();
        for (zoom, label, hint) in
            [(0, "Small Icons", "Ctrl+-"), (1, "Medium Icons", "Ctrl+0"), (2, "Large Icons", "Ctrl+=")]
        {
            menu.check(label, saved.zoom == zoom, Some(hint), move |_, _, cx| {
                layout::change(cx, |saved| saved.zoom = zoom);
                cx.notify();
            });
        }
        menu.separator();
        menu.check("Thumbnails", saved.thumbnails, None, |_, _, cx| {
            layout::change(cx, |saved| saved.thumbnails = !saved.thumbnails);
            cx.notify();
        });
        self.show_menu(menu, Self::below(position), Anchor::TopLeft, window, cx);
    }

    /// The preferences, from the button at the foot of the sidebar: the menu opens upwards
    /// from it.
    pub fn open_preferences_menu(&mut self, position: Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        let settings = prefs::get(cx);
        let mut menu = MenuBuilder::default();
        menu.check("Folder Sizes", settings.folder_sizes, Some("Slower"), |_, _, cx| {
            prefs::change(cx, |s| s.folder_sizes = !s.folder_sizes)
        });
        menu.check("Git Status", settings.git_status, None, |_, _, cx| {
            prefs::change(cx, |s| s.git_status = !s.git_status)
        });
        let above = gpui::point(position.x - px(12.), position.y - px(18.));
        self.show_menu(menu, above, Anchor::BottomLeft, window, cx);
    }

    /// The path as buttons, with the parent-folder button before them. A path too long for the
    /// bar keeps its first step and its last ones, with "…" for those between: clicking it, like
    /// clicking the bar, shows the whole path to edit.
    fn render_crumbs(&self, window: &mut Window, cx: &mut Context<Self>) -> Div {
        let theme = cx.global::<Theme>().clone();
        let crumb = |id: (&'static str, usize), label: String, current: bool| {
            div()
                .id(id)
                .flex_shrink_0()
                .px_1p5()
                .py_0p5()
                .rounded(theme.small_radius())
                .cursor_pointer()
                .when(current, |c| c.text_color(theme.fg).font_weight(gpui::FontWeight::SEMIBOLD))
                .when(!current, |c| c.text_color(theme.muted))
                .hover(|s| s.bg(theme.hover))
                .child(label)
        };
        let chevron = || div().flex_shrink_0().text_color(theme.muted).child(icons::CHEVRON);
        let up = self.computer.is_none();
        let mut row = div().flex_1().min_w_0().flex().items_center().gap_0p5().overflow_hidden().child(
            div()
                .id("up")
                .size(px(24.))
                .flex()
                .flex_shrink_0()
                .items_center()
                .justify_center()
                .rounded(theme.small_radius())
                .text_color(if up { theme.muted } else { theme.muted.opacity(0.4) })
                .when(up, |b| {
                    b.cursor_pointer().hover(|s| s.bg(theme.hover).text_color(theme.fg)).on_click(cx.listener(
                        |this, _, _, cx| {
                            cx.stop_propagation();
                            this.go_parent(cx);
                        },
                    ))
                })
                .child(icons::PARENT),
        );
        let (measured, this) = (self.crumbs_width.clone(), cx.entity().downgrade());
        row = row.relative().child(
            canvas(
                move |bounds, _, cx| {
                    let width = f32::from(bounds.size.width);
                    if (measured.get() - width).abs() > 0.5 {
                        measured.set(width);
                        this.update(cx, |_, cx| cx.notify()).ok();
                    }
                },
                |_, _, _, _| {},
            )
            .absolute()
            .inset_0(),
        );
        if self.computer.is_some() {
            return row.child(crumb(("crumb", 0), "Computer".into(), true));
        }
        let trail = breadcrumbs(&self.dir);
        // The font is monospaced, so the width a crumb takes is close to its length in
        // characters; what's left of the window for the bar decides how many fit.
        let char_width = f32::from(theme.text_size) * 0.6;
        let width_of = |label: &str| label.chars().count() as f32 * char_width + 12. + char_width + 4.;
        // Taken from the window: the sidebar, the back and forward buttons, the parent button,
        // the branch chip, and padding.
        let git = self.git.as_ref().map_or(0., |git| {
            let label = git.branch.as_deref().map_or(8, str::len) + 8;
            label as f32 * char_width + 40.
        });
        let panes = layout::get(cx);
        let preview = if panes.preview && self.computer.is_none() { panes.saved.preview } else { 0. };
        let estimate = f32::from(window.viewport_size().width) - panes.saved.sidebar - preview - 80. - 40. - 30. - git;
        // Once the row has been drawn its real width is known, less the parent-folder button.
        let measured = self.crumbs_width.get();
        let room = if measured > 0. { measured - 30. } else { estimate };
        let mut shown: Vec<usize> = (0..trail.len()).collect();
        let total = |shown: &[usize]| shown.iter().map(|&i| width_of(&trail[i].0)).sum::<f32>();
        let mut collapsed = false;
        while shown.len() > 2 && total(&shown) + if collapsed { width_of("…") } else { 0. } > room {
            shown.remove(1);
            collapsed = true;
        }
        for (n, &i) in shown.iter().enumerate() {
            if n > 0 {
                row = row.child(chevron());
            }
            if n == 1 && collapsed {
                // Clicking "…" falls through to the bar, which opens the path for editing.
                row = row.child(crumb(("ellipsis", 0), "…".into(), false)).child(chevron());
            }
            let (label, path) = trail[i].clone();
            let current = path == self.dir;
            row = row.child(crumb(("crumb", i), label, current).on_click(cx.listener(move |this, _, _, cx| {
                cx.stop_propagation();
                this.navigate(path.clone(), cx);
            })));
        }
        row
    }

    /// Starts reading what the preview shows for the selected entry, if it isn't already.
    fn sync_preview(&mut self, cx: &mut Context<Self>) {
        let Some(entry) = self.selected_entry().cloned() else {
            self.preview_loading = None;
            self._preview_load = None;
            return;
        };
        let current = self.preview.as_ref().is_some_and(|p| p.path == entry.path && p.modified == entry.modified);
        if current || self.preview_loading.as_ref() == Some(&entry.path) {
            return;
        }
        self.preview_loading = Some(entry.path.clone());
        let mime = self.thumbs.read(cx).mime_for(&entry.name).map(str::to_string);
        self._preview_load = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(PREVIEW_DELAY).await;
            let info = cx.background_spawn(async move { read_preview(&entry, mime) }).await;
            this.update(cx, |this, cx| {
                this.preview_loading = None;
                this.preview = Some(info);
                cx.notify();
            })
            .ok();
        }));
    }

    /// What the preview pane shows for the selection. The window places it, beside the tabs, as a
    /// sidebar of its own.
    pub fn render_preview(&mut self, cx: &mut Context<Self>) -> AnyElement {
        self.sync_preview(cx);
        self.preview_contents(cx).into_any_element()
    }

    fn preview_contents(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.global::<Theme>().clone();
        let width = layout::saved(cx).preview;
        let pane = div().id("preview").size_full().p_4().flex().flex_col().gap_3().overflow_y_scroll();
        let Some(entry) = self.selected_entry().cloned() else {
            return pane.child(div().text_color(theme.muted).child("Nothing selected"));
        };
        let info = self.preview.as_ref().filter(|p| p.path == entry.path);
        let thumb = self.thumbs.update(cx, |thumbs, cx| thumbs.get(&entry, Size::XLarge, cx));
        let (glyph, tint) = icons::entry_in(&entry, &theme, cx);
        // The picture keeps a landscape shape as the pane is made wider or narrower.
        let frame = div()
            .w_full()
            .h(px(((width - 32.) * 0.72).clamp(140., 460.)))
            .flex_shrink_0()
            .rounded(theme.radius.max(px(4.)))
            .bg(theme.bg)
            .overflow_hidden()
            .flex();
        let visual = if let Some(image) = thumb {
            frame.p_2().child(img(image).size_full().object_fit(ObjectFit::Contain))
        } else if let Some(lines) = info.and_then(|i| i.text.as_ref()) {
            frame.p_3().child(
                div()
                    .flex()
                    .flex_col()
                    .text_size(px(11.))
                    .line_height(px(16.))
                    .text_color(theme.fg)
                    .children(lines.iter().map(|line| div().whitespace_nowrap().child(line.clone()))),
            )
        } else {
            frame.items_center().justify_center().text_color(tint).child(icons::glyph(glyph, px(64.), &theme))
        };

        // Every row is there from the first frame and filled in as what's read from the disk
        // arrives, so nothing below it moves when it does.
        let mime = self.thumbs.read(cx).mime_for(&entry.name).map(str::to_string);
        let later = |value: Option<String>| match (value, info) {
            (Some(value), _) => value,
            (None, Some(_)) => "—".to_string(),
            (None, None) => "\u{a0}".to_string(),
        };
        let mut facts: Vec<(&str, String)> = Vec::new();
        if let Some(kind) = describe_kind(&entry, mime.as_deref()) {
            facts.push(("Kind", kind));
        }
        if entry.is_dir() {
            let items = info.and_then(|i| i.items);
            facts.push(("Contains", later(items.map(|n| if n == 1 { "1 item".into() } else { format!("{n} items") }))));
            if let Some(size) = self.folder_size_text(&entry, cx) {
                facts.push(("Size", size));
            }
        } else {
            facts.push(("Size", fmt::size(entry.size)));
        }
        if is_image(mime.as_deref()) {
            facts.push(("Dimensions", later(info.and_then(|i| i.dimensions).map(|(w, h)| format!("{w} × {h}")))));
        }
        if let Some(modified) = entry.modified {
            facts.push(("Modified", fmt::modified(modified, &self.now)));
        }
        if let Some(folder) = entry.path.parent().filter(|p| *p != self.dir) {
            facts.push(("Folder", folder.display().to_string()));
        }
        pane.child(visual).child(div().font_weight(gpui::FontWeight::SEMIBOLD).child(entry.name.clone())).child(
            div().flex().flex_col().gap_1p5().text_size(px(12.)).children(facts.into_iter().map(|(label, value)| {
                div()
                    .flex()
                    .gap_3()
                    .child(div().w(px(76.)).flex_shrink_0().text_color(theme.muted).child(label))
                    .child(div().flex_1().min_w_0().child(value))
            })),
        )
    }

    fn render_computer(&self, computer: &Computer, cx: &mut Context<Self>) -> gpui::AnyElement {
        let theme = cx.global::<Theme>().clone();
        if computer.drives.is_empty() {
            let text = if computer.loading { "" } else { "No drives are mounted" };
            return div()
                .flex_1()
                .flex()
                .items_center()
                .justify_center()
                .text_color(theme.muted)
                .child(text)
                .into_any_element();
        }
        let tiles = computer.drives.iter().enumerate().map(|(ix, drive)| {
            let selected = computer.selected == Some(ix);
            let fraction = drive.space.map_or(0., |s| s.fraction());
            // Nearly full is worth noticing from across the room, as on Windows.
            let bar = if fraction >= 0.9 { theme.error } else { theme.accent };
            let usage = match drive.space {
                Some(space) => format!("{} free of {}", fmt::size(space.free), fmt::size(space.total)),
                None => "Size unknown".to_string(),
            };
            let mut details = vec![drives::describe_fs(&drive.fs_type)];
            if let Some(label) = drive.label.as_ref().filter(|l| **l != drive.name) {
                details.insert(0, label.clone());
            }
            div()
                .id(("drive", ix))
                .w(px(320.))
                .p_3()
                .gap_3()
                .flex()
                .items_center()
                .rounded(theme.radius.max(px(4.)))
                .border_1()
                .cursor_pointer()
                .when(selected, |tile| tile.bg(theme.selection).border_color(theme.accent))
                .when(!selected, |tile| {
                    tile.bg(theme.surface).border_color(theme.border).hover(|tile| tile.bg(theme.hover))
                })
                .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                    cx.stop_propagation();
                    this.focus.focus(window, cx);
                    this.select(ix, cx);
                    if event.modifiers().control {
                        this.open_selected_in_new_tab(cx);
                    } else if event.click_count() >= 2 {
                        this.open_selected(cx);
                    }
                }))
                .child(
                    div()
                        .w(px(36.))
                        .flex_shrink_0()
                        .flex()
                        .justify_center()
                        .text_color(if selected { theme.accent } else { theme.muted })
                        .child(icons::glyph(icons::drive(drive), px(30.), &theme)),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap_1p5()
                        .child(
                            div()
                                .flex()
                                .items_baseline()
                                .justify_between()
                                .gap_2()
                                .child(
                                    div()
                                        .min_w_0()
                                        .truncate()
                                        .font_weight(gpui::FontWeight::SEMIBOLD)
                                        .child(drive.name.clone()),
                                )
                                .child(
                                    div()
                                        .flex_shrink_0()
                                        .text_size(px(11.))
                                        .text_color(theme.muted)
                                        .child(details.join(" · ")),
                                ),
                        )
                        .child(
                            div()
                                .h(px(6.))
                                .w_full()
                                .rounded_full()
                                .bg(theme.border)
                                .child(div().h_full().w(relative(fraction)).rounded_full().bg(bar)),
                        )
                        .child(div().text_size(px(12.)).text_color(theme.muted).child(usage)),
                )
        });
        div()
            .id("drives")
            .flex_1()
            .overflow_y_scroll()
            .p_4()
            .flex()
            .flex_col()
            .gap_2()
            .child(div().text_size(px(12.)).text_color(theme.muted).child("Drives"))
            .child(div().flex().flex_wrap().gap_3().children(tiles))
            .on_click(cx.listener(|this, _, _, cx| this.deselect(cx)))
            .into_any_element()
    }

    fn render_search_bar(&self, search: &Search, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.global::<Theme>().clone();
        let focused = search.input.read(cx).focus_handle(cx).is_focused(window);
        div()
            .h(px(34.))
            .mx_2()
            .mb_1()
            .px_2p5()
            .gap_2()
            .flex()
            .flex_shrink_0()
            .items_center()
            .rounded(theme.small_radius())
            .bg(theme.surface)
            .border_1()
            .border_color(if focused { theme.accent } else { theme.border })
            .child(div().text_color(if focused { theme.accent } else { theme.muted }).child(icons::SEARCH))
            .child(search.input.clone())
            .child(
                div()
                    .id("close-search")
                    .flex_shrink_0()
                    .px_1p5()
                    .rounded(theme.small_radius())
                    .text_size(px(11.))
                    .text_color(theme.muted)
                    .cursor_pointer()
                    .hover(|s| s.bg(theme.hover).text_color(theme.fg))
                    .on_click(cx.listener(|this, _, _, cx| this.close_search(cx)))
                    .child("Esc"),
            )
    }

    fn toggle_preview(&mut self, cx: &mut Context<Self>) {
        layout::toggle_preview(cx);
        cx.notify();
    }

    fn render_status(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.global::<Theme>();
        let left = match &self.search {
            _ if let Some(computer) = &self.computer => match computer.drives.len() {
                _ if computer.loading => "Loading…".to_string(),
                1 => "1 drive".to_string(),
                n => format!("{n} drives"),
            },
            Some(search) => {
                let mut left = match search.hits.len() {
                    1 => "1 result".to_string(),
                    n => format!("{n} results"),
                };
                if search.hits.len() >= search::Options::default().limit {
                    left.push_str(" (showing the first)");
                }
                if search.running {
                    left = format!("Searching…  {left}");
                }
                left
            }
            None if self.loading => "Loading…".to_string(),
            None if self.filter != Filter::All => {
                let shown = self.entries.iter().filter(|e| self.show_hidden || !e.hidden).count();
                format!("{} of {shown}  ·  {}", self.visible.len(), self.filter.label())
            }
            None => {
                let hidden = self.entries.len() - self.visible.len();
                let mut left = match self.visible.len() {
                    1 => "1 item".to_string(),
                    n => format!("{n} items"),
                };
                if hidden > 0 {
                    left.push_str(&format!(", {hidden} hidden"));
                }
                left
            }
        };
        let drive = self.selected_drive().map(|drive| {
            let place = drive.mount.display().to_string();
            match drive.space {
                Some(space) => format!("{place}  ·  {} used ({:.0}%)", fmt::size(space.used), space.fraction() * 100.),
                None => place,
            }
        });
        let ops = self.ops.read(cx);
        let job = ops.job_line();
        let notice = ops.notice.clone();
        let stop = job.is_some().then(|| {
            div()
                .id("stop-job")
                .flex_shrink_0()
                .px_1p5()
                .rounded(theme.small_radius())
                .border_1()
                .border_color(theme.border)
                .text_color(theme.fg)
                .cursor_pointer()
                .hover(|s| s.bg(theme.hover))
                .on_click(cx.listener(|this, _, _, cx| this.ops.update(cx, |ops, _| ops.stop())))
                .child("Stop  Esc")
        });
        let right =
            job.as_ref().map(|(line, _)| line.clone().into()).or(notice).or(drive.map(Into::into)).unwrap_or_else(
                || {
                    self.selected_entry()
                        .map(|e| match &self.search {
                            Some(_) => e.path.strip_prefix(&self.dir).unwrap_or(&e.path).display().to_string(),
                            None if e.is_dir() => e.name.clone(),
                            None => format!("{}  ·  {}", e.name, fmt::size(e.size)),
                        })
                        .unwrap_or_default()
                        .into()
                },
            );
        let bar =
            job.map(|(_, fraction)| div().absolute().top_0().left_0().h(px(2.)).w(relative(fraction)).bg(theme.accent));
        div()
            .relative()
            .h(px(28.))
            .px_3()
            .flex()
            .items_center()
            .justify_between()
            .gap_4()
            .flex_shrink_0()
            .text_size(px(12.))
            .text_color(theme.muted)
            .children(bar)
            .child(div().flex_shrink_0().child(left))
            .child(
                div()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(div().min_w_0().truncate().child(right))
                    .children(stop),
            )
    }
}

impl EventEmitter<BrowserEvent> for Browser {}

impl Focusable for Browser {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for Browser {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.global::<Theme>().clone();
        if std::mem::take(&mut self.refocus_list) {
            self.restore_focus(window, cx);
        }
        if layout::saved(cx).sort != self.sorted_with && !self.loading {
            self.resort(cx);
        }
        let view = self.view(cx);
        let zoom = layout::saved(cx).zoom as usize;
        let columns = if view == View::Grid && self.computer.is_none() {
            ((self.list_width.get() - 8.) / GRID_TILE[zoom]).floor().max(1.) as usize
        } else {
            1
        };
        if columns != self.columns {
            self.columns = columns;
            if let Some(ix) = self.selected {
                self.scroll.scroll_to_item(ix / columns, ScrollStrategy::Nearest);
            }
        }
        let placeholder = |text: String, color| {
            div()
                .flex_1()
                .flex()
                .items_center()
                .justify_center()
                .text_center()
                .text_color(color)
                .child(text)
                .into_any_element()
        };
        let body = if let Some(computer) = &self.computer {
            self.render_computer(computer, cx)
        } else if let Some(search) = &self.search {
            if search.hits.is_empty() {
                let typed = !search.input.read(cx).text().trim().is_empty();
                let place = breadcrumbs(&self.dir).pop().map_or_else(String::new, |(label, _)| label);
                let left_out = if self.show_hidden {
                    ""
                } else {
                    "\nHidden files and those git ignores are left out: Ctrl+H includes them"
                };
                let text = match (typed, search.running) {
                    (false, _) => format!("Type to find files in {place} and the folders inside it{left_out}"),
                    (true, true) => "Searching…".to_string(),
                    (true, false) => format!("Nothing matches{left_out}"),
                };
                placeholder(text, theme.muted)
            } else {
                let list = uniform_list(
                    "results",
                    search.hits.len(),
                    cx.processor(|this, range: Range<usize>, window, cx| this.render_rows(range, window, cx)),
                );
                self.list_space(list, cx)
            }
        } else if let Some(error) = &self.error {
            div()
                .flex_1()
                .flex()
                .items_center()
                .justify_center()
                .text_color(theme.error)
                .child(error.clone())
                .into_any_element()
        } else if self.visible.is_empty() && !self.loading {
            div()
                .flex_1()
                .flex()
                .items_center()
                .justify_center()
                .text_color(theme.muted)
                .child("This folder is empty")
                .into_any_element()
        } else {
            let count = self.visible.len();
            let list = match view {
                View::Details => uniform_list(
                    "entries",
                    count,
                    cx.processor(|this, range: Range<usize>, window, cx| this.render_rows(range, window, cx)),
                ),
                View::List => uniform_list(
                    "entries-list",
                    count,
                    cx.processor(|this, range: Range<usize>, window, cx| this.render_list_rows(range, window, cx)),
                ),
                View::Grid => uniform_list(
                    "entries-grid",
                    count.div_ceil(columns),
                    cx.processor(|this, range: Range<usize>, window, cx| this.render_grid_rows(range, window, cx)),
                ),
            };
            self.list_space(list, cx)
        };

        div()
            .key_context("Browser")
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::on_key_down))
            // A click anywhere but the name field ends renaming, keeping the new name: most of
            // the view takes no focus, so the field wouldn't notice otherwise.
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| {
                    if this.renaming.is_some() {
                        this.commit_rename(false, window, cx);
                    }
                    if this.location_edit.is_some() {
                        this.end_location_edit(window, cx);
                    }
                }),
            )
            .on_action(cx.listener(|this, _: &SelectNext, _, cx| this.step(this.columns.max(1) as isize, cx)))
            .on_action(cx.listener(|this, _: &SelectPrev, _, cx| this.step(-(this.columns.max(1) as isize), cx)))
            // Sideways only means something between the tiles of the grid.
            .on_action(cx.listener(|this, _: &SelectLeft, _, cx| {
                if this.columns > 1 {
                    this.step(-1, cx)
                }
            }))
            .on_action(cx.listener(|this, _: &SelectRight, _, cx| {
                if this.columns > 1 {
                    this.step(1, cx)
                }
            }))
            .on_action(cx.listener(|this, _: &PageDown, _, cx| this.step(this.page(cx), cx)))
            .on_action(cx.listener(|this, _: &PageUp, _, cx| this.step(-this.page(cx), cx)))
            .on_action(cx.listener(|this, _: &ViewList, _, cx| this.set_view(View::List, cx)))
            .on_action(cx.listener(|this, _: &ViewDetails, _, cx| this.set_view(View::Details, cx)))
            .on_action(cx.listener(|this, _: &ViewGrid, _, cx| this.set_view(View::Grid, cx)))
            .on_action(cx.listener(|this, _: &ZoomIn, _, cx| this.zoom(1, cx)))
            .on_action(cx.listener(|this, _: &ZoomOut, _, cx| this.zoom(-1, cx)))
            .on_action(cx.listener(|this, _: &ZoomReset, _, cx| this.zoom(0, cx)))
            .on_action(cx.listener(|this, _: &SelectFirst, _, cx| this.select(0, cx)))
            .on_action(cx.listener(|this, _: &SelectLast, _, cx| this.select(usize::MAX, cx)))
            .on_action(cx.listener(|this, _: &Open, _, cx| this.open_selected(cx)))
            .on_action(cx.listener(|this, _: &OpenInNewTab, _, cx| this.open_selected_in_new_tab(cx)))
            .on_action(cx.listener(|this, _: &GoParent, _, cx| this.go_parent(cx)))
            .on_action(cx.listener(|this, _: &GoBack, _, cx| this.go_history(true, cx)))
            .on_action(cx.listener(|this, _: &GoForward, _, cx| this.go_history(false, cx)))
            .on_action(cx.listener(|this, _: &GoHome, _, cx| this.navigate(places::home(), cx)))
            .on_action(cx.listener(
                |this, _: &Reload, _, cx| {
                    if this.computer.is_some() { this.load_drives(cx) } else { this.reload(cx) }
                },
            ))
            .on_action(cx.listener(|this, _: &ToggleHidden, _, cx| this.toggle_hidden(cx)))
            .on_action(cx.listener(|this, _: &OpenTerminal, _, cx| this.open_terminal(this.dir.clone(), cx)))
            .on_action(cx.listener(|this, _: &OpenInEditor, _, cx| this.open_in_editor(cx)))
            .on_action(cx.listener(|this, _: &OpenMenu, window, cx| this.open_menu_from_keys(window, cx)))
            .on_action(cx.listener(|this, _: &MoveToTrash, _, cx| {
                let paths = this.selected_paths();
                this.trash(paths, cx);
            }))
            .on_action(cx.listener(|this, _: &Rename, window, cx| {
                if let Some(path) = this.selected_paths().pop() {
                    this.start_rename(path, window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &CutFiles, _, cx| {
                let paths = this.selected_paths();
                this.put_on_clipboard(Mode::Move, paths, cx);
            }))
            .on_action(cx.listener(|this, _: &CopyFiles, _, cx| {
                let paths = this.selected_paths();
                this.put_on_clipboard(Mode::Copy, paths, cx);
            }))
            .on_action(cx.listener(|this, _: &PasteFiles, _, cx| {
                if let Some(dir) = this.paste_target(cx) {
                    this.paste_into(dir, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &Undo, _, cx| this.undo(cx)))
            .on_action(cx.listener(|this, _: &NewFolder, window, cx| this.new_folder(window, cx)))
            .on_action(cx.listener(|this, _: &EditLocation, window, cx| this.edit_location(window, cx)))
            .on_action(cx.listener(|this, _: &CopyPath, _, cx| {
                let path = this.selected_entry().map_or_else(|| this.dir.clone(), |e| e.path.clone());
                this.copy_text(path.display().to_string(), "Copied the path", cx);
            }))
            .on_action(cx.listener(|this, _: &Find, window, cx| this.open_search(window, cx)))
            .on_action(cx.listener(|this, _: &CloseSearch, _, cx| {
                if this.search.is_some() {
                    this.close_search(cx);
                } else {
                    this.ops.update(cx, |ops, _| ops.stop());
                }
            }))
            .on_action(cx.listener(|this, _: &Reveal, _, cx| this.reveal_selected(cx)))
            .on_action(cx.listener(|this, _: &TogglePreview, _, cx| this.toggle_preview(cx)))
            .size_full()
            .flex()
            .flex_col()
            .child(self.render_toolbar(window, cx))
            .when_some(self.search.as_ref(), |this, search| this.child(self.render_search_bar(search, window, cx)))
            .child(
                div().flex_1().min_h_0().flex().child(
                    div()
                        .relative()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .on_mouse_down(
                            MouseButton::Right,
                            cx.listener(|this, event: &MouseDownEvent, window, cx| {
                                if this.computer.is_none() {
                                    this.deselect(cx);
                                    this.open_menu(event.position, false, window, cx);
                                }
                            }),
                        )
                        .when(self.computer.is_none() && view == View::Details, |this| {
                            this.child(self.render_header(cx))
                        })
                        .child(body)
                        .child({
                            // The grid fits as many tiles in a row as the list's width holds.
                            let (measured, this) = (self.list_width.clone(), cx.entity().downgrade());
                            canvas(
                                move |bounds, _, cx| {
                                    let width = f32::from(bounds.size.width);
                                    if (measured.get() - width).abs() > 0.5 {
                                        measured.set(width);
                                        this.update(cx, |_, cx| cx.notify()).ok();
                                    }
                                },
                                |_, _, _, _| {},
                            )
                            .absolute()
                            .inset_0()
                        }),
                ),
            )
            .child(self.render_status(cx))
            .when_some(self.menu.as_ref(), |this, menu| {
                this.child(
                    deferred(
                        anchored()
                            .anchor(menu.corner)
                            .position(menu.position)
                            .snap_to_window_with_margin(px(8.))
                            .child(menu.view.clone()),
                    )
                    .with_priority(1),
                )
            })
    }
}

/// The path as clickable pieces. Inside the home folder it starts at "~", which is shorter and
/// is where nearly everything the user opens lives.
fn breadcrumbs(dir: &Path) -> Vec<(String, PathBuf)> {
    let home = places::home();
    let (mut path, rest, first) = match dir.strip_prefix(&home) {
        Ok(rest) => (home.clone(), rest.to_path_buf(), "~".to_string()),
        Err(_) => (PathBuf::from("/"), dir.strip_prefix("/").unwrap_or(dir).to_path_buf(), "/".to_string()),
    };
    let mut crumbs = vec![(first, path.clone())];
    for part in rest.components() {
        path.push(part);
        crumbs.push((part.as_os_str().to_string_lossy().into_owned(), path.clone()));
    }
    crumbs
}

/// Reads what the preview pane shows about `entry`. Runs off the UI thread: a folder's items
/// are counted and a text file's start is read.
/// What sort of thing an entry is, in words, from its name alone.
fn describe_kind(entry: &Entry, mime: Option<&str>) -> Option<String> {
    if entry.is_dir() {
        return Some("Folder".to_string());
    }
    mime.map(|m| toca_core::mime::describe(m).unwrap_or_else(|| m.to_string()))
}

fn is_image(mime: Option<&str>) -> bool {
    mime.is_some_and(|m| m.starts_with("image/"))
}

fn read_preview(entry: &Entry, mime: Option<String>) -> PreviewInfo {
    PreviewInfo {
        path: entry.path.clone(),
        modified: entry.modified,
        dimensions: is_image(mime.as_deref()).then(|| thumbnails::image_size(&entry.path)).flatten(),
        text: (!entry.is_dir() && textual(mime.as_deref(), entry.size)).then(|| read_text(&entry.path)).flatten(),
        items: entry.is_dir().then(|| std::fs::read_dir(&entry.path).map(|d| d.count()).ok()).flatten(),
    }
}

/// Types worth showing as text. A file of no known type gets a look too, if it's small: a
/// dotfile or a `LICENSE` is text more often than not, and a NUL byte gives a binary away.
fn textual(mime: Option<&str>, size: u64) -> bool {
    match mime {
        Some(m) => {
            m.starts_with("text/")
                || matches!(
                    m,
                    "application/json"
                        | "application/xml"
                        | "application/toml"
                        | "application/x-shellscript"
                        | "application/x-yaml"
                        | "application/yaml"
                        | "application/javascript"
                        | "application/sql"
                        | "application/x-desktop"
                        | "application/x-wine-extension-ini"
                )
        }
        None => size <= 1024 * 1024,
    }
}

fn read_text(path: &Path) -> Option<Vec<String>> {
    use std::io::Read;
    let mut bytes = Vec::with_capacity(PREVIEW_BYTES);
    std::fs::File::open(path).ok()?.take(PREVIEW_BYTES as u64).read_to_end(&mut bytes).ok()?;
    if bytes.contains(&0) {
        return None;
    }
    // The read may have cut a character in two at the end; what's before it is shown.
    let text = match std::str::from_utf8(&bytes) {
        Ok(text) => text,
        Err(error) if error.error_len().is_none() => std::str::from_utf8(&bytes[..error.valid_up_to()]).ok()?,
        Err(_) => return None,
    };
    Some(text.lines().take(PREVIEW_LINES).map(|line| line.replace('\t', "    ").chars().take(200).collect()).collect())
}

pub fn folder_name(dir: &Path) -> String {
    if dir == places::home() {
        return "Home".into();
    }
    dir.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| dir.display().to_string())
}

/// The size an entry's icon is drawn at in a square of this side.
fn icon_text(side: f32, theme: &Theme) -> Pixels {
    if side > 24. { px(side * 0.6) } else { theme.text_size }
}

/// The column for icons in squares of this side: the square, or wider where the font draws one
/// of the icons wider, so every icon in it is centred in the same place.
fn icon_column(side: f32, theme: &Theme) -> Pixels {
    px(side).max(icons::entry_column(icon_text(side, theme), theme))
}

fn git_color(state: FileState, theme: &Theme) -> Hsla {
    match state {
        FileState::Conflicted | FileState::Deleted => theme.error,
        FileState::Modified => theme.hue(Hue::Yellow),
        FileState::Renamed => theme.hue(Hue::Blue),
        FileState::Added | FileState::Untracked => theme.hue(Hue::Green),
        FileState::Ignored => theme.muted,
    }
}

fn describe_io_error(error: &std::io::Error) -> String {
    match error.kind() {
        std::io::ErrorKind::PermissionDenied => "You don't have permission to open this folder".into(),
        std::io::ErrorKind::NotFound => "This folder no longer exists".into(),
        _ => error.to_string(),
    }
}
