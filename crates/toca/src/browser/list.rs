//! The List view: a larger icon, the name, and a line about the entry.

use super::*;

/// Sizes by zoom, from the smallest icons to the largest.
pub(super) const LIST_ICON: [f32; 3] = [24., 32., 44.];

impl Browser {
    /// The List view: a larger icon, the name, and a line with the size and the date.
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
                let selected = self.selected == Some(ix);
                let git = self.git_state(&entry.name);
                let ignored = git == Some(FileState::Ignored);
                let modified = entry.modified.map(|t| fmt::modified(t, &self.now)).unwrap_or_default();
                let about = match entry.is_dir() {
                    true => match self.folder_size_text(entry, cx) {
                        Some(size) => format!("Folder  ·  {size}  ·  {modified}"),
                        None => format!("Folder  ·  {modified}"),
                    },
                    false => format!("{}  ·  {modified}", fmt::size(entry.size)),
                };
                let row = div()
                    .id(ix)
                    .w_full()
                    .h(px(LIST_HEIGHT[zoom]))
                    .px_2()
                    .gap_3()
                    .flex()
                    .items_center()
                    .rounded(theme.small_radius())
                    .when(selected, |row| row.bg(theme.selection))
                    .when(!selected, |row| row.hover(|row| row.bg(theme.hover)))
                    .when(entry.hidden || ignored, |row| row.opacity(0.6));
                let name = self
                    .rename_field(entry, &theme)
                    .unwrap_or_else(|| div().truncate().child(entry.name.clone()).into_any_element());
                Self::item_events(row, ix, cx)
                    .child(self.render_icon(entry, LIST_ICON[zoom], Size::Normal, saved.thumbnails, &theme, cx))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .child(name)
                            .child(div().text_size(px(12.)).text_color(theme.muted).truncate().child(about)),
                    )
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
            })
            .collect()
    }
}
