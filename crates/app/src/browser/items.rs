//! What every view shares about an entry: the mouse on it, its icon, and the field that renames it.

use super::*;

impl Browser {
    /// What the mouse does to an entry, in every view: a click selects it, with Ctrl adds it to
    /// the selection or takes it out, with Shift selects the rows from the last one clicked; a
    /// double click opens it, the middle button opens a folder in a new tab, and the right one
    /// shows the menu for it, or for all those selected when it's one of them.
    pub(super) fn item_events(item: Stateful<Div>, ix: usize, cx: &mut Context<Self>) -> Stateful<Div> {
        item.on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
            // A box drawn from this entry ends here, or files dragged from it are let go: either
            // way the click isn't one on the entry. One that only trembled is taken by the list
            // when the button's let go.
            if this.drawing_band() || cx.has_active_drag() {
                return;
            }
            // The list around the entry would take the click as one on its empty space.
            cx.stop_propagation();
            this.click_entry(ix, event.modifiers(), event.click_count(), window, cx);
        }))
        .on_mouse_down(
            MouseButton::Middle,
            cx.listener(move |this, _, _, cx| {
                this.select(ix, cx);
                this.open_selected_in_new_tab(cx);
            }),
        )
        .on_mouse_down(
            MouseButton::Right,
            cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                cx.stop_propagation();
                if !this.is_selected(ix) || this.chosen.is_empty() {
                    this.select(ix, cx);
                }
                this.open_menu(event.position, true, window, cx);
            }),
        )
    }

    /// A click on the entry at `ix`, the `count`th in a row: it selects the entry, or adds it to
    /// the selection with Ctrl or Shift where several can be, and opens it on a second click.
    pub(super) fn click_entry(
        &mut self,
        ix: usize,
        held: Modifiers,
        count: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // While searching, the field keeps the keyboard, so typing goes on.
        if self.search.is_none() {
            self.focus.focus(window, cx);
        }
        if self.picks_many() && (held.control || held.shift) {
            if held.shift {
                self.choose_range(ix, cx);
            } else {
                self.toggle_chosen(ix, cx);
            }
            return;
        }
        self.select(ix, cx);
        if held.control {
            self.open_selected_in_new_tab(cx);
        } else if count >= 2 {
            self.open_selected(cx);
        }
    }

    /// The frame around an entry: the cursor's while several are selected, so Ctrl+Space shows
    /// where it acts, and a dashed one while the entry is cut and waits to be pasted.
    pub(super) fn outline(
        &self,
        item: Stateful<Div>,
        ix: usize,
        entry: &Entry,
        theme: &Theme,
        cx: &App,
    ) -> Stateful<Div> {
        if self.is_cursor(ix) {
            item.border_color(theme.accent.opacity(0.6))
        } else if self.ops.read(cx).is_cut(&entry.path) {
            item.border_dashed().border_color(theme.muted.opacity(0.7))
        } else {
            item.border_color(gpui::transparent_black())
        }
    }

    /// Selected rows next to each other read as one block: a row joins the one above or below
    /// when that one is selected too, with no rounded corners between them.
    pub(super) fn join_selected(&self, row: Stateful<Div>, ix: usize) -> Stateful<Div> {
        row.when(ix > 0 && self.is_selected(ix - 1), |row| row.rounded_t_none())
            .when(self.is_selected(ix + 1), |row| row.rounded_b_none())
    }

    /// An entry's thumbnail, or the glyph for its type in the middle of the same square. A cut
    /// entry's is faint, like a draft of it, until it's pasted.
    pub(super) fn render_icon(
        &self,
        entry: &Entry,
        side: f32,
        size: Size,
        thumbnails: bool,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> Div {
        let frame = div()
            .w(icon_column(side, theme))
            .h(px(side))
            .flex()
            .flex_shrink_0()
            .items_center()
            .justify_center()
            .when(self.ops.read(cx).is_cut(&entry.path), |frame| frame.opacity(0.35));
        let thumb = if thumbnails && !self.in_cloud {
            self.thumbs.update(cx, |thumbs, cx| thumbs.get(entry, size, cx))
        } else {
            None
        };
        match thumb {
            // A small thumbnail fills its square; a large one keeps the picture's shape.
            Some(image) if side <= 20. => {
                frame.child(img(image).size(px(side)).object_fit(ObjectFit::Cover).rounded(px(3.)))
            }
            Some(image) => frame.child(img(image).size(px(side)).object_fit(ObjectFit::Contain).rounded(px(4.))),
            None => {
                let (glyph, tint) = icons::entry_in(entry, theme, cx);
                frame.text_color(tint).child(icons::glyph(glyph, icon_text(side, theme), theme))
            }
        }
    }

    /// The list around the entries, with its scrollbar over the right edge: a click on its
    /// empty space lets go of the selection, and a drag draws a box that selects.
    pub(super) fn list_space(&self, list: UniformList, cx: &mut Context<Self>) -> AnyElement {
        let scrolled = self.scroll.0.borrow().base_handle.clone();
        let theme = cx.global::<Theme>().clone();
        // GPUI drops the click once a drag starts, so the list hears of it to take the click
        // itself when the button's let go where it went down.
        let started = cx.entity().downgrade();
        div()
            .id("list-space")
            .relative()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .overflow_hidden()
            .on_click(cx.listener(|this, _, _, cx| this.deselect(cx)))
            .on_mouse_down(MouseButton::Left, cx.listener(|this, event: &MouseDownEvent, _, _| this.press_band(event)))
            .on_drag(band::BandDrag, move |_, _, _, cx| {
                started.update(cx, |this, _| this.drag_started()).ok();
                cx.new(|_| band::Unseen)
            })
            .on_drag_move(cx.listener(|this, event, _, cx| this.drag_band(event, cx)))
            .on_mouse_up(MouseButton::Left, cx.listener(|this, event, window, cx| this.release_band(event, window, cx)))
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|this, event, window, cx| this.release_band(event, window, cx)),
            )
            .child(list.track_scroll(&self.scroll).flex_1().px_1().pb_1())
            .children(self.render_band(&theme))
            .child(self.scrollbar.render(&scrolled, theme.muted))
            .into_any_element()
    }

    /// The name field when this entry is being renamed.
    pub(super) fn rename_field(&self, entry: &Entry, theme: &Theme) -> Option<gpui::AnyElement> {
        let renaming = self.renaming.as_ref().filter(|r| r.path == entry.path)?;
        Some(
            div()
                .w_full()
                .min_w_0()
                .h(px(22.))
                .px_1()
                .flex()
                .items_center()
                .rounded(theme.small_radius())
                .border_1()
                .border_color(theme.accent)
                .bg(theme.bg)
                .text_size(theme.text_size)
                // A click in the field places the caret; it isn't a click on the entry.
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_mouse_up(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(renaming.input.clone())
                .into_any_element(),
        )
    }
}

/// The size an entry's icon is drawn at in a square of this side.
pub(super) fn icon_text(side: f32, theme: &Theme) -> Pixels {
    if side > 24. { px(side * 0.6) } else { theme.text_size }
}

/// The column for icons in squares of this side: the square, or wider where the font draws one
/// of the icons wider, so every icon in it is centred in the same place.
pub(super) fn icon_column(side: f32, theme: &Theme) -> Pixels {
    px(side).max(icons::entry_column(icon_text(side, theme), theme))
}
