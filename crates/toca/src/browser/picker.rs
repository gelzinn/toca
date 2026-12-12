//! The folder view inside the file chooser: it lists only what can be picked, and opening a
//! file picks it rather than launching it. Nothing in the chooser trashes or moves files.

use super::{menus::MenuBuilder, *};

/// What the chooser lets through.
pub struct Picking {
    /// Only folders are listed: the dialog picks one.
    pub folders: bool,
    /// Several can be picked, with Ctrl, Shift and Ctrl+A.
    pub multiple: bool,
    /// The program's filters, and which one is in effect.
    pub filters: Vec<FileFilter>,
    pub filter: Option<usize>,
    /// The options the program adds, as they're set.
    pub choices: Vec<Choice>,
}

impl Browser {
    pub fn set_picking(&mut self, picking: Picking, cx: &mut Context<Self>) {
        self.picking = Some(picking);
        self.refilter_keeping(cx);
    }

    pub fn pick_filter(&self) -> Option<usize> {
        self.picking.as_ref().and_then(|p| p.filter)
    }

    pub fn choices(&self) -> &[Choice] {
        self.picking.as_ref().map_or(&[], |p| &p.choices)
    }

    /// A click on a checkbox the program added.
    pub fn toggle_choice(&mut self, ix: usize, cx: &mut Context<Self>) {
        if let Some(choice) = self.picking.as_mut().and_then(|p| p.choices.get_mut(ix)) {
            choice.toggle();
            cx.notify();
        }
    }

    /// The values of a list the program added, to pick one.
    pub fn open_choice_menu(
        &mut self,
        ix: usize,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(choice) = self.choices().get(ix) else { return };
        let mut menu = MenuBuilder::default();
        for (id, label) in &choice.options {
            let id = id.clone();
            menu.check(label.clone(), *id == choice.selected, None, move |this, _, cx| {
                if let Some(choice) = this.picking.as_mut().and_then(|p| p.choices.get_mut(ix)) {
                    choice.selected = id.clone();
                }
                cx.notify();
            });
        }
        self.show_menu(menu, position, Anchor::BottomLeft, window, cx);
    }

    /// The entry selected, for the chooser around the view.
    pub fn selected(&self) -> Option<&Entry> {
        self.selected_entry()
    }

    /// What's picked, when several are: empty while the selected row alone is the selection.
    pub fn chosen(&self) -> &[PathBuf] {
        &self.chosen
    }

    pub(super) fn picks_many(&self) -> bool {
        self.picking.as_ref().is_some_and(|picking| picking.multiple)
    }

    /// Whether the dialog can pick `entry`: a folder when it picks folders, a file otherwise.
    fn choosable(&self, entry: &Entry) -> bool {
        self.picking.as_ref().is_some_and(|picking| entry.is_dir() == picking.folders) && self.pickable(entry)
    }

    /// Ctrl and a click: row `ix` joins what's picked, or leaves it. The first one keeps the file
    /// selected before it among those picked; a dialog that picks folders starts on the first
    /// row by itself, which nobody chose.
    pub(super) fn toggle_chosen(&mut self, ix: usize, cx: &mut Context<Self>) {
        let Some(path) = self.row_entry(ix).filter(|e| self.choosable(e)).map(|e| e.path.clone()) else { return };
        let folders = self.picking.as_ref().is_some_and(|picking| picking.folders);
        if self.chosen.is_empty()
            && !folders
            && let Some(before) = self.selected_entry().filter(|e| self.choosable(e)).map(|e| e.path.clone())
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
        self.place_cursor(ix, cx);
    }

    /// Shift and a click, or an arrow: what's picked is every row from the last one clicked to
    /// row `ix`.
    pub(super) fn choose_range(&mut self, ix: usize, cx: &mut Context<Self>) {
        let ix = ix.min(self.row_count().saturating_sub(1));
        let from = self.anchor.as_ref().and_then(|anchor| self.row_of(anchor)).or(self.selected_row()).unwrap_or(ix);
        let rows = from.min(ix)..=from.max(ix);
        self.chosen =
            rows.filter_map(|row| self.row_entry(row)).filter(|e| self.choosable(e)).map(|e| e.path.clone()).collect();
        self.place_cursor(ix, cx);
    }

