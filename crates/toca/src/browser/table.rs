//! The Details view: a row per entry, under columns that sort. The List view shares its columns
//! and their headings.

use super::*;

/// How wide each column beside the name is.
fn column_width(column: Column) -> f32 {
    match column {
        Column::Extension => 84.,
        Column::Type => 110.,
        Column::Size => 84.,
        Column::Modified | Column::Created => 150.,
    }
}

/// The name keeps at least this much of the row however many columns are shown.
pub(super) const NAME_MIN: f32 = 120.;

/// A column's place in a row or the headings: dates and sizes line up on the right, the type
/// reads from the left.
fn column_cell(column: Column) -> Div {
    let cell = div().w(px(column_width(column))).flex_shrink_0().pl_4();
    match column {
        Column::Extension | Column::Type => cell,
        Column::Size | Column::Modified | Column::Created => cell.flex().justify_end(),
    }
}

impl Browser {
    pub(super) fn render_rows(
        &mut self,
        range: Range<usize>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<Stateful<Div>> {
        let theme = cx.global::<Theme>().clone();
        let thumbnails = layout::saved(cx).thumbnails;
        range
            .map(|ix| {
                let (entry, folder) = match self.results() {
                    Some(search) => (&search.hits[ix].entry, Some(search.hits[ix].folder.clone())),
                    None => (&self.entries[self.visible[ix]], None),
                };
                let selected = self.is_selected(ix);
                let git = if folder.is_none() { self.git_state(&entry.name) } else { None };
                let ignored = git == Some(FileState::Ignored);
                let cells = self.column_cells(entry, folder.is_none(), &theme, cx);
                let row = div()
                    .id(ix)
                    .w_full()
                    .h(px(ROW_HEIGHT))
                    .px_2()
                    .gap_2()
                    .flex()
                    .items_center()
                    .rounded(theme.small_radius())
                    .border_1()
                    .map(|row| self.outline(row, ix, entry, &theme, cx))
                    .when(selected, |row| self.join_selected(row, ix).bg(theme.selection))
                    .when(!selected, |row| row.hover(|row| row.bg(theme.hover)))
                    .when(entry.hidden || ignored, |row| row.opacity(0.6));
                let icon = div().id(("drag-icon", ix)).flex_shrink_0().child(self.render_icon(
                    entry,
                    20.,
                    Size::Normal,
                    thumbnails,
                    &theme,
                    cx,
                ));
                Self::item_events(row, ix, cx)
                    .child(self.drag_handle(icon, ix, entry, &theme))
                    .child(match self.rename_field(entry, &theme) {
                        Some(field) => div().flex_1().min_w(px(NAME_MIN)).child(field),
                        // Only the name itself drags the file: the space after it draws a box.
                        None => div().flex_1().min_w(px(NAME_MIN)).flex().child(self.drag_handle(
                            div().id(("drag-name", ix)).min_w_0().truncate().child(entry.name.clone()),
                            ix,
                            entry,
                            &theme,
                        )),
                    })
                    .when_some(git.filter(|s| *s != FileState::Ignored), |row, state| {
                        row.child(git_letter(state, &theme))
                    })
                    .when_some(folder, |row, folder| {
                        row.child(div().flex_1().min_w_0().truncate().text_color(theme.muted).child(folder))
                    })
                    .children(cells)
            })
            .collect()
    }

    /// The cells of the columns picked, for a row of the table or the List view. A folder found
    /// by a search isn't counted, so its size is left blank.
    pub(super) fn column_cells(&self, entry: &Entry, listed: bool, theme: &Theme, cx: &App) -> Vec<Div> {
        let date = |time: Option<SystemTime>| time.map(|t| fmt::modified(t, &self.now)).unwrap_or_default();
        layout::saved(cx)
            .columns
            .shown()
            .map(|column| {
                let text = match column {
                    Column::Extension => entry.extension().unwrap_or_default(),
                    Column::Type => entry.category.to_string(),
                    Column::Size if !entry.is_dir() => fmt::size(entry.size),
                    Column::Size if listed => self.folder_size_text(entry, cx).unwrap_or_default(),
                    Column::Size => String::new(),
                    Column::Modified => date(entry.modified),
                    Column::Created => date(entry.created),
                };
                column_cell(column).text_color(theme.muted).child(div().truncate().child(text))
            })
            .collect()
    }

    /// The headings over the table or the List view, lined up with the rows' icon and cells:
    /// a click on one orders the list by it, and again the other way.
    pub(super) fn render_header(&self, icon_side: f32, cx: &mut Context<Self>) -> Div {
        let saved = layout::saved(cx);
        let sort = saved.sort;
        let theme = cx.global::<Theme>();
        // Results are in order of how well they match, which a click on a heading would undo.
        let results = self.results().is_some();
        let heading = |id: &'static str, label: &'static str, key: SortKey| {
            let arrow = (sort.key == key && !results).then_some(if sort.descending {
                icons::SORT_DOWN
            } else {
                icons::SORT_UP
            });
            div()
                .id(id)
                .flex()
                .gap_1()
                .when(!results, |heading| {
                    heading
                        .cursor_pointer()
                        .hover(|s| s.text_color(theme.fg))
                        .on_click(cx.listener(move |this, _, _, cx| this.set_sort(key, cx)))
                })
                .child(label)
                .children(arrow)
        };
        let gap = if self.view(cx) == View::List { px(12.) } else { px(8.) };
        div()
            .h(px(26.))
            .mx_1()
            .px_2()
            .flex_shrink_0()
            .gap(gap)
            .flex()
            .items_center()
            .text_color(theme.muted)
            .text_size(px(12.))
            .child(div().w(icon_column(icon_side, theme)).flex_shrink_0())
            .child(div().flex_1().min_w(px(NAME_MIN)).child(heading("sort-name", "Name", SortKey::Name)))
            .when(results, |row| row.child(div().flex_1().min_w_0().child("Folder")))
            .children(saved.columns.shown().map(|column| {
                let id = match column {
                    Column::Extension => "sort-extension",
                    Column::Type => "sort-type",
                    Column::Size => "sort-size",
                    Column::Modified => "sort-modified",
                    Column::Created => "sort-created",
                };
                column_cell(column).child(heading(id, column.label(), column.sort_key()))
            }))
    }
}

/// The letter git gives an entry's state, beside its name.
pub(super) fn git_letter(state: FileState, theme: &Theme) -> Div {
    div()
        .w(px(14.))
        .flex_shrink_0()
        .text_size(px(11.))
        .font_weight(gpui::FontWeight::BOLD)
        .text_color(git_color(state, theme))
        .child(state.letter())
}
