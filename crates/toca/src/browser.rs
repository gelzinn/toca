//! One folder view: the list, the keyboard on it, and the history behind it.

use std::{
    collections::HashMap,
    ops::Range,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use futures::StreamExt;
use gpui::{
    App, ClickEvent, Context, Div, Entity, EventEmitter, FocusHandle, Focusable, KeyDownEvent, MouseButton,
    ScrollStrategy, SharedString, Stateful, Subscription, Task, UniformListScrollHandle, Window,
    actions, div, prelude::*, px, uniform_list,
};
use jiff::Zoned;
use notify::{EventKind, RecursiveMode, Watcher};
use toca_core::{
    fmt, launch,
    listing::{self, Entry, Sort, SortKey},
    places,
    search::{self, Hit, Query},
};

use crate::{
    icons,
    text_input::{InputEvent, TextInput},
    theme::Theme,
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
    ]
);

const ROW_HEIGHT: f32 = 28.;
const PAGE: usize = 15;
const TYPEAHEAD_RESET: Duration = Duration::from_millis(900);
/// A build or a copy can touch a folder hundreds of times a second; one reload per burst is
/// enough.
const WATCH_DEBOUNCE: Duration = Duration::from_millis(150);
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

/// Which row to select once a folder has been read.
enum Focus {
    First,
    Name(String),
}

pub struct Browser {
    focus: FocusHandle,
    dir: PathBuf,
    entries: Arc<Vec<Entry>>,
    /// Indices into `entries` that are shown: hidden files are filtered here, not re-read.
    visible: Vec<usize>,
    /// Index into `visible`.
    selected: Option<usize>,
    sort: Sort,
    show_hidden: bool,
    back: Vec<PathBuf>,
    forward: Vec<PathBuf>,
    /// The row each folder had selected when it was left, so going back lands on it again.
    remembered: HashMap<PathBuf, String>,
    error: Option<SharedString>,
    status: Option<SharedString>,
    loading: bool,
    now: Zoned,
    scroll: UniformListScrollHandle,
    typeahead: String,
    typeahead_at: Option<Instant>,
    search: Option<Search>,
    /// Set when the list should take keyboard focus back at the next render, as when a search
    /// closes from code that has no window at hand.
    refocus_list: bool,
    _load: Option<Task<()>>,
    /// The folder being watched, with the watcher and the task that reloads on its events.
    _watch: Option<(PathBuf, notify::RecommendedWatcher, Task<()>)>,
}

