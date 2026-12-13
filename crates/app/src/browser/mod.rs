//! One folder view: the list, the keyboard on it, and the history behind it.

use std::{
    cell::{Cell, RefCell},
    collections::{HashMap, HashSet},
    ops::Range,
    path::{Path, PathBuf},
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant, SystemTime},
};

use futures::StreamExt;
use gpui::{
    Anchor, AnyElement, App, ClickEvent, ClipboardItem, Context, Div, Entity, EventEmitter, FocusHandle, Focusable,
    Hsla, KeyBinding, KeyDownEvent, Modifiers, MouseButton, MouseDownEvent, MouseUpEvent, ObjectFit, Pixels, Point,
    ScrollStrategy, SharedString, Stateful, StyledImage, Subscription, Task, UniformList, UniformListScrollHandle,
    Window, actions, anchored, canvas, deferred, div, img, prelude::*, px, relative, uniform_list,
};
use jiff::Zoned;
use notify::{EventKind, RecursiveMode, Watcher};
use toca_core::{
    archive,
    chooser::{Choice, FileFilter},
    drives::{self, Drive},
    fmt,
    git::{self, FileState, RepoStatus},
    launch,
    layout::{Column, View, ZOOM_MAX},
    listing::{self, Entry, Filter, Sort, SortKey},
    ops::{self, Mode},
    places::{self, Place, PlaceKind},
    search::{self, Hit, Query},
    sizes,
    theme::Hue,
    thumbnails::Size,
    trash,
};

use crate::{
    cloud_mounts,
    context_menu::{ContextMenu, MenuEvent, MenuItem},
    dev_tools::DevTools,
    file_ops::{FileOps, Ops, OpsEvent, Work},
    icons, layout,
    mount_watch::Mounts,
    prefs,
    scrollbar::Scrollbar,
    text_input::{InputEvent, TextInput},
    theme::Theme,
    thumbs::{self, ThumbStore, Thumbs},
};

mod address;
mod band;
mod bookmarks;
mod cloud_trash;
mod computer;
mod drag;
mod fetch;
mod files;
mod find;
mod folder_sizes;
mod grid;
mod items;
mod kept;
mod list;
mod menus;
mod navigation;
mod password;
mod picker;
mod place_menus;
mod preview;
mod properties;
mod question;
mod render;
mod repo;
mod selection;
mod status;
mod table;
mod toolbar;
mod view;

// What the parts keep in the view's state, and the helpers more than one of them uses.
use self::{
    address::LocationEdit,
    files::Renaming,
    find::Search,
    folder_sizes::SizeJob,
    items::icon_column,
    list::LIST_ICON,
    menus::Menu,
    password::PasswordPrompt,
    properties::Properties,
    question::Question,
    repo::git_color,
    table::{NAME_MIN, git_letter},
    view::{GRID_EXTRA, GRID_ICON, GRID_TILE, LIST_HEIGHT, ROW_HEIGHT},
};

actions!(
    browser,
    [
        SelectNext,
        SelectPrev,
        SelectAll,
        ExtendFirst,
        ExtendLast,
        ExtendLeft,
        ExtendRight,
        CursorNext,
        CursorPrev,
        CursorLeft,
        CursorRight,
        ToggleSelected,
        InvertSelection,
        Bookmark,
        ExtendNext,
        ExtendPrev,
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
        OpenFilterMenu,
        OpenSortMenu,
        OpenViewOptions,
        OpenPreferences,
        ShowProperties,
        MoveToTrash,
        DeleteForever,
        Rename,
        CutFiles,
        CopyFiles,
        PasteFiles,
        Undo,
        NewFolder,
        EditLocation,
    ]
);

/// What a folder view asks of the window around it.
pub enum BrowserEvent {
    OpenInNewTab(PathBuf),
    /// A file opened in the chooser: the one picked.
    Chosen(PathBuf),
    /// A file selected in the chooser, which a save takes the name of.
    Selected(PathBuf),
    /// A drive to mount, and open once it is when `true`.
    Mount(toca_core::drives::Unmounted, bool),
    /// The drive mounted at the path to unmount, with its name.
    Unmount(PathBuf, String),
    /// The trash of the cloud account rclone calls this, to show on a sheet.
    ShowCloudTrash(String),
}

