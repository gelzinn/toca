//! What's on screen and what's selected: the filtered rows, moving between them, opening them, and typing a name to jump to it.

use super::*;

pub(super) const TYPEAHEAD_RESET: Duration = Duration::from_millis(900);

impl Browser {
    pub(super) fn refilter(&mut self, focus: Focus) {
        let filter = self.filter;
        self.visible = (0..self.entries.len())
            .filter(|&i| {
                let entry = &self.entries[i];
                (self.show_hidden || !entry.hidden)
                    && (filter == Filter::All || filter.admits(entry.is_dir(), self.mimes.mime.for_name(&entry.name)))
                    && self.pickable(entry)
            })
            .collect();
        // What was picked stays picked while it's still listed. A search shows other rows, and
        // keeps its own.
        if !self.chosen.is_empty() && self.results().is_none() {
            let listed: HashSet<&Path> = self.visible.iter().map(|&i| self.entries[i].path.as_path()).collect();
            self.chosen.retain(|path| listed.contains(path.as_path()));
        }
        let named = |name: &String| self.visible.iter().position(|&i| &self.entries[i].name == name);
        let found = match &focus {
            Focus::Name(name) => named(name),
            Focus::Keep { name, index } => named(name).or(Some(*index)),
            Focus::First => None,
        };
        let last = self.visible.len().checked_sub(1);
        self.selected = last.map(|last| found.unwrap_or(0).min(last));
        // A row selected by name was chosen, as the file just pasted or the folder come back
        // from: Ctrl and a click add to it. The first row, selected on arrival, wasn't.
        match (&focus, found) {
            (Focus::Name(_), Some(ix)) => self.anchor = Some(self.entries[self.visible[ix]].path.clone()),
            (Focus::First, _) => self.anchor = None,
            _ => {}
        }
        // The list is showing search results, which a reload of the folder doesn't move. A
        // re-read of the same folder only scrolls if the selection went out of sight.
        if let Some(ix) = self.selected
            && self.results().is_none()
        {
            let strategy =
                if matches!(focus, Focus::Keep { .. }) { ScrollStrategy::Nearest } else { ScrollStrategy::Center };
            self.scroll.scroll_to_item(ix / self.columns.max(1), strategy);
        }
    }

    /// The selected row of the folder, whether or not a search is showing.
    pub(super) fn folder_entry(&self) -> Option<&Entry> {
        self.selected.map(|ix| &self.entries[self.visible[ix]])
    }

    /// The selected row of whatever the list is showing. The Computer view lists drives, not
    /// entries, so there is none there, rather than the hidden folder's.
    pub(super) fn selected_entry(&self) -> Option<&Entry> {
        match (&self.computer, self.results()) {
            (Some(_), _) => None,
            (None, Some(search)) => search.selected.map(|ix| &search.hits[ix].entry),
            (None, None) => self.folder_entry(),
        }
    }

    pub(super) fn row_count(&self) -> usize {
        match (&self.computer, self.results()) {
            (Some(computer), _) => computer.drives.len(),
            (None, Some(search)) => search.hits.len(),
            (None, None) => self.visible.len(),
        }
    }

    pub(super) fn selected_row(&self) -> Option<usize> {
        match (&self.computer, self.results()) {
            (Some(computer), _) => computer.selected,
            (None, Some(search)) => search.selected,
            (None, None) => self.selected,
        }
    }

    pub(super) fn selected_drive(&self) -> Option<&Drive> {
        let computer = self.computer.as_ref()?;
        computer.selected.and_then(|ix| computer.drives.get(ix))
    }

    /// The entry on row `ix` of whatever the list is showing.
    pub(super) fn row_entry(&self, ix: usize) -> Option<&Entry> {
        match (&self.computer, self.results()) {
            (Some(_), _) => None,
            (None, Some(search)) => search.hits.get(ix).map(|hit| &hit.entry),
            (None, None) => self.visible.get(ix).map(|&i| &self.entries[i]),
        }
    }

    /// Whether row `ix` shows as selected: among those picked with Ctrl or Shift, or else the
    /// selected row.
    pub(super) fn is_selected(&self, ix: usize) -> bool {
        if self.chosen.is_empty() {
            return self.selected_row() == Some(ix);
        }
        self.row_entry(ix).is_some_and(|entry| self.chosen.contains(&entry.path))
    }

