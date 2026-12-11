//! The window: the sidebar of places beside the folder view.

use std::path::PathBuf;

use gpui::{Context, Entity, Focusable, Window, div, prelude::*, px};
use toca_core::places::{self, Place, Places};

use crate::{browser::Browser, icons, theme::Theme};

pub struct Workspace {
    browser: Entity<Browser>,
    places: Places,
}

impl Workspace {
    pub fn new(dir: PathBuf, select: Option<String>, cx: &mut Context<Self>) -> Self {
        let browser = cx.new(|cx| Browser::new(dir, select, cx));
        // The title follows the open folder.
        cx.observe(&browser, |_, _, cx| cx.notify()).detach();
        Self { browser, places: places::load() }
    }

    pub fn browser(&self) -> &Entity<Browser> {
        &self.browser
    }

    fn render_section(
        &self,
        title: &'static str,
        items: &[Place],
        current: &std::path::Path,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = cx.global::<Theme>().clone();
        div()
            .flex()
            .flex_col()
            .gap_0p5()
            .when(!items.is_empty(), |section| {
                section.child(
                    div()
                        .px_3()
                        .pt_3()
                        .pb_1()
                        .text_size(px(11.))
                        .text_color(theme.muted)
                        .child(title),
                )
            })
            .children(items.iter().enumerate().map(|(i, place)| {
                let active = place.path == current;
                let path = place.path.clone();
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
                    .on_click(cx.listener(move |this, _, window, cx| {
                        let path = path.clone();
                        this.browser.update(cx, |browser, cx| browser.navigate(path, cx));
                        let focus = this.browser.read(cx).focus_handle(cx);
                        focus.focus(window, cx);
                    }))
                    .child(
                        div()
                            .w(px(16.))
                            .flex_shrink_0()
                            .text_color(if active { theme.accent } else { theme.muted })
                            .child(icons::place(place.kind)),
                    )
                    .child(div().min_w_0().truncate().child(place.label.clone()))
            }))
    }
}

impl Render for Workspace {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.global::<Theme>().clone();
        let current = self.browser.read(cx).dir().to_path_buf();
        let name = current
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| current.display().to_string());
        window.set_window_title(&name);

        let sidebar = div()
            .id("sidebar")
            .w(px(200.))
            .flex_shrink_0()
            .h_full()
            .flex()
            .flex_col()
            .py_1()
            .bg(theme.surface)
            .border_r_1()
            .border_color(theme.border)
            .overflow_y_scroll()
            .child(self.render_section("Places", &self.places.folders.clone(), &current, cx))
            .child(self.render_section("Bookmarks", &self.places.bookmarks.clone(), &current, cx))
            .child(self.render_section("Drives", &self.places.drives.clone(), &current, cx));

        div()
            .size_full()
            .flex()
            .bg(theme.bg)
            .text_color(theme.fg)
            .font_family(theme.font.clone())
            .text_size(theme.text_size)
            .child(sidebar)
            .child(div().flex_1().min_w_0().h_full().child(self.browser.clone()))
    }
}
