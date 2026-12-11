//! One folder view: the list, the keyboard on it, and the history behind it.

use std::{
    collections::HashMap,
    ops::Range,
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant},
};

use futures::StreamExt;
use gpui::{
    App, ClickEvent, Context, Div, EventEmitter, FocusHandle, Focusable, KeyDownEvent, MouseButton,
    ScrollStrategy, SharedString, Stateful, Task, UniformListScrollHandle, Window, actions, div,
    prelude::*, px, uniform_list,
};
use jiff::Zoned;
use notify::{EventKind, RecursiveMode, Watcher};
use toca_core::{
    fmt, launch,
    listing::{self, Entry, Sort, SortKey},
    places,
};

use crate::{icons, theme::Theme};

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
    ]
);

const ROW_HEIGHT: f32 = 28.;
const PAGE: usize = 15;
const TYPEAHEAD_RESET: Duration = Duration::from_millis(900);
/// A build or a copy can touch a folder hundreds of times a second; one reload per burst is
/// enough.
const WATCH_DEBOUNCE: Duration = Duration::from_millis(150);

/// What a folder view asks of the window around it.
pub enum BrowserEvent {
    OpenInNewTab(PathBuf),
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
    _load: Option<Task<()>>,
    _watch: Option<(notify::RecommendedWatcher, Task<()>)>,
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
        if let Some(entry) = self.selected_entry() {
            self.remembered.insert(self.dir.clone(), entry.name.clone());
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
        let changed_dir = dir != self.dir || self._watch.is_none();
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
        if changed_dir {
            self.watch(cx);
        }
        cx.notify();
    }

    /// Re-reads the folder keeping the selected row, for changes made outside toca.
    fn reload(&mut self, cx: &mut Context<Self>) {
        let focus = self.selected_entry().map_or(Focus::First, |e| Focus::Name(e.name.clone()));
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
        if watcher.watch(&self.dir, RecursiveMode::NonRecursive).is_err() {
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
        self._watch = Some((watcher, task));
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
        if let Some(ix) = self.selected {
            self.scroll.scroll_to_item(ix, ScrollStrategy::Center);
        }
    }

    fn selected_entry(&self) -> Option<&Entry> {
        self.selected.map(|ix| &self.entries[self.visible[ix]])
    }

    fn select(&mut self, ix: usize, cx: &mut Context<Self>) {
        if self.visible.is_empty() {
            return;
        }
        let ix = ix.min(self.visible.len() - 1);
        self.selected = Some(ix);
        self.scroll.scroll_to_item(ix, ScrollStrategy::Nearest);
        cx.notify();
    }

    fn step(&mut self, delta: isize, cx: &mut Context<Self>) {
        let current = self.selected.unwrap_or(0) as isize;
        let last = self.visible.len().saturating_sub(1) as isize;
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
        let focus = self.selected_entry().map_or(Focus::First, |e| Focus::Name(e.name.clone()));
        let mut entries = (*self.entries).clone();
        listing::sort_entries(&mut entries, self.sort);
        self.entries = Arc::new(entries);
        self.refilter(focus);
        cx.notify();
    }

    /// Typing a name jumps to it, as in most file managers; a pause starts a new name.
    fn on_key_down(&mut self, event: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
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
                let entry = &self.entries[self.visible[ix]];
                let (glyph, tint) = icons::entry(entry, &theme);
                let selected = self.selected == Some(ix);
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
                        this.focus.focus(window, cx);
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
                    .child(div().w(px(84.)).flex_shrink_0().text_right().text_color(theme.muted).child(size))
                    .child(div().w(px(150.)).flex_shrink_0().pl_4().text_color(theme.muted).truncate().child(modified))
            })
            .collect()
    }

    fn render_header(&self, cx: &mut Context<Self>) -> impl IntoElement {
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
        div()
            .h(px(26.))
            .mx_1()
            .px_2()
            .flex_shrink_0()
            .gap_2()
            .flex()
            .items_center()
            .text_color(theme.muted)
            .text_size(px(12.))
            .child(div().w(px(18.)).flex_shrink_0())
            .child(div().flex_1().child(column("sort-name", "Name", SortKey::Name)))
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

    fn render_status(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.global::<Theme>();
        let hidden = self.entries.len() - self.visible.len();
        let mut left = match self.visible.len() {
            1 => "1 item".to_string(),
            n => format!("{n} items"),
        };
        if hidden > 0 {
            left.push_str(&format!(", {hidden} hidden"));
        }
        let right = self.status.clone().unwrap_or_else(|| {
            self.selected_entry()
                .map(|e| if e.is_dir() { e.name.clone() } else { format!("{}  ·  {}", e.name, fmt::size(e.size)) })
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
            .child(div().flex_shrink_0().child(if self.loading { "Loading…".to_string() } else { left }))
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
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.global::<Theme>().clone();
        let body = if let Some(error) = &self.error {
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
                let focus = this.selected_entry().map_or(Focus::First, |e| Focus::Name(e.name.clone()));
                this.refilter(focus);
                cx.notify();
            }))
            .size_full()
            .flex()
            .flex_col()
            .child(self.render_toolbar(cx))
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