    /// Selects row `ix` alone.
    pub(super) fn select(&mut self, ix: usize, cx: &mut Context<Self>) {
        self.chosen.clear();
        self.place_cursor(ix, cx);
        self.anchor = self.selected_entry().map(|entry| entry.path.clone());
    }

    /// Moves the selected row to `ix`, leaving what's picked as it is, and scrolls to it.
    pub(super) fn place_cursor(&mut self, ix: usize, cx: &mut Context<Self>) {
        let count = self.row_count();
        if count == 0 {
            return;
        }
        let ix = ix.min(count - 1);
        self.put_cursor(ix, cx);
        self.scroll.scroll_to_item(ix / self.columns.max(1), ScrollStrategy::Nearest);
    }

    /// Moves the selected row to `ix` where the list is.
    pub(super) fn put_cursor(&mut self, ix: usize, cx: &mut Context<Self>) {
        let count = self.row_count();
        if count == 0 {
            return;
        }
        let ix = ix.min(count - 1);
        match (&mut self.computer, self.search.as_mut().filter(|search| search.queried)) {
            (Some(computer), _) => computer.selected = Some(ix),
            (None, Some(search)) => {
                search.selected = Some(ix);
                search.moved = true;
            }
            (None, None) => self.selected = Some(ix),
        }
        if self.picking.is_some()
            && let Some(entry) = self.selected_entry().filter(|e| !e.is_dir())
        {
            cx.emit(BrowserEvent::Selected(entry.path.clone()));
        }
        cx.notify();
    }

    /// A click on the empty space around the entries lets go of the selection.
    pub(super) fn deselect(&mut self, cx: &mut Context<Self>) {
        self.chosen.clear();
        match (&mut self.computer, self.search.as_mut().filter(|search| search.queried)) {
            (Some(computer), _) => computer.selected = None,
            (None, Some(search)) => {
                search.selected = None;
                search.moved = true;
            }
            (None, None) => self.selected = None,
        }
        cx.notify();
    }

    /// Whether several rows can be selected at once: always in the file manager, and in a
    /// chooser when the program asked for several. The drives are one at a time.
    pub(super) fn picks_many(&self) -> bool {
        self.computer.is_none() && self.picking.as_ref().is_none_or(|picking| picking.multiple)
    }

    /// Whether `entry` can join a selection of several: anything in the file manager, and in a
    /// chooser what it picks, a folder when it picks folders and a file otherwise.
    pub(super) fn choosable(&self, entry: &Entry) -> bool {
        match &self.picking {
            None => true,
            Some(picking) => entry.is_dir() == picking.folders && self.pickable(entry),
        }
    }

    /// Ctrl and a click: row `ix` joins the selection, or leaves it. A row selected before,
    /// by a click or the keys, stays selected with it; the first row, selected when the folder
    /// opened, doesn't. Letting go of the last one leaves nothing selected.
    pub(super) fn toggle_chosen(&mut self, ix: usize, cx: &mut Context<Self>) {
        let Some(path) = self.row_entry(ix).filter(|e| self.choosable(e)).map(|e| e.path.clone()) else { return };
        if self.chosen.is_empty()
            && let Some(before) = self
                .selected_entry()
                .filter(|e| self.choosable(e) && self.anchor.as_ref() == Some(&e.path))
                .map(|e| e.path.clone())
        {
            self.chosen.push(before);
        }
        match self.chosen.iter().position(|picked| *picked == path) {
            Some(at) => {
                self.chosen.remove(at);
            }
            None => self.chosen.push(path.clone()),
        }
        self.anchor = Some(path);
        if self.chosen.is_empty() {
            self.deselect(cx);
        } else {
            self.place_cursor(ix, cx);
        }
    }

    /// Shift and a click, or an arrow: the selection is every row from the last one clicked
    /// to row `ix`.
    pub(super) fn choose_range(&mut self, ix: usize, cx: &mut Context<Self>) {
        let ix = ix.min(self.row_count().saturating_sub(1));
        let from = self.anchor.as_ref().and_then(|anchor| self.row_of(anchor)).or(self.selected_row()).unwrap_or(ix);
        // The range starts where the selection did, for the next Shift to grow from.
        if self.anchor.is_none() {
            self.anchor = self.row_entry(from).map(|e| e.path.clone());
        }
        let rows = from.min(ix)..=from.max(ix);
        self.chosen =
            rows.filter_map(|row| self.row_entry(row)).filter(|e| self.choosable(e)).map(|e| e.path.clone()).collect();
        self.place_cursor(ix, cx);
    }