    /// Shift and an arrow: the range grows or shrinks by a row, or a tile's row in the grid.
    pub(super) fn extend(&mut self, delta: isize, cx: &mut Context<Self>) {
        if !self.picks_many() {
            return self.step(delta, cx);
        }
        let last = self.row_count().saturating_sub(1) as isize;
        let next = self.selected_row().map_or(0, |row| row as isize + delta);
        self.choose_range(next.clamp(0, last) as usize, cx);
    }

    /// Ctrl+A: everything listed that the dialog can pick.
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

    fn row_of(&self, path: &Path) -> Option<usize> {
        match self.results() {
            Some(search) => search.hits.iter().position(|hit| hit.entry.path == path),
            None => self.visible.iter().position(|&i| self.entries[i].path == path),
        }
    }

    /// The folder a dialog that picks folders picks: a folder found by a search, while it's
    /// selected among the results, or else the one open.
    pub fn picked_folder(&self) -> PathBuf {
        match (self.results(), self.selected_entry()) {
            (Some(_), Some(found)) if found.is_dir() => found.path.clone(),
            _ => self.dir.clone(),
        }
    }

    /// The folder a save called `name` goes in: that of the file a search found, when it's the
    /// one selected under that name, to write over it where it is; or else the one open.
    pub fn save_folder(&self, name: &str) -> PathBuf {
        match (self.results(), self.selected_entry()) {
            (Some(_), Some(found)) if !found.is_dir() && found.name == name => {
                found.path.parent().map_or_else(|| self.dir.clone(), Path::to_path_buf)
            }
            _ => self.dir.clone(),
        }
    }

    /// Whether `entry` is listed: folders always are, since the way to a file runs through
    /// them, and files when the dialog picks files that the filter admits.
    /// A note in the status bar, from the chooser around the view.
    pub fn say(&mut self, text: &'static str, cx: &mut Context<Self>) {
        self.flash(text, cx);
    }

    pub(super) fn pickable(&self, entry: &Entry) -> bool {
        let Some(picking) = &self.picking else { return true };
        if entry.is_dir() {
            return true;
        }
        !picking.folders
            && picking
                .filter
                .and_then(|f| picking.filters.get(f))
                .is_none_or(|f| f.admits(&entry.name, &self.mimes.mime))
    }

    /// What the chooser narrows the list to, for the status bar.
    pub(super) fn pick_narrowing(&self) -> Option<String> {
        let picking = self.picking.as_ref()?;
        if picking.folders {
            return Some("Folders".into());
        }
        let filter = picking.filter.and_then(|f| picking.filters.get(f))?;
        let everything = filter.mimes.is_empty() && filter.globs.iter().all(|g| g == "*");
        (!everything).then(|| filter.label.clone())
    }

    /// Refuses, while picking, the changes a file manager makes and a chooser doesn't.
    pub(super) fn may_change_files(&mut self, cx: &mut Context<Self>) -> bool {
        if self.picking.is_some() {
            self.flash("Files can't be moved or deleted from a file chooser", cx);
            return false;
        }
        true
    }

    pub fn open_pick_filter_menu(&mut self, position: Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(picking) = &self.picking else { return };
        let mut menu = MenuBuilder::default();
        for (ix, filter) in picking.filters.iter().enumerate() {
            menu.check(filter.label.clone(), picking.filter == Some(ix), None, move |this, _, cx| {
                if let Some(picking) = &mut this.picking {
                    picking.filter = Some(ix);
                }
                this.refilter_keeping(cx);
            });
        }
        self.show_menu(menu, position, Anchor::BottomRight, window, cx);
    }

    fn refilter_keeping(&mut self, cx: &mut Context<Self>) {
        let focus = self.folder_entry().map_or(Focus::First, |e| Focus::Name(e.name.clone()));
        self.refilter(focus);
        // A search under way finds again, through the filter now in effect.
        if self.search.is_some() {
            self.run_search(cx);
        }
        cx.notify();
    }
}
