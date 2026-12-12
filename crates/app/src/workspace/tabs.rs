//! The tabs: opening, closing and switching them, and the strip that shows them.

use std::path::PathBuf;

use gpui::{Context, Entity, MouseButton, Window, div, prelude::*, px};

use super::{Tab, Workspace};
use crate::{
    browser::{Browser, BrowserEvent},
    icons,
    theme::Theme,
};

impl Workspace {
    pub(super) fn push_tab(&mut self, browser: Entity<Browser>, cx: &mut Context<Self>) {
        let subscriptions = [
            // The tab titles and the window title follow each tab's folder.
            cx.observe(&browser, |_, _, cx| cx.notify()),
            cx.subscribe(&browser, |this, _, event: &BrowserEvent, cx| match event {
                BrowserEvent::OpenInNewTab(dir) => this.open_tab(dir.clone(), false, cx),
                BrowserEvent::Chosen(path) => this.chooser_chosen(path.clone(), cx),
                BrowserEvent::Selected(path) => this.chooser_selected(path, cx),
                BrowserEvent::Mount(drive, open) => this.mount(drive.clone(), *open, cx),
                BrowserEvent::Unmount(point, label) => this.unmount(point.clone(), label.clone(), cx),
                BrowserEvent::ShowCloudTrash(name) => this.open_cloud_trash(name, cx),
            }),
        ];
        self.tabs.push(Tab { browser, _subscriptions: subscriptions });
    }

    /// A tab opened from a folder in the list stays in the background, the way a middle click
    /// works in a browser; Ctrl+T switches to the new tab.
    pub(super) fn open_tab(&mut self, dir: PathBuf, activate: bool, cx: &mut Context<Self>) {
        // The chooser has one view: a folder opened in a new tab opens in it.
        if self.choosing() {
            self.active_browser().update(cx, |browser, cx| browser.navigate(dir, cx));
            return;
        }
        let browser = cx.new(|cx| Browser::new(dir, None, cx));
        let at = self.active + 1;
        self.push_tab(browser, cx);
        let tab = self.tabs.pop().expect("just pushed");
        self.tabs.insert(at, tab);
        if activate {
            self.active = at;
            self.focus_active = true;
        }
        cx.notify();
    }

    pub(super) fn close_tab(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        if self.tabs.len() == 1 {
            // The chooser's process lives as long as its window, and the service waits on it.
            if self.choosing() {
                super::chooser::leave();
            }
            window.remove_window();
            return;
        }
        self.tabs.remove(ix);
        if self.active > ix || self.active == self.tabs.len() {
            self.active -= 1;
        }
        self.focus_active = true;
        cx.notify();
    }

    pub(super) fn activate(&mut self, ix: usize, cx: &mut Context<Self>) {
        self.active = ix % self.tabs.len();
        self.focus_active = true;
        cx.notify();
    }

    pub(super) fn render_tabs(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.global::<Theme>().clone();
        div()
            .h(px(38.))
            .px_2()
            .pt_1p5()
            .gap_1()
            .flex()
            .items_end()
            .flex_shrink_0()
            .border_b_1()
            .border_color(theme.border)
            .children(self.tabs.iter().enumerate().map(|(ix, tab)| {
                let active = ix == self.active;
                let browser = tab.browser.read(cx);
                let (name, computer) = (browser.title(), browser.showing_computer());
                div()
                    .id(("tab", ix))
                    .group("tab")
                    .h_full()
                    .min_w(px(110.))
                    .max_w(px(220.))
                    .flex_1()
                    .pl_3()
                    .pr_1()
                    .gap_2()
                    .flex()
                    .items_center()
                    .rounded_t(theme.small_radius())
                    .cursor_pointer()
                    .when(active, |tab| tab.bg(theme.selection).text_color(theme.fg))
                    .when(!active, |tab| tab.text_color(theme.muted).hover(|tab| tab.bg(theme.hover)))
                    .on_click(cx.listener(move |this, _, _, cx| this.activate(ix, cx)))
                    .on_mouse_down(
                        MouseButton::Middle,
                        cx.listener(move |this, _, window, cx| this.close_tab(ix, window, cx)),
                    )
                    .child(div().text_color(if active { theme.accent } else { theme.muted }).child(if computer {
                        icons::COMPUTER
                    } else {
                        icons::FOLDER
                    }))
                    .child(div().flex_1().min_w_0().truncate().child(name))
                    .child(
                        div()
                            .id(("close-tab", ix))
                            .size(px(20.))
                            .flex()
                            .flex_shrink_0()
                            .items_center()
                            .justify_center()
                            .rounded(theme.small_radius())
                            .text_size(px(11.))
                            .text_color(theme.muted)
                            .when(!active, |close| close.invisible().group_hover("tab", |close| close.visible()))
                            .hover(|close| close.bg(theme.hover).text_color(theme.fg))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                cx.stop_propagation();
                                this.close_tab(ix, window, cx);
                            }))
                            .child(icons::CLOSE),
                    )
            }))
    }
}
