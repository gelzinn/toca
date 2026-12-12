//! Files dragged out of the list by their icon or name, onto the sidebar's Bookmarks. Dragged
//! from anywhere else in the list, the mouse draws a box that selects instead.

use super::*;

/// What a drag from the list carries: the entry it started on, and with it the rest of the
/// selection when the entry is part of it, which is read where it's dropped.
pub struct FileDrag {
    path: PathBuf,
    with_selection: bool,
}

/// What follows the pointer: the entry's name, or how many there are.
pub struct DragChip {
    glyph: &'static str,
    label: SharedString,
}

impl DragChip {
    pub fn new(glyph: &'static str, label: impl Into<SharedString>) -> Self {
        Self { glyph, label: label.into() }
    }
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
        let with_selection = self.chosen.len() > 1 && self.is_selected(ix);
        let (glyph, label): (_, SharedString) = if with_selection {
            (icons::FILE, format!("{} items", self.chosen.len()).into())
        } else {
            (icons::entry(entry, theme).0, entry.name.clone().into())
        };
        let drag = FileDrag { path: entry.path.clone(), with_selection };
        handle.on_drag(drag, move |_, _, _, cx| cx.new(|_| DragChip { glyph, label: label.clone() }))
    }

    /// What `drag`, from this tab's list, carries.
    pub fn dragged(&self, drag: &FileDrag) -> Vec<PathBuf> {
        if drag.with_selection { self.chosen.clone() } else { vec![drag.path.clone()] }
    }
}
