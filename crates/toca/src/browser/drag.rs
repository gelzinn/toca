//! Files dragged out of the list by their icon or name, onto the sidebar's Bookmarks. Dragged
//! from anywhere else in the list, the mouse draws a box that selects instead.

use super::*;

/// What a drag from the list carries: the selection when it started on a selected entry, or
/// the entry alone.
pub struct FileDrag {
    pub paths: Vec<PathBuf>,
}

/// What follows the pointer: the entry's name, or how many there are.
struct DragChip {
    glyph: &'static str,
    label: SharedString,
}

impl Render for DragChip {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.global::<Theme>();
        div()
            .px_2()
            .py_1()
            .flex()
            .items_center()
            .gap_2()
            .bg(theme.surface)
            .border_1()
            .border_color(theme.border)
            .rounded(theme.small_radius())
            .shadow_md()
            .text_size(theme.text_size)
            .text_color(theme.fg)
            .font_family(theme.font.clone())
            .child(div().text_color(theme.accent).child(icons::glyph(self.glyph, theme.text_size, theme)))
            .child(self.label.clone())
    }
}

impl Browser {
    /// Makes `handle`, an entry's icon or name on row `ix`, start a drag of what it stands for.
    pub(super) fn drag_handle(&self, handle: Stateful<Div>, ix: usize, entry: &Entry, theme: &Theme) -> Stateful<Div> {
        let paths = if self.is_selected(ix) && !self.chosen.is_empty() {
            self.selected_paths()
        } else {
            vec![entry.path.clone()]
        };
        let label: SharedString = match paths.as_slice() {
            [_] => entry.name.clone().into(),
            several => format!("{} items", several.len()).into(),
        };
        let glyph = if paths.len() == 1 { icons::entry(entry, theme).0 } else { icons::FILE };
        handle.on_drag(FileDrag { paths }, move |_, _, _, cx| cx.new(|_| DragChip { glyph, label: label.clone() }))
    }
}
