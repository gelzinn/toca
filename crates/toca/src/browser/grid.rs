//! The Grid view: rows of tiles with large thumbnails.

use super::*;

impl Browser {
    /// The Grid view: rows of tiles, each a large thumbnail or icon with the name under it.
    pub(super) fn render_grid_rows(
        &mut self,
        range: Range<usize>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<Stateful<Div>> {
        let theme = cx.global::<Theme>().clone();
        let saved = layout::saved(cx);
        let zoom = saved.zoom as usize;
        let (icon, columns) = (GRID_ICON[zoom], self.columns.max(1));
        // The tiles share the row's width, so the grid has no ragged gap on the right.
        let measured = self.list_width.get();
        let tile = if measured > 0. { ((measured - 8.) / columns as f32).floor() } else { GRID_TILE[zoom] };
        let size = if icon > 100. { Size::Large } else { Size::Normal };
        range
            .map(|row_ix| {
                let first = row_ix * columns;
                let last = (first + columns).min(self.visible.len());
                let tiles: Vec<_> = (first..last)
                    .map(|ix| {
                        let entry = &self.entries[self.visible[ix]];
                        let selected = self.is_selected(ix);
                        let git = self.git_state(&entry.name);
                        let ignored = git == Some(FileState::Ignored);
                        let item = div()
                            .id(("tile", ix))
                            .relative()
                            .w(px(tile))
                            .h(px(icon + GRID_EXTRA))
                            .flex_shrink_0()
                            .p_2()
                            .gap_1p5()
                            .flex()
                            .flex_col()
                            .items_center()
                            .rounded(theme.radius.max(px(4.)))
                            .border_1()
                            .map(|tile| self.outline(tile, ix, entry, &theme, cx))
                            .when(selected, |tile| tile.bg(theme.selection))
                            .when(!selected, |tile| tile.hover(|tile| tile.bg(theme.hover)))
                            .when(entry.hidden || ignored, |tile| tile.opacity(0.6));
                        let name = self.rename_field(entry, &theme).unwrap_or_else(|| {
                            self.drag_handle(
                                div()
                                    .id(("drag-name", ix))
                                    .w_full()
                                    .text_center()
                                    .text_size(px(12.))
                                    .line_height(px(16.))
                                    .line_clamp(2)
                                    .child(entry.name.clone()),
                                ix,
                                entry,
                                &theme,
                            )
                            .into_any_element()
                        });
                        let picture = div().id(("drag-icon", ix)).flex_shrink_0().child(self.render_icon(
                            entry,
                            icon,
                            size,
                            saved.thumbnails,
                            &theme,
                            cx,
                        ));
                        Self::item_events(item, ix, cx)
                            .child(self.drag_handle(picture, ix, entry, &theme))
                            .child(name)
                            .when_some(git.filter(|s| *s != FileState::Ignored), |tile, state| {
                                tile.child(
                                    div()
                                        .absolute()
                                        .top_1()
                                        .right_2()
                                        .text_size(px(11.))
                                        .font_weight(gpui::FontWeight::BOLD)
                                        .text_color(git_color(state, &theme))
                                        .child(state.letter()),
                                )
                            })
                    })
                    .collect();
                div().id(("grid-row", row_ix)).w_full().h(px(icon + GRID_EXTRA + 4.)).flex().children(tiles)
            })
            .collect()
    }
}