    /// Shift and an arrow: the range grows or shrinks by `delta` rows, or tiles in the grid.
    pub(super) fn extend(&mut self, delta: isize, cx: &mut Context<Self>) {
        if !self.picks_many() {
            return self.step(delta, cx);
        }
        let last = self.row_count().saturating_sub(1) as isize;
        let next = self.selected_row().map_or(0, |row| row as isize + delta);
        self.choose_range(next.clamp(0, last) as usize, cx);
    }

    /// Shift and Home or End: the range runs to the first row or the last.
    pub(super) fn extend_to(&mut self, ix: usize, cx: &mut Context<Self>) {
        if self.picks_many() {
            self.choose_range(ix, cx);
        } else {
            self.select(ix, cx);
        }
    }

    /// Ctrl and an arrow: the cursor moves and the selection stays, for Ctrl+Space to add rows
    /// that aren't next to each other. A row selected by hand stays selected as it's left.
    pub(super) fn move_cursor(&mut self, delta: isize, cx: &mut Context<Self>) {
        if !self.picks_many() {
            return self.step(delta, cx);
        }
        if self.chosen.is_empty()
            && let Some(kept) = self
                .selected_entry()
                .filter(|e| self.choosable(e) && self.anchor.as_ref() == Some(&e.path))
                .map(|e| e.path.clone())
        {
            self.chosen.push(kept);
        }
        let last = self.row_count().saturating_sub(1) as isize;
        let next = self.selected_row().map_or(0, |row| row as isize + delta);
        self.place_cursor(next.clamp(0, last) as usize, cx);
    }

    /// Ctrl+Space: the row under the cursor joins the selection, or leaves it.
    pub(super) fn toggle_cursor(&mut self, cx: &mut Context<Self>) {
        if let Some(row) = self.selected_row()
            && self.picks_many()
        {
            self.toggle_chosen(row, cx);
        }
    }

    /// Ctrl+Shift+I: what isn't selected is, and what is isn't.
    pub(super) fn invert_selection(&mut self, cx: &mut Context<Self>) {
        if !self.picks_many() {
            return;
        }
        let selected: HashSet<PathBuf> = self.selected_paths().into_iter().collect();
        self.chosen = (0..self.row_count())
            .filter_map(|row| self.row_entry(row))
            .filter(|e| self.choosable(e) && !selected.contains(&e.path))
            .map(|e| e.path.clone())
            .collect();
        if self.chosen.is_empty() {
            self.deselect(cx);
        }
        cx.notify();
    }

    /// Whether row `ix` is where the cursor is while several are selected: it's framed, so
    /// Ctrl+Space shows where it acts.
    pub(super) fn is_cursor(&self, ix: usize) -> bool {
        !self.chosen.is_empty() && self.selected_row() == Some(ix)
    }

    /// Ctrl+A: everything listed that can be selected.
    pub(super) fn choose_all(&mut self, cx: &mut Context<Self>) {
        if !self.picks_many() {
            return;
        }
        self.chosen = (0..self.row_count())
            .filter_map(|row| self.row_entry(row))
            .filter(|e| self.choosable(e))
            .map(|e| e.path.clone())
            .collect();
        cx.notify();
    }

    pub(super) fn row_of(&self, path: &Path) -> Option<usize> {
        match self.results() {
            Some(search) => search.hits.iter().position(|hit| hit.entry.path == path),
            None => self.visible.iter().position(|&i| self.entries[i].path == path),
        }
    }

    /// What the keys and the menu act on: the rows picked with Ctrl or Shift, or else the
    /// selected one.
    pub(super) fn selected_paths(&self) -> Vec<PathBuf> {
        if !self.chosen.is_empty() {
            return self.chosen.clone();
        }
        self.selected_entry().map(|e| vec![e.path.clone()]).unwrap_or_default()
    }

    /// With nothing selected, the keys start from the first entry, or the last going back.
    pub(super) fn step(&mut self, delta: isize, cx: &mut Context<Self>) {
        let last = self.row_count().saturating_sub(1) as isize;
        let next = match self.selected_row() {
            Some(current) => current as isize + delta,
            None if delta < 0 => last,
            None => 0,
        };
        self.select(next.clamp(0, last) as usize, cx);
    }

