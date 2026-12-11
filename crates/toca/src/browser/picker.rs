//! The folder view inside the file chooser: it lists only what can be picked, and opening a
//! file picks it rather than launching it. Nothing in the chooser trashes or moves files.

use super::{menus::MenuBuilder, *};

/// What the chooser lets through.
pub struct Picking {
    /// Only folders are listed: the dialog picks one.
    pub folders: bool,
    /// The program's filters, and which one is in effect.
    pub filters: Vec<FileFilter>,
    pub filter: Option<usize>,
}

impl Browser {
    pub fn set_picking(&mut self, picking: Picking, cx: &mut Context<Self>) {
        self.picking = Some(picking);
        self.refilter_keeping(cx);
    }

    pub fn pick_filter(&self) -> Option<usize> {
        self.picking.as_ref().and_then(|p| p.filter)
    }

    /// The entry selected, for the chooser around the view.
    pub fn selected(&self) -> Option<&Entry> {
        self.selected_entry()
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
        cx.notify();
    }
}
