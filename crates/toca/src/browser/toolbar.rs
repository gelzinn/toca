//! The toolbar: back and forward, the address bar, git's branch, and the buttons for the view.

use super::*;

impl Browser {
    pub(super) fn render_toolbar(&self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.global::<Theme>().clone();
        let button = |id: &'static str, glyph: &'static str, enabled: bool| {
            div()
                .id(id)
                .size(px(28.))
                .flex()
                .flex_shrink_0()
                .items_center()
                .justify_center()
                .rounded(theme.small_radius())
                .text_color(if enabled { theme.fg } else { theme.muted.opacity(0.5) })
                .when(enabled, |b| b.cursor_pointer().hover(|s| s.bg(theme.hover)))
                .child(glyph)
        };
        let searching = self.search.as_ref().map(|search| {
            let focused = search.input.read(cx).focus_handle(cx).is_focused(window);
            (self.render_search_field(search, focused, &theme), focused)
        });
        let location = match &self.location_edit {
            _ if searching.is_some() => div().into_any_element(),
            Some(edit) => div()
                .flex_1()
                .min_w_0()
                .px_1()
                // Clicks in the field place the caret; anywhere else ends editing.
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(edit.input.clone())
                .into_any_element(),
            None => self.render_crumbs(window, cx).into_any_element(),
        };
        let (field, search_focused) = match searching {
            Some((field, focused)) => (Some(field), focused),
            None => (None, false),
        };
        let searching = field.is_some();
        let editing = self.location_edit.is_some() || search_focused;
        div()
            .h(px(44.))
            .px_2()
            .gap_1()
            .flex()
            .items_center()
            .flex_shrink_0()
            .child(
                button("back", icons::BACK, !self.back.is_empty())
                    .on_click(cx.listener(|this, _, _, cx| this.go_history(true, cx))),
            )
            .child(
                button("forward", icons::FORWARD, !self.forward.is_empty())
                    .on_click(cx.listener(|this, _, _, cx| this.go_history(false, cx))),
            )
            .children(self.render_up_button(&theme, cx))
            // The address bar: the path as buttons, and the whole strip a field to type a path
            // into, or to copy this one from, when clicked between them.
            .child(
                div()
                    .id("location")
                    .ml_1()
                    .flex_1()
                    .min_w_0()
                    .h(px(30.))
                    .px_1()
                    .flex()
                    .items_center()
                    .rounded(theme.small_radius())
                    .bg(theme.surface)
                    .border_1()
                    .border_color(if editing { theme.accent } else { theme.border })
                    .when(!editing && !searching, |bar| {
                        bar.cursor_text().on_click(cx.listener(|this, _, window, cx| this.edit_location(window, cx)))
                    })
                    .when(searching && !editing, |bar| {
                        bar.cursor_text().on_click(cx.listener(|this, _, window, cx| this.open_search(window, cx)))
                    })
                    .map(|bar| match field {
                        Some(field) => bar.child(field),
                        None => bar.child(location),
                    }),
            )
            .when_some(self.git.as_ref().filter(|_| self.computer.is_none()), |bar, git| {
                let mut counts = Vec::new();
                if git.ahead > 0 {
                    counts.push(format!("↑{}", git.ahead));
                }
                if git.behind > 0 {
                    counts.push(format!("↓{}", git.behind));
                }
                let changed = git.changed();
                bar.child(
                    // Framed like the address bar beside it, and as tall.
                    div()
                        .ml_1()
                        .h(px(30.))
                        .px_2p5()
                        .gap_1p5()
                        .flex()
                        .flex_shrink_0()
                        .items_center()
                        .rounded(theme.small_radius())
                        .bg(theme.surface)
                        .border_1()
                        .border_color(theme.border)
                        .text_size(px(12.))
                        .child(div().text_color(theme.hue(Hue::Magenta)).child(icons::BRANCH))
                        .child(git.branch.clone().unwrap_or_else(|| "detached".into()))
                        .when(!counts.is_empty(), |chip| {
                            chip.child(div().text_color(theme.muted).child(counts.join(" ")))
                        })
                        .when(changed > 0, |chip| {
                            chip.child(div().text_color(theme.hue(Hue::Yellow)).child(format!("● {changed}")))
                        }),
                )
            })
            .child(self.render_view_buttons(searching, cx))
    }

