//! The List view: a larger icon, the name with the kind of file under it, and the columns.

use super::*;

/// Sizes by zoom, from the smallest icons to the largest.
pub(super) const LIST_ICON: [f32; 3] = [24., 32., 44.];

impl Browser {
    /// The List view: the table's columns, with larger icons and the kind of file under the name.
    pub(super) fn render_list_rows(
        &mut self,
        range: Range<usize>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<Stateful<Div>> {
        let theme = cx.global::<Theme>().clone();
        let saved = layout::saved(cx);
        let zoom = saved.zoom as usize;
        range
            .map(|ix| {
                let entry = &self.entries[self.visible[ix]];
                let selected = self.is_selected(ix);
                let git = self.git_state(&entry.name);
                let ignored = git == Some(FileState::Ignored);
                // Under the name, what kind of file it is, unless a column already says so.
                let about = (!saved.columns.shows(Column::Type)).then(|| entry.type_name.clone());
                let cells = self.column_cells(entry, true, &theme, cx);
                let row = div()
                    .id(ix)
                    .w_full()
                    .h(px(LIST_HEIGHT[zoom]))
                    .px_2()
                    .gap_3()
                    .flex()
                    .items_center()
                    .rounded(theme.small_radius())
                    .border_1()
                    .map(|row| self.outline(row, ix, entry, &theme, cx))
                    .when(selected, |row| self.join_selected(row, ix).bg(theme.selection))
                    .when(!selected, |row| row.hover(|row| row.bg(theme.hover)))
                    .when(entry.hidden || ignored, |row| row.opacity(0.6));
                let name = self.rename_field(entry, &theme).unwrap_or_else(|| {
                    // Only the name itself drags the file: the space after it draws a box.
                    div()
                        .flex()
                        .child(self.drag_handle(
                            div().id(("drag-name", ix)).min_w_0().truncate().child(entry.name.clone()),
                            ix,
                            entry,
                            &theme,
                        ))
                        .into_any_element()
                });
                let icon = div().id(("drag-icon", ix)).flex_shrink_0().child(self.render_icon(
                    entry,
                    LIST_ICON[zoom],
                    Size::Normal,
                    saved.thumbnails,
                    &theme,
                    cx,
                ));
                Self::item_events(row, ix, cx)
                    .child(self.drag_handle(icon, ix, entry, &theme))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(NAME_MIN))
                            .flex()
                            .flex_col()
                            .child(name)
                            .children(about.map(|about| {
                                div().text_size(px(12.)).text_color(theme.muted).truncate().child(about)
                            })),
                    )
                    .when_some(git.filter(|s| *s != FileState::Ignored), |row, state| {
                        row.child(git_letter(state, &theme))
                    })
                    .children(cells)
            })
            .collect()
    }
}