    pub(super) fn open_selected(&mut self, cx: &mut Context<Self>) {
        if self.picking.is_none() && self.chosen.len() > 1 {
            return self.open_chosen(cx);
        }
        if let Some(drive) = self.selected_drive() {
            let mount = drive.mount.clone();
            self.navigate(mount, cx);
            return;
        }
        let Some(entry) = self.selected_entry().cloned() else { return };
        if entry.is_dir() {
            self.navigate(entry.path, cx);
        } else if self.picking.is_some() {
            cx.emit(BrowserEvent::Chosen(entry.path));
        } else if self.extracts_on_open(&entry.path) {
            self.extract(vec![entry.path], cx);
        } else if self.in_cloud {
            // Opened from the account, the program would wait on the service, showing nothing.
            self.fetch_and_open(entry, cx);
        } else if let Err(error) = self.open_file(&entry.path) {
            self.flash(format!("Couldn't open {}: {error}", entry.name), cx);
        }
    }

    /// Opens the file at `path` in the program for the type its name gives, as the list shows it.
    pub(super) fn open_file(&self, path: &Path) -> std::io::Result<()> {
        launch::open_as(path, &self.kinds_of(path))
    }

    /// The type a file's name gives, then the broader ones it's a kind of.
    pub(super) fn kinds_of(&self, path: &Path) -> Vec<String> {
        let name = path.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
        self.mimes.mime.for_name(&name).map(|kind| self.mimes.mime.lineage(kind)).unwrap_or_default()
    }

    /// Several selected open together: each file in its program, and each folder in a tab of
    /// its own behind this one. So many that it's likely a slip open nothing.
    fn open_chosen(&mut self, cx: &mut Context<Self>) {
        const AT_ONCE: usize = 20;
        if self.chosen.len() > AT_ONCE {
            return self.flash(format!("Select {AT_ONCE} or fewer to open them together"), cx);
        }
        // Archives come apart as one job: only one runs at a time.
        let mut archives = Vec::new();
        for path in self.chosen.clone() {
            if path.is_dir() {
                cx.emit(BrowserEvent::OpenInNewTab(path));
            } else if self.extracts_on_open(&path) {
                archives.push(path);
            } else if let Err(error) = self.open_file(&path) {
                let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                self.flash(format!("Couldn't open {name}: {error}"), cx);
            }
        }
        if !archives.is_empty() {
            self.extract(archives, cx);
        }
    }

    /// Opens the selected folder in a new tab; a file has nowhere else to open, so it opens as
    /// usual.
    pub(super) fn open_selected_in_new_tab(&mut self, cx: &mut Context<Self>) {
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
    pub(super) fn reveal_selected(&mut self, cx: &mut Context<Self>) {
        let Some(entry) = self.selected_entry().cloned() else { return };
        let Some(parent) = entry.path.parent().map(Path::to_path_buf) else { return };
        if Location::Folder(parent.clone()) == self.location() {
            self.leave();
            self.load(parent, Focus::Name(entry.name), cx);
        } else {
            self.visit(Location::Folder(parent), Some(Focus::Name(entry.name)), cx);
        }
    }

    /// Typing a name jumps to it, as in most file managers; a pause starts a new name.
    pub(super) fn on_key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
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

    /// Ctrl+H: hidden files are listed or not, in every tab, and next time too.
    pub(super) fn toggle_hidden(&mut self, cx: &mut Context<Self>) {
        layout::change(cx, |saved| saved.hidden = !saved.hidden);
        self.apply_hidden(cx);
    }

    /// Lists hidden files as the saved layout says, changed by this tab or another.
    pub(super) fn apply_hidden(&mut self, cx: &mut Context<Self>) {
        self.show_hidden = layout::saved(cx).hidden;
        let focus = self.folder_entry().map_or(Focus::First, |e| Focus::Name(e.name.clone()));
        self.refilter(focus);
        self.count_folders(cx);
        self.run_search(cx);
        cx.notify();
    }

    /// The keyboard and the search field get back what they had before a menu opened.
    pub(super) fn restore_focus(&self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(prompt) = &self.password {
            return prompt.input.read(cx).focus_handle(cx).focus(window, cx);
        }
        let field = match (&self.renaming, &self.search, &self.location_edit) {
            (Some(renaming), _, _) => &renaming.input,
            (None, Some(search), _) => &search.input,
            (None, None, Some(edit)) => &edit.input,
            (None, None, None) => return self.focus.focus(window, cx),
        };
        field.read(cx).focus_handle(cx).focus(window, cx);
    }
}