pub use self::{
    drag::{DragChip, FileDrag},
    menus::MenuAnchors,
    picker::Picking,
    properties::bind_keys as bind_properties_keys,
    question::bind_keys as bind_question_keys,
};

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
    /// The drives still being asked how full they are.
    asking: HashSet<PathBuf>,
    /// The drives that didn't answer.
    silent: HashSet<PathBuf>,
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

pub struct Browser {
    focus: FocusHandle,
    dir: PathBuf,
    entries: Arc<Vec<Entry>>,
    /// The folder `entries` were read from: `dir` changes as soon as another folder is asked
    /// for, these once it's read.
    listed: PathBuf,
    /// Takes the last folder's files out of the list when the next folder is slow to read.
    _unlist: Option<Task<()>>,
    /// A file in a cloud account being brought down to be opened.
    fetching: Option<fetch::Fetch>,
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
    /// The folder is in a cloud account: what's in it is fetched to be read, so nothing is read
    /// that wasn't asked for, such as thumbnails, folder sizes or git status.
    in_cloud: bool,
    /// The folder is in a Google Drive account, whose site shows any of its files.
    in_drive: bool,
    now: Zoned,
    scroll: UniformListScrollHandle,
    scrollbar: Scrollbar,
    typeahead: String,
    typeahead_at: Option<Instant>,
    search: Option<Search>,
    /// Shown instead of the folder while the view is on the Computer view; `dir` keeps the
    /// folder it came from.
    computer: Option<Computer>,
    /// Set in the file chooser: what it lets through.
    picking: Option<Picking>,
    /// In a chooser that picks several, those picked, in the order of the list. While it's
    /// empty, the selected row is the selection.
    chosen: Vec<PathBuf>,
    /// The row a range picked with Shift starts from.
    anchor: Option<PathBuf>,
    thumbs: Entity<Thumbs>,
    /// The repository the folder is in, if any, and the state of each of its entries.
    git: Option<RepoStatus>,
    git_states: HashMap<String, FileState>,
    _git: Option<Task<()>>,
    /// How much each folder in the list holds, when the preference for it is on: what was
    /// remembered of it at first, then its fresh count once that's in.
    folder_sizes: HashMap<PathBuf, u64>,
    /// Folders being counted, and those counted since this folder was opened.
    counting: HashSet<PathBuf>,
    counted: HashSet<PathBuf>,
    sizing: Option<SizeJob>,
    _prefs: Subscription,
    menu: Option<Menu>,
    /// The toolbar button pressed while its own menu was open: the press closes the menu, and
    /// the click it ends doesn't open it again.
    closing_menu: Option<&'static str>,
    ops: Entity<FileOps>,
    _ops: [gpui::Subscription; 2],
    renaming: Option<Renaming>,
    /// A box drawn with the mouse to select what it touches.
    band: Option<band::Band>,
    /// A step of the address bar pressed, where, and whether a drag of its folder started.
    crumb_press: Option<(PathBuf, Point<Pixels>, bool)>,
    /// Asking before deleting for good.
    question: Option<Question>,
    /// The password of an archive being taken apart, asked for.
    password: Option<PasswordPrompt>,
    properties: Option<Properties>,
    location_edit: Option<LocationEdit>,
    /// How wide the path's row was when last drawn, to know how many steps fit in it.
    crumbs_width: Rc<Cell<f32>>,
    anchors: MenuAnchors,
    /// How wide the list was when last drawn, and how many tiles a row of the grid held then.
    list_width: Rc<Cell<f32>>,
    columns: usize,
    /// File types by name, for the filter.
    mimes: Arc<thumbs::Shared>,
    preview: Option<toca_core::preview::PreviewInfo>,
    /// The entry the preview is being read for, so a render doesn't start the same read twice.
    preview_loading: Option<PathBuf>,
    _preview_load: Option<Task<()>>,
    /// How what a cloud file's preview needs is being brought down, or was.
    cloud_preview: Option<preview::CloudPreview>,
    preview_stop: Option<Arc<AtomicBool>>,
    _preview_tick: Option<Task<()>>,
    _thumbs_ready: gpui::Subscription,
    /// Set when the list should take keyboard focus back at the next render, as when a search
    /// closes from code that has no window at hand.
    refocus_list: bool,
    _load: Option<Task<()>>,
    /// The folder being watched, with the watcher and the task that reloads on its events.
    _watch: Option<(PathBuf, notify::RecommendedWatcher, Task<()>)>,
    /// Drives mounted and taken out, and what's learned of the cloud accounts, for the Computer
    /// view.
    _mounts: [gpui::Subscription; 3],
}

