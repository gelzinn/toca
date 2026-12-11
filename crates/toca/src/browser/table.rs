//! The Details view: a row per entry, under columns that sort.

use super::*;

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

    pub(super) fn render_header(&self, cx: &mut Context<Self>) -> Div {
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
}