    /// The parent folder's button, after back and forward; from `/` it goes to the Computer
    /// view, where there's nothing above, and it's gone. Files dropped on it go up a folder.
    fn render_up_button(&self, theme: &Theme, cx: &mut Context<Self>) -> Option<Stateful<Div>> {
        if self.computer.is_some() {
            return None;
        }
        // The border, clear until files are dragged over it, is inside the button's square.
        let button = div()
            .id("up")
            .size(px(28.))
            .flex()
            .flex_shrink_0()
            .items_center()
            .justify_center()
            .rounded(theme.small_radius())
            .border_1()
            .border_color(gpui::transparent_black())
            .text_color(theme.fg)
            .cursor_pointer()
            .hover(|s| s.bg(theme.hover))
            .on_click(cx.listener(|this, _, _, cx| this.go_parent(cx)))
            // The arrow is drawn smaller in its box than the letters are: it's drawn larger to
            // stand level with the arrows beside it.
            .child(icons::glyph(icons::PARENT, theme.text_size * 1.3, theme));
        Some(match self.dir.parent() {
            Some(parent) => self.drop_target(button, parent.to_path_buf(), theme, cx),
            None => button,
        })
    }

    /// The buttons after the address bar and git's branch: the glass, which turns the address
    /// bar into a search under this folder and back; then how the list shows the folder: filter
    /// and order, the three views, the preview, and the options for icons. The Computer view
    /// has only the views.
    pub(super) fn render_view_buttons(&self, searching: bool, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.global::<Theme>().clone();
        let window_layout = layout::get(cx);
        let (saved, preview) = (window_layout.saved, window_layout.preview);
        let button = |id: &'static str, on: bool| {
            div()
                .id(id)
                .relative()
                .size(px(28.))
                .flex()
                .flex_shrink_0()
                .items_center()
                .justify_center()
                .rounded(theme.small_radius())
                .cursor_pointer()
                .text_color(if on { theme.fg } else { theme.muted })
                .when(on, |b| b.bg(theme.hover))
                .hover(|s| s.bg(theme.hover).text_color(theme.fg))
        };
        let divider = || div().w(px(1.)).h(px(16.)).mx_1().flex_shrink_0().bg(theme.border);
        let icon = |glyph| icons::glyph(glyph, theme.text_size, &theme);
        let chosen = self.chosen_view(cx);
        let folder = self.computer.is_none();
        let view_button = |id: &'static str, glyph: &'static str, view: View| {
            button(id, chosen == view)
                .on_click(cx.listener(move |this, _, _, cx| this.set_view(view, cx)))
                .child(icon(glyph))
        };
        let filtered = self.filter != Filter::All;
        div()
            .ml_1()
            .flex()
            .flex_shrink_0()
            .items_center()
            .gap_0p5()
            .when(folder, |bar| {
                let anchors = self.anchors.clone();
                bar.child(
                    button("toolbar-search", searching)
                        .when(searching, |b| b.text_color(theme.accent))
                        .on_click(cx.listener(|this, _, window, cx| this.toggle_search(window, cx)))
                        .child(icon(icons::SEARCH)),
                )
                .child(divider())
                .child(
                    menu_button(button("filter", filtered), "filter", Self::open_filter_menu, cx)
                        .when(filtered, |b| b.text_color(theme.accent))
                        .child(icon(icons::FILTER))
                        .child(anchors.mark("filter")),
                )
                .child({
                    let glyph = if saved.sort.descending { icons::SORTED_DOWN } else { icons::SORTED_UP };
                    menu_button(button("sort", false), "sort", Self::open_sort_menu, cx)
                        .child(icon(glyph))
                        .child(anchors.mark("sort"))
                })
                .child(divider())
            })
            .child(view_button("view-list", icons::VIEW_LIST, View::List))
            .child(view_button("view-details", icons::VIEW_DETAILS, View::Details))
            .child(view_button("view-grid", icons::VIEW_GRID, View::Grid))
            .when(folder, |bar| {
                bar.child(divider())
                    .child(
                        menu_button(button("view-options", false), "options", Self::open_options_menu, cx)
                            .child(icon(icons::OPTIONS))
                            .child(self.anchors.mark("options")),
                    )
                    // Last, over the pane it opens.
                    .child(
                        button("toolbar-preview", preview)
                            .on_click(cx.listener(|this, _, _, cx| this.toggle_preview(cx)))
                            .child(icon(icons::PREVIEW_PANE)),
                    )
            })
    }
}

/// A toolbar button that opens a menu under itself, and closes it when it's open.
fn menu_button(
    button: Stateful<Div>,
    trigger: &'static str,
    open: fn(&mut Browser, Point<Pixels>, &mut Window, &mut Context<Browser>),
    cx: &Context<Browser>,
) -> Stateful<Div> {
    button
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |this, _, _, _| {
                this.press_menu_button(trigger);
            }),
        )
        .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
            let at = event.position();
            this.click_menu_button(trigger, |this, window, cx| open(this, at, window, cx), window, cx)
        }))
}
