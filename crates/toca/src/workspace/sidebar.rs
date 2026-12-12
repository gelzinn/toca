//! The sidebar: the user's places, bookmarks and drives, and the preferences at its foot.

use std::path::Path;

use gpui::{AnyElement, ClickEvent, Context, Div, Focusable, MouseButton, Pixels, div, prelude::*, px};
use toca_core::places::Place;

use super::Workspace;
use crate::{browser::FileDrag, icons, theme::Theme};

impl Workspace {
    /// The sidebar's icons share a column as wide as the widest of them, so each is centred in
    /// the same place.
    fn icon_column(&self, theme: &Theme) -> Pixels {
        let places = self.places.folders.iter().chain(&self.places.bookmarks).chain(&self.places.drives);
        let widest = theme.ink.widest(places.map(|place| icons::place(place.kind)).chain([icons::COMPUTER]));
        px(16.).max(theme.text_size * widest)
    }

    /// Above the drives, the way into the Computer view, which lists them with how full each
    /// one is.
    fn render_computer_row(&self, active: bool, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.global::<Theme>().clone();
        let icon_column = self.icon_column(&theme);
        div()
            .id("computer")
            .h(px(28.))
            .mx_1p5()
            .px_2()
            .gap_2()
            .flex()
            .items_center()
            .rounded(theme.small_radius())
            .cursor_pointer()
            .when(active, |row| row.bg(theme.selection))
            .when(!active, |row| row.hover(|row| row.bg(theme.hover)))
            .on_click(cx.listener(|this, _, window, cx| {
                let browser = this.active_browser().clone();
                browser.update(cx, |browser, cx| browser.show_computer(cx));
                browser.read(cx).focus_handle(cx).focus(window, cx);
            }))
            .child(
                div()
                    .w(icon_column)
                    .flex()
                    .flex_shrink_0()
                    .justify_center()
                    .text_color(if active { theme.accent } else { theme.muted })
                    .child(icons::glyph(icons::COMPUTER, theme.text_size, &theme)),
            )
            .child("Computer")
    }

    fn render_section(
        &self,
        title: &'static str,
        items: &[Place],
        current: Option<&Path>,
        first: Option<AnyElement>,
        cx: &mut Context<Self>,
    ) -> Div {
        let theme = cx.global::<Theme>().clone();
        let icon_column = self.icon_column(&theme);
        // Folders dragged from the list go in Bookmarks, which shows even empty to take them.
        let takes_drops = title == "Bookmarks";
        div()
            .flex()
            .flex_col()
            .gap_0p5()
            .when(!items.is_empty() || first.is_some() || takes_drops, |section| {
                section.child(div().px_3().pt_3().pb_1().text_size(px(11.)).text_color(theme.muted).child(title))
            })
            .when(takes_drops, |section| {
                section
                    .drag_over::<FileDrag>(|style, _, _, cx| style.bg(cx.global::<Theme>().hover))
                    .on_drop(cx.listener(|this, drag: &FileDrag, _, cx| {
                        this.active_browser().update(cx, |browser, cx| {
                            let paths = browser.dragged(drag);
                            browser.bookmark(paths, cx)
                        });
                    }))
                    .when(items.is_empty(), |section| {
                        section.child(
                            div().px_3().pb_1().text_size(px(12.)).text_color(theme.muted).child("Drag folders here"),
                        )
                    })
            })
            .children(first)
            .children(items.iter().enumerate().map(|(i, place)| {
                let active = current == Some(place.path.as_path());
                let path = place.path.clone();
                let middle_path = place.path.clone();
                div()
                    .id((title, i))
                    .h(px(28.))
                    .mx_1p5()
                    .px_2()
                    .gap_2()
                    .flex()
                    .items_center()
                    .rounded(theme.small_radius())
                    .cursor_pointer()
                    .when(active, |row| row.bg(theme.selection))
                    .when(!active, |row| row.hover(|row| row.bg(theme.hover)))
                    .on_click(cx.listener(move |this, event: &gpui::ClickEvent, window, cx| {
                        if event.modifiers().control {
                            this.open_tab(path.clone(), false, cx);
                        } else {
                            this.navigate_active(path.clone(), window, cx);
                        }
                    }))
                    .on_mouse_down(
                        MouseButton::Middle,
                        cx.listener(move |this, _, _, cx| this.open_tab(middle_path.clone(), false, cx)),
                    )
                    .child(
                        div()
                            .w(icon_column)
                            .flex()
                            .flex_shrink_0()
                            .justify_center()
                            .text_color(if active { theme.accent } else { theme.muted })
                            .child(icons::glyph(icons::place(place.kind), theme.text_size, &theme)),
                    )
                    .child(div().min_w_0().truncate().child(place.label.clone()))
            }))
    }

    /// The whole sidebar, with `current` the open folder, if any place is it.
    pub(super) fn render_sidebar(&self, current: Option<&Path>, computer: bool, cx: &mut Context<Self>) -> Div {
        let theme = cx.global::<Theme>().clone();
        let places = div()
            .id("sidebar")
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .py_1()
            .overflow_y_scroll()
            .child(self.render_section("Places", &self.places.folders.clone(), current, None, cx))
            .child(self.render_section("Bookmarks", &self.places.bookmarks.clone(), current, None, cx))
            .child({
                let computer_row = self.render_computer_row(computer, cx).into_any_element();
                self.render_section("Drives", &self.places.drives.clone(), current, Some(computer_row), cx)
            });
        // The preferences sit at the foot of the sidebar, level with the status bar beside it.
        let preferences = div()
            .id("preferences")
            .size(px(28.))
            .flex()
            .items_center()
            .justify_center()
            .rounded(theme.small_radius())
            .cursor_pointer()
            .text_color(theme.muted)
            .hover(|s| s.bg(theme.hover).text_color(theme.fg))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    this.active_browser().update(cx, |browser, _| browser.press_menu_button("preferences"))
                }),
            )
            .on_click(cx.listener(|this, event: &ClickEvent, window, cx| {
                let at = event.position();
                this.active_browser().update(cx, |browser, cx| {
                    browser.click_menu_button(
                        "preferences",
                        |browser, window, cx| browser.open_preferences_menu(at, window, cx),
                        window,
                        cx,
                    )
                })
            }))
            .child(icons::glyph(icons::SETTINGS, theme.text_size, &theme));
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(theme.surface)
            .border_r_1()
            .border_color(theme.border)
            .child(places)
            .child(div().flex_shrink_0().px_1p5().pb_1p5().child(preferences))
    }
}
