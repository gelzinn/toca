//! The window as a whole: the sidebar, the tabs over the open folder, and the preview.

use gpui::{Context, DragMoveEvent, Focusable, MouseButton, NavigationDirection, Window, div, prelude::*, px};

use super::{
    CloseTab, NewTab, NextTab, PrevTab, ShowShortcuts, Workspace,
    resize::{self, Edge, Resizing, resize_handle},
};
use crate::{
    browser::{CloseSearch, Find, GoBack, GoForward, OpenInNewTab, OpenPreferences},
    layout,
    theme::Theme,
};

impl Render for Workspace {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // GPUI lays out the window as it opens, before showing it, and laying out text the
        // first time matches its fonts against every font installed, tens of milliseconds the
        // window would wait to show for. That first time is only the background, then; the
        // workspace is drawn in the window's first frame, by when the fonts are matched, and
        // once the desktop's font is known (putting it in the theme redraws the window).
        let first = !std::mem::replace(&mut self.drawn, true);
        if first {
            cx.defer_in(window, |_, _, cx| cx.notify());
        }
        let theme = cx.global::<Theme>();
        if first || !theme.has_look {
            return div().size_full().bg(theme.bg).into_any_element();
        }
        self.render_workspace(window, cx).into_any_element()
    }
}

impl Workspace {
    fn render_workspace(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.global::<Theme>().clone();
        let browser = self.active_browser().clone();
        if std::mem::take(&mut self.focus_active) {
            browser.read(cx).focus_handle(cx).focus(window, cx);
        }
        if std::mem::take(&mut self.focus_cloud_trash) {
            match (&self.cloud_trash, &self.settings) {
                (Some((sheet, _)), _) => sheet.read(cx).focus_handle(cx).focus(window, cx),
                (None, Some((page, _))) => page.read(cx).focus_handle(cx).focus(window, cx),
                (None, None) => {}
            }
        }
        if std::mem::take(&mut self.focus_unlock)
            && let Some(prompt) = &self.unlock
        {
            prompt.input.read(cx).focus_handle(cx).focus(window, cx);
        }
        let settings = self.settings.as_ref().map(|(page, _)| page.clone());
        // On the settings page, no place in the sidebar is where the view is.
        let computer = settings.is_none() && browser.read(cx).showing_computer();
        let current = (settings.is_none() && !computer).then(|| browser.read(cx).dir().to_path_buf());
        let title = match &settings {
            Some(_) => "Settings".to_string(),
            None => self.chooser_title().unwrap_or_else(|| browser.read(cx).title()),
        };
        window.set_window_title(&title);

        let window_layout = layout::get(cx);
        let widths = window_layout.saved;
        let previewing = window_layout.preview && !computer && settings.is_none();
        let sidebar = div()
            .relative()
            .w(px(widths.sidebar))
            .flex_shrink_0()
            .h_full()
            .child(self.render_sidebar(current.as_deref(), computer, cx))
            .child(resize_handle(Edge::Sidebar, &theme));
        // The preview mirrors the sidebar: the same full height and background, on the right.
        let preview = previewing.then(|| {
            let contents = browser.update(cx, |browser, cx| browser.render_preview(cx));
            div()
                .relative()
                .w(px(widths.preview))
                .flex_shrink_0()
                .h_full()
                .bg(theme.surface)
                .border_l_1()
                .border_color(theme.border)
                .child(contents)
                .child(resize_handle(Edge::Preview, &theme))
        });

        let content = div().flex_1().min_w_0().h_full().flex().flex_col();
        let content = match settings {
            Some(page) => content.child(page).children(browser.read(cx).render_menu()),
            None => content
                .when(self.tabs.len() > 1, |content| content.child(self.render_tabs(cx)))
                .child(div().flex_1().min_h_0().child(browser))
                .children(self.render_chooser_bar(cx)),
        };

        div()
            .key_context("Workspace")
            // Escape that nothing inside took, such as a search to close, cancels the chooser.
            .when(self.choosing(), |root| {
                root.on_action(cx.listener(|this, _: &CloseSearch, _, cx| this.cancel(cx)))
                    .on_action(cx.listener(|this, _: &OpenInNewTab, _, cx| this.accept(cx)))
                    // From the name to save as, too, where "/" is a character.
                    .on_action(cx.listener(|this, _: &Find, window, cx| {
                        this.active_browser().update(cx, |browser, cx| browser.open_search(window, cx))
                    }))
            })
            .on_action(cx.listener(|this, _: &NewTab, _, cx| {
                let dir = this.active_browser().read(cx).dir().to_path_buf();
                this.open_tab(dir, true, cx);
            }))
            .on_action(cx.listener(|this, _: &CloseTab, window, cx| this.close_tab(this.active, window, cx)))
            .on_action(cx.listener(|this, _: &NextTab, _, cx| this.activate(this.active + 1, cx)))
            .on_action(cx.listener(|this, _: &PrevTab, _, cx| this.activate(this.active + this.tabs.len() - 1, cx)))
            .on_action(cx.listener(|this, _: &ShowShortcuts, window, cx| this.toggle_shortcuts(window, cx)))
            .on_action(cx.listener(|this, _: &OpenPreferences, window, cx| this.toggle_settings(window, cx)))
            // From the settings page, or from a tab with no further to go forward to.
            .on_action(cx.listener(|this, _: &GoBack, _, cx| this.go_back(cx)))
            .on_action(cx.listener(|this, _: &GoForward, window, cx| this.go_forward(window, cx)))
            .relative()
            .size_full()
            .flex()
            .bg(theme.bg)
            .text_color(theme.fg)
            .font_family(theme.font.clone())
            .text_size(theme.text_size)
            .on_drag_move(cx.listener(|_, event: &DragMoveEvent<Resizing>, window, cx| {
                resize::follow(event, window, cx);
                cx.notify();
            }))
            .on_drop(cx.listener(|_, _: &Resizing, _, cx| layout::save(cx)))
            // The mouse's side buttons go back and forward wherever the pointer is in the window,
            // the settings page being one place in the way.
            .on_mouse_down(
                MouseButton::Navigate(NavigationDirection::Back),
                cx.listener(|this, _, _, cx| this.go_back(cx)),
            )
            .on_mouse_down(
                MouseButton::Navigate(NavigationDirection::Forward),
                cx.listener(|this, _, window, cx| this.go_forward(window, cx)),
            )
            .child(sidebar)
            .child(content)
            .children(preview)
            .when_some(self.shortcuts.as_ref(), |root, (view, _)| {
                root.child(div().absolute().inset_0().child(view.clone()))
            })
            .when_some(self.sign_in.as_ref(), |root, (sheet, _)| {
                root.child(div().absolute().inset_0().child(sheet.clone()))
            })
            .when_some(self.cloud_trash.as_ref(), |root, (sheet, _)| {
                root.child(div().absolute().inset_0().child(sheet.clone()))
            })
            .children(self.render_unlock(cx))
    }
}