impl Browser {
    pub fn new(dir: PathBuf, select: Option<String>, cx: &mut Context<Self>) -> Self {
        let mut this = Self {
            focus: cx.focus_handle(),
            dir: dir.clone(),
            entries: Arc::default(),
            visible: Vec::new(),
            selected: None,
            sort: Sort::default(),
            show_hidden: false,
            back: Vec::new(),
            forward: Vec::new(),
            remembered: HashMap::new(),
            error: None,
            status: None,
            loading: true,
            now: fmt::now(),
            scroll: UniformListScrollHandle::new(),
            typeahead: String::new(),
            typeahead_at: None,
            search: None,
            refocus_list: false,
            _load: None,
            _watch: None,
        };
        this.load(dir, select.map_or(Focus::First, Focus::Name), cx);
        this
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Opens `dir` in this view, recording where it came from.
    pub fn navigate(&mut self, dir: PathBuf, cx: &mut Context<Self>) {
        if dir == self.dir {
            return;
        }
        self.leave();
        self.back.push(std::mem::replace(&mut self.dir, dir.clone()));
        self.forward.clear();
        let focus = self.remembered.get(&dir).cloned().map_or(Focus::First, Focus::Name);
        self.load(dir, focus, cx);
    }

    fn leave(&mut self) {
        if let Some(entry) = self.folder_entry() {
            self.remembered.insert(self.dir.clone(), entry.name.clone());
        }
        if self.search.take().is_some() {
            self.refocus_list = true;
        }
    }

    fn load(&mut self, dir: PathBuf, focus: Focus, cx: &mut Context<Self>) {
        let sort = self.sort;
        self.loading = true;
        self.status = None;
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
            this.update(cx, |this, cx| this.finish_load(dir, result, focus, cx)).ok();
        }));
    }

    fn finish_load(
        &mut self,
        dir: PathBuf,
        result: std::io::Result<Vec<Entry>>,
        focus: Focus,
        cx: &mut Context<Self>,
    ) {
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
        if !watched {
            self.watch(cx);
        }
        cx.notify();
    }

    /// Re-reads the folder keeping the selected row, for changes made outside toca.
    fn reload(&mut self, cx: &mut Context<Self>) {
        let focus = self.folder_entry().map_or(Focus::First, |e| Focus::Name(e.name.clone()));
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
        self.visible = (0..self.entries.len())
            .filter(|&i| self.show_hidden || !self.entries[i].hidden)
            .collect();
        let found = match &focus {
            Focus::Name(name) => self.visible.iter().position(|&i| &self.entries[i].name == name),
            Focus::First => None,
        };
        self.selected = found.or((!self.visible.is_empty()).then_some(0));
        // The list is showing search results, which a reload of the folder doesn't move.
        if let Some(ix) = self.selected
            && self.search.is_none()
        {
            self.scroll.scroll_to_item(ix, ScrollStrategy::Center);
        }
    }

    /// The selected row of the folder, whether or not a search is showing.
    fn folder_entry(&self) -> Option<&Entry> {
        self.selected.map(|ix| &self.entries[self.visible[ix]])
    }

    /// The selected row of whatever the list is showing.
    fn selected_entry(&self) -> Option<&Entry> {
        match &self.search {
            Some(search) => search.selected.map(|ix| &search.hits[ix].entry),
            None => self.folder_entry(),
        }
    }

    fn row_count(&self) -> usize {
        match &self.search {
            Some(search) => search.hits.len(),
            None => self.visible.len(),
        }
    }

    fn selected_row(&self) -> Option<usize> {
        match &self.search {
            Some(search) => search.selected,
            None => self.selected,
        }
    }

    fn select(&mut self, ix: usize, cx: &mut Context<Self>) {
        let count = self.row_count();
        if count == 0 {
            return;
        }
        let ix = ix.min(count - 1);
        match &mut self.search {
            Some(search) => {
                search.selected = Some(ix);
                search.moved = true;
            }
            None => self.selected = Some(ix),
        }
        self.scroll.scroll_to_item(ix, ScrollStrategy::Nearest);
        cx.notify();
    }

    fn step(&mut self, delta: isize, cx: &mut Context<Self>) {
        let current = self.selected_row().unwrap_or(0) as isize;
        let last = self.row_count().saturating_sub(1) as isize;
        self.select((current + delta).clamp(0, last) as usize, cx);
    }

    fn open_selected(&mut self, cx: &mut Context<Self>) {
        let Some(entry) = self.selected_entry().cloned() else { return };
        if entry.is_dir() {
            self.navigate(entry.path, cx);
        } else if let Err(error) = launch::open(&entry.path) {
            self.status = Some(format!("Couldn't open {}: {error}", entry.name).into());
            cx.notify();
        }
    }

    /// Opens the selected folder in a new tab; a file has nowhere else to open, so it opens as
    /// usual.
    fn open_selected_in_new_tab(&mut self, cx: &mut Context<Self>) {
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
        self.leave();
        if parent != self.dir {
            self.back.push(std::mem::replace(&mut self.dir, parent.clone()));
            self.forward.clear();
        }
        self.load(parent, Focus::Name(entry.name), cx);
    }

    fn open_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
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
            self.scroll.scroll_to_item(ix, ScrollStrategy::Center);
        }
        cx.notify();
    }

    /// Starts over with what's in the search field: the walk in flight is told to stop, and a
    /// new one starts once typing pauses. Results come in batches while it runs.
    fn run_search(&mut self, cx: &mut Context<Self>) {
        let root = self.dir.clone();
        let options = search::Options { show_hidden: self.show_hidden, ..Default::default() };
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
        search.selected = match kept {
            Some(path) => search.hits.iter().position(|hit| hit.entry.path == path),
            None => Some(0),
        };
        if !search.moved {
            self.scroll.scroll_to_item(0, ScrollStrategy::Top);
        }
        cx.notify();
    }

    fn go_parent(&mut self, cx: &mut Context<Self>) {
        let Some(parent) = self.dir.parent().map(Path::to_path_buf) else { return };
        let child = self.dir.file_name().map(|n| n.to_string_lossy().into_owned());
        self.leave();
        self.back.push(std::mem::replace(&mut self.dir, parent.clone()));
        self.forward.clear();
        self.load(parent, child.map_or(Focus::First, Focus::Name), cx);
    }

    fn go_history(&mut self, backwards: bool, cx: &mut Context<Self>) {
        let target = if backwards { self.back.pop() } else { self.forward.pop() };
        let Some(target) = target else { return };
        self.leave();
        let current = std::mem::replace(&mut self.dir, target.clone());
        if backwards { self.forward.push(current) } else { self.back.push(current) }
        let focus = self.remembered.get(&target).cloned().map_or(Focus::First, Focus::Name);
        self.load(target, focus, cx);
    }

    fn set_sort(&mut self, key: SortKey, cx: &mut Context<Self>) {
        self.sort = if self.sort.key == key {
            Sort { key, descending: !self.sort.descending }
        } else {
            Sort { key, descending: false }
        };
        let focus = self.folder_entry().map_or(Focus::First, |e| Focus::Name(e.name.clone()));
        let mut entries = (*self.entries).clone();
        listing::sort_entries(&mut entries, self.sort);
        self.entries = Arc::new(entries);
        self.refilter(focus);
        cx.notify();
    }

    /// Typing a name jumps to it, as in most file managers; a pause starts a new name.
    fn on_key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        // Keys typed into the search field come through here too, on their way up.
        if self.search.is_some() || !self.focus.is_focused(window) {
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
        if let Some(ix) = self
            .visible
            .iter()
            .position(|&i| self.entries[i].name.to_lowercase().starts_with(prefix.as_str()))
        {
            self.select(ix, cx);
        }
        cx.stop_propagation();
    }

    fn render_rows(&mut self, range: Range<usize>, _: &mut Window, cx: &mut Context<Self>) -> Vec<Stateful<Div>> {
        let theme = cx.global::<Theme>().clone();
        range
            .map(|ix| {
                let (entry, folder) = match &self.search {
                    Some(search) => (&search.hits[ix].entry, Some(search.hits[ix].folder.clone())),
                    None => (&self.entries[self.visible[ix]], None),
                };
                let (glyph, tint) = icons::entry(entry, &theme);
                let selected = self.selected_row() == Some(ix);
                let size = if entry.is_dir() { String::new() } else { fmt::size(entry.size) };
                let modified = entry.modified.map(|t| fmt::modified(t, &self.now)).unwrap_or_default();
                div()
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
                    .when(entry.hidden, |row| row.opacity(0.6))
                    .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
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
                    .child(div().w(px(18.)).flex_shrink_0().text_color(tint).child(glyph))
                    .child(div().flex_1().min_w_0().truncate().child(entry.name.clone()))
                    .when_some(folder, |row, folder| {
                        row.child(div().flex_1().min_w_0().truncate().text_color(theme.muted).child(folder))
                    })
                    .child(div().w(px(84.)).flex_shrink_0().text_right().text_color(theme.muted).child(size))
                    .child(div().w(px(150.)).flex_shrink_0().pl_4().text_color(theme.muted).truncate().child(modified))
            })
            .collect()
    }

    fn render_header(&self, cx: &mut Context<Self>) -> Div {
        let theme = cx.global::<Theme>();
        let column = |id: &'static str, label: &'static str, key: SortKey| {
            let arrow = (self.sort.key == key)
                .then_some(if self.sort.descending { icons::SORT_DOWN } else { icons::SORT_UP });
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
            .child(div().w(px(18.)).flex_shrink_0());
        // Results are in order of how well they match, which a click on a column would undo.
        if self.search.is_some() {
            return row
                .child(div().flex_1().child("Name"))
                .child(div().flex_1().child("Folder"))
                .child(div().w(px(84.)).text_right().child("Size"))
                .child(div().w(px(150.)).pl_4().child("Modified"));
        }
        row.child(div().flex_1().child(column("sort-name", "Name", SortKey::Name)))
            .child(div().w(px(84.)).flex().justify_end().child(column("sort-size", "Size", SortKey::Size)))
            .child(div().w(px(150.)).pl_4().child(column("sort-modified", "Modified", SortKey::Modified)))
    }

    fn render_toolbar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.global::<Theme>().clone();
        let button = |id: &'static str, glyph: &'static str, enabled: bool| {
            div()
                .id(id)
                .size(px(28.))
                .flex()
                .items_center()
                .justify_center()
                .rounded(theme.small_radius())
                .text_color(if enabled { theme.fg } else { theme.muted.opacity(0.5) })
                .when(enabled, |b| b.cursor_pointer().hover(|s| s.bg(theme.hover)))
                .child(glyph)
        };
        let mut crumbs = Vec::new();
        for (i, (label, path)) in breadcrumbs(&self.dir).into_iter().enumerate() {
            let last = path == self.dir;
            if i > 0 {
                crumbs.push(div().text_color(theme.muted).child(icons::CHEVRON).into_any_element());
            }
            crumbs.push(
                div()
                    .id(("crumb", i))
                    .px_1p5()
                    .py_0p5()
                    .rounded(theme.small_radius())
                    .cursor_pointer()
                    .when(last, |c| c.text_color(theme.fg).font_weight(gpui::FontWeight::SEMIBOLD))
                    .when(!last, |c| c.text_color(theme.muted))
                    .hover(|s| s.bg(theme.hover))
                    .on_click(cx.listener(move |this, _, _, cx| this.navigate(path.clone(), cx)))
                    .child(label)
                    .into_any_element(),
            );
        }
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
            .child(
                button("up", icons::UP, self.dir.parent().is_some())
                    .on_click(cx.listener(|this, _, _, cx| this.go_parent(cx))),
            )
            .child(div().ml_2().flex().items_center().gap_0p5().overflow_hidden().children(crumbs))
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

    fn render_status(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.global::<Theme>();
        let left = match &self.search {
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
        let right = self.status.clone().unwrap_or_else(|| {
            self.selected_entry()
                .map(|e| match &self.search {
                    Some(_) => e.path.strip_prefix(&self.dir).unwrap_or(&e.path).display().to_string(),
                    None if e.is_dir() => e.name.clone(),
                    None => format!("{}  ·  {}", e.name, fmt::size(e.size)),
                })
                .unwrap_or_default()
                .into()
        });
        div()
            .h(px(28.))
            .px_3()
            .flex()
            .items_center()
            .justify_between()
            .gap_4()
            .flex_shrink_0()
            .text_size(px(12.))
            .text_color(theme.muted)
            .child(div().flex_shrink_0().child(left))
            .child(div().min_w_0().truncate().child(right))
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
            self.focus.focus(window, cx);
        }
        let placeholder = |text: String, color| {
            div().flex_1().flex().items_center().justify_center().text_color(color).child(text).into_any_element()
        };
        let body = if let Some(search) = &self.search {
            if search.hits.is_empty() {
                let typed = !search.input.read(cx).text().trim().is_empty();
                let place = breadcrumbs(&self.dir).pop().map_or_else(String::new, |(label, _)| label);
                let text = match (typed, search.running) {
                    (false, _) => format!("Type to find files in {place} and the folders inside it"),
                    (true, true) => "Searching…".to_string(),
                    (true, false) => "Nothing matches".to_string(),
                };
                placeholder(text, theme.muted)
            } else {
                uniform_list(
                    "results",
                    search.hits.len(),
                    cx.processor(|this, range: Range<usize>, window, cx| this.render_rows(range, window, cx)),
                )
                .track_scroll(&self.scroll)
                .flex_1()
                .px_1()
                .pb_1()
                .into_any_element()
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
            uniform_list(
                "entries",
                self.visible.len(),
                cx.processor(|this, range: Range<usize>, window, cx| this.render_rows(range, window, cx)),
            )
                .track_scroll(&self.scroll)
                .flex_1()
                .px_1()
                .pb_1()
                .into_any_element()
        };

        div()
            .key_context("Browser")
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::on_key_down))
            .on_action(cx.listener(|this, _: &SelectNext, _, cx| this.step(1, cx)))
            .on_action(cx.listener(|this, _: &SelectPrev, _, cx| this.step(-1, cx)))
            .on_action(cx.listener(|this, _: &PageDown, _, cx| this.step(PAGE as isize, cx)))
            .on_action(cx.listener(|this, _: &PageUp, _, cx| this.step(-(PAGE as isize), cx)))
            .on_action(cx.listener(|this, _: &SelectFirst, _, cx| this.select(0, cx)))
            .on_action(cx.listener(|this, _: &SelectLast, _, cx| this.select(usize::MAX, cx)))
            .on_action(cx.listener(|this, _: &Open, _, cx| this.open_selected(cx)))
            .on_action(cx.listener(|this, _: &OpenInNewTab, _, cx| this.open_selected_in_new_tab(cx)))
            .on_action(cx.listener(|this, _: &GoParent, _, cx| this.go_parent(cx)))
            .on_action(cx.listener(|this, _: &GoBack, _, cx| this.go_history(true, cx)))
            .on_action(cx.listener(|this, _: &GoForward, _, cx| this.go_history(false, cx)))
            .on_action(cx.listener(|this, _: &GoHome, _, cx| this.navigate(places::home(), cx)))
            .on_action(cx.listener(|this, _: &Reload, _, cx| this.reload(cx)))
            .on_action(cx.listener(|this, _: &ToggleHidden, _, cx| {
                this.show_hidden = !this.show_hidden;
                let focus = this.folder_entry().map_or(Focus::First, |e| Focus::Name(e.name.clone()));
                this.refilter(focus);
                this.run_search(cx);
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &Find, window, cx| this.open_search(window, cx)))
            .on_action(cx.listener(|this, _: &CloseSearch, _, cx| this.close_search(cx)))
            .on_action(cx.listener(|this, _: &Reveal, _, cx| this.reveal_selected(cx)))
            .size_full()
            .flex()
            .flex_col()
            .child(self.render_toolbar(cx))
            .when_some(self.search.as_ref(), |this, search| this.child(self.render_search_bar(search, window, cx)))
            .child(self.render_header(cx))
            .child(body)
            .child(self.render_status(cx))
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

fn describe_io_error(error: &std::io::Error) -> String {
    match error.kind() {
        std::io::ErrorKind::PermissionDenied => "You don't have permission to open this folder".into(),
        std::io::ErrorKind::NotFound => "This folder no longer exists".into(),
        _ => error.to_string(),
    }
}
