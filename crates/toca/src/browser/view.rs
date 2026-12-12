//! How the list shows the folder: the view, the icon size, the order and the filter.

use super::*;

pub(super) const ROW_HEIGHT: f32 = 28.;
pub(super) const PAGE: usize = 15;
/// Sizes by zoom, from the smallest icons to the largest.
pub(super) const LIST_HEIGHT: [f32; 3] = [36., 46., 58.];
pub(super) const GRID_ICON: [f32; 3] = [48., 72., 112.];
pub(super) const GRID_TILE: [f32; 3] = [96., 124., 172.];
/// A tile's height beyond its icon: padding, and two lines for the name.
pub(super) const GRID_EXTRA: f32 = 60.;

impl Browser {
    /// A click on a column: by it, or the other way round if it already sorts.
    pub(super) fn set_sort(&mut self, key: SortKey, cx: &mut Context<Self>) {
        self.change_sort(cx, |sort| {
            sort.descending = sort.key == key && !sort.descending;
            sort.key = key;
        });
    }

    /// Changes the window's order, which every tab follows, and puts this tab's list in it.
    pub(super) fn change_sort(&mut self, cx: &mut Context<Self>, change: impl FnOnce(&mut Sort)) {
        layout::change(cx, |saved| change(&mut saved.sort));
        self.resort(cx);
    }

    pub(super) fn resort(&mut self, cx: &mut Context<Self>) {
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

    pub(super) fn set_filter(&mut self, filter: Filter, cx: &mut Context<Self>) {
        self.filter = filter;
        let focus = self.folder_entry().map_or(Focus::First, |e| Focus::Name(e.name.clone()));
        self.refilter(focus);
        self.count_folders(cx);
        cx.notify();
    }

    pub(super) fn set_view(&mut self, view: View, cx: &mut Context<Self>) {
        layout::change(cx, |saved| saved.view = view);
        cx.notify();
    }

    pub(super) fn zoom(&mut self, by: i8, cx: &mut Context<Self>) {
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
    pub(super) fn view(&self, cx: &App) -> View {
        if self.results().is_some() { View::Details } else { layout::saved(cx).view }
    }

    pub(super) fn item_height(&self, cx: &App) -> f32 {
        let zoom = layout::saved(cx).zoom as usize;
        match self.view(cx) {
            View::Details => ROW_HEIGHT,
            View::List => LIST_HEIGHT[zoom],
            View::Grid => GRID_ICON[zoom] + GRID_EXTRA + 4.,
        }
    }

    /// About a page of the list's height, in entries: rows, or rows of tiles.
    pub(super) fn page(&self, cx: &App) -> isize {
        let rows = ((PAGE as f32 * ROW_HEIGHT) / self.item_height(cx)).floor().max(1.) as usize;
        (rows * self.columns.max(1)) as isize
    }

    pub(super) fn toggle_preview(&mut self, cx: &mut Context<Self>) {
        layout::toggle_preview(cx);
        cx.notify();
    }
}