impl Browser {
    pub fn new(dir: PathBuf, select: Option<String>, cx: &mut Context<Self>) -> Self {
        // A tab closed while downloading takes its entry off the sidebar with it.
        let fetch_key = format!("fetch:{}", cx.entity_id());
        cx.on_release(move |_, cx| crate::activity::end(&fetch_key, cx)).detach();
        let thumbs = cx.global::<ThumbStore>().0.clone();
        let mimes = thumbs.read(cx).shared();
        let ops = cx.global::<Ops>().0.clone();
        let mut this = Self {
            focus: cx.focus_handle(),
            dir: dir.clone(),
            entries: Arc::default(),
            listed: PathBuf::new(),
            _unlist: None,
            fetching: None,
            visible: Vec::new(),
            selected: None,
            sorted_with: layout::saved(cx).sort,
            filter: Filter::All,
            show_hidden: layout::saved(cx).hidden,
            back: Vec::new(),
            forward: Vec::new(),
            remembered: HashMap::new(),
            error: None,
            loading: true,
            in_cloud: false,
            in_drive: false,
            now: fmt::now(),
            scroll: UniformListScrollHandle::new(),
            scrollbar: Scrollbar::default(),
            typeahead: String::new(),
            typeahead_at: None,
            search: None,
            computer: None,
            picking: None,
            chosen: Vec::new(),
            anchor: None,
            _thumbs_ready: cx.observe(&thumbs, |_, _, cx| cx.notify()),
            thumbs,
            git: None,
            git_states: HashMap::new(),
            _git: None,
            folder_sizes: HashMap::new(),
            counting: HashSet::new(),
            counted: HashSet::new(),
            sizing: None,
            _prefs: cx.observe_global::<prefs::Prefs>(|this, cx| this.apply_prefs(cx)),
            menu: None,
            closing_menu: None,
            _ops: [
                cx.observe(&ops, |_, _, cx| cx.notify()),
                cx.subscribe(&ops, |this, _, event: &OpsEvent, cx| this.on_ops_event(event, cx)),
            ],
            ops,
            renaming: None,
            band: None,
            crumb_press: None,
            question: None,
            password: None,
            properties: None,
            location_edit: None,
            crumbs_width: Rc::default(),
            anchors: MenuAnchors::default(),
            list_width: Rc::default(),
            columns: 1,
            mimes,
            preview: None,
            preview_loading: None,
            _preview_load: None,
            cloud_preview: None,
            preview_stop: None,
            _preview_tick: None,
            refocus_list: false,
            _load: None,
            _watch: None,
            _mounts: [
                cx.observe_global::<Mounts>(|this, cx| {
                    if this.computer.is_some() {
                        this.load_drives(cx);
                    } else if this.search.is_none() && this.dir.starts_with(toca_core::cloud::mount_root()) {
                        // An account mounted again, as its sign-in changed, shows what it has.
                        this.reload(cx);
                    }
                }),
                cx.observe_global::<cloud_mounts::Known>(|this, cx| {
                    this.note_drive(cx);
                    let Some(computer) = &mut this.computer else { return cx.notify() };
                    for drive in computer.drives.iter_mut().filter(|drive| drive.is_cloud()) {
                        drive.space = cloud_mounts::space(&drive.mount, cx).or(drive.space);
                    }
                    cx.notify();
                }),
                // A kept folder's runs show in its status bar as they go.
                cx.observe_global::<crate::keeping::Keeping>(|_, cx| cx.notify()),
            ],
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
        if self.computer.is_some() {
            "Computer".into()
        } else {
            toca_core::address::folder_name(&self.dir, &places::home())
        }
    }
}

impl EventEmitter<BrowserEvent> for Browser {}

impl Focusable for Browser {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}
