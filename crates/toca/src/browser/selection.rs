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

    /// Whether row `ix` shows as selected: picked, in a chooser that picks several, or else the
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

    /// Moves the selected row to `ix`, leaving what's picked as it is.
    pub(super) fn place_cursor(&mut self, ix: usize, cx: &mut Context<Self>) {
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
        self.scroll.scroll_to_item(ix / self.columns.max(1), ScrollStrategy::Nearest);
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
        } else if let Err(error) = launch::open(&entry.path) {
            self.flash(format!("Couldn't open {}: {error}", entry.name), cx);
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

    pub(super) fn toggle_hidden(&mut self, cx: &mut Context<Self>) {
        self.show_hidden = !self.show_hidden;
        let focus = self.folder_entry().map_or(Focus::First, |e| Focus::Name(e.name.clone()));
        self.refilter(focus);
        self.count_folders(cx);
        self.run_search(cx);
        cx.notify();
    }

    /// The keyboard and the search field get back what they had before a menu opened.
    pub(super) fn restore_focus(&self, window: &mut Window, cx: &mut Context<Self>) {
        let field = match (&self.renaming, &self.search, &self.location_edit) {
            (Some(renaming), _, _) => &renaming.input,
            (None, Some(search), _) => &search.input,
            (None, None, Some(edit)) => &edit.input,
            (None, None, None) => return self.focus.focus(window, cx),
        };
        field.read(cx).focus_handle(cx).focus(window, cx);
    }
}
