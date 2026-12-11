//! The window: the sidebar of places, the open tabs, and the preview as a sidebar on the right.

use std::path::{Path, PathBuf};

use gpui::{
    AnyElement, App, ClickEvent, Context, Div, DragMoveEvent, Entity, Focusable, MouseButton, NavigationDirection,
    Pixels, Subscription, Window, actions, div, prelude::*, px,
};
use toca_core::{
    layout as widths,
    places::{self, Place, Places},
};

use crate::{
    browser::{Browser, BrowserEvent},
    icons,
    layout::{self, WindowLayout},
    mount_watch::Mounts,
    shortcuts::{Dismissed, Shortcuts},
    theme::Theme,
};

actions!(workspace, [NewTab, CloseTab, NextTab, PrevTab, ShowShortcuts]);

/// The list keeps at least this much of the window when a pane is dragged wider.
const LIST_ROOM: f32 = 320.;

#[derive(Clone, Copy)]
enum Edge {
    Sidebar,
    Preview,
}

/// What a pane's edge carries while it's dragged. It draws nothing under the pointer: the pane
/// itself follows.
struct Resizing(Edge);

impl Render for Resizing {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        gpui::Empty
    }
}

/// The strip along a pane's inner edge that resizes it: dragged, the pane follows the pointer;
/// double-clicked, it goes back to its first width.
fn resize_handle(edge: Edge, theme: &Theme) -> gpui::Stateful<Div> {
    let (id, group) = match edge {
        Edge::Sidebar => ("resize-sidebar", "resize-sidebar"),
        Edge::Preview => ("resize-preview", "resize-preview"),
    };
    let line = div().absolute().top_0().bottom_0().w(px(2.)).group_hover(group, |s| s.bg(theme.accent));
    let handle = div()
        .id(id)
        .group(group)
        .absolute()
        .top_0()
        .bottom_0()
        .w(px(6.))
        .cursor_col_resize()
        .on_drag(Resizing(edge), |resizing, _, _, cx| {
            cx.stop_propagation();
            cx.new(|_| Resizing(resizing.0))
        })
        .on_click(move |event: &ClickEvent, _, cx: &mut App| {
            if event.click_count() == 2 {
                layout::change(cx, |saved| match edge {
                    Edge::Sidebar => saved.sidebar = widths::SIDEBAR,
                    Edge::Preview => saved.preview = widths::PREVIEW,
                });
                cx.refresh_windows();
            }
        });
    match edge {
        Edge::Sidebar => handle.right_0().child(line.right_0()),
        Edge::Preview => handle.left_0().child(line.left_0()),
    }
}

struct Tab {
    browser: Entity<Browser>,
    _subscriptions: [Subscription; 2],
}

pub struct Workspace {
    tabs: Vec<Tab>,
    active: usize,
    /// Set when the active tab changes; the next render moves keyboard focus to it, since
    /// the actions that switch tabs don't all have the window at hand.
    focus_active: bool,
    places: Places,
    shortcuts: Option<(Entity<Shortcuts>, Subscription)>,
    _mounts: Subscription,
}

/// Tells the lists which folders the sidebar has under Places, for their icons.
fn share_place_folders(places: &Places, cx: &mut App) {
    cx.set_global(icons::PlaceFolders(places.folders.iter().map(|place| (place.path.clone(), place.kind)).collect()));
}

impl Workspace {
    pub fn new(dir: PathBuf, select: Option<String>, cx: &mut Context<Self>) -> Self {
        // A drive plugged in or taken out shows up in the sidebar without a restart.
        let mounts = cx.observe_global::<Mounts>(|this, cx| {
            this.places = places::load();
            share_place_folders(&this.places, cx);
            cx.notify();
        });
        let mut this = Self {
            tabs: Vec::new(),
            active: 0,
            focus_active: false,
            places: places::load(),
            shortcuts: None,
            _mounts: mounts,
        };
        share_place_folders(&this.places, cx);
        let browser = cx.new(|cx| Browser::new(dir, select, cx));
        this.push_tab(browser, cx);
        this
    }

    fn toggle_shortcuts(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.shortcuts.take().is_some() {
            self.focus_active = true;
        } else {
            let view = cx.new(Shortcuts::new);
            let closed = cx.subscribe_in(&view, window, |this, _, _: &Dismissed, window, cx| {
                this.toggle_shortcuts(window, cx);
            });
            view.read(cx).focus_handle(cx).focus(window, cx);
            self.shortcuts = Some((view, closed));
        }
        cx.notify();
    }

    pub fn active_browser(&self) -> &Entity<Browser> {
        &self.tabs[self.active].browser
    }

    fn push_tab(&mut self, browser: Entity<Browser>, cx: &mut Context<Self>) {
        let subscriptions = [
            // The tab titles and the window title follow each tab's folder.
            cx.observe(&browser, |_, _, cx| cx.notify()),
            cx.subscribe(&browser, |this, _, event: &BrowserEvent, cx| match event {
                BrowserEvent::OpenInNewTab(dir) => this.open_tab(dir.clone(), false, cx),
            }),
        ];
        self.tabs.push(Tab { browser, _subscriptions: subscriptions });
    }

    /// A tab opened from a folder in the list stays in the background, the way a middle click
    /// works in a browser; Ctrl+T switches to the new tab.
    fn open_tab(&mut self, dir: PathBuf, activate: bool, cx: &mut Context<Self>) {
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

    fn close_tab(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        if self.tabs.len() == 1 {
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

    fn activate(&mut self, ix: usize, cx: &mut Context<Self>) {
        self.active = ix % self.tabs.len();
        self.focus_active = true;
        cx.notify();
    }

    fn navigate_active(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        let browser = self.active_browser().clone();
        browser.update(cx, |browser, cx| browser.navigate(path, cx));
        browser.read(cx).focus_handle(cx).focus(window, cx);
    }

    fn render_tabs(&self, cx: &mut Context<Self>) -> impl IntoElement {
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

    /// Above the drives, the way into the Computer view, which lists them with how full each
    /// one is.
    /// The sidebar's icons share a column as wide as the widest of them, so each is centred in
    /// the same place.
    fn icon_column(&self, theme: &Theme) -> Pixels {
        let places = self.places.folders.iter().chain(&self.places.bookmarks).chain(&self.places.drives);
        let widest = theme.ink.widest(places.map(|place| icons::place(place.kind)).chain([icons::COMPUTER]));
        px(16.).max(theme.text_size * widest)
    }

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
        div()
            .flex()
            .flex_col()
            .gap_0p5()
            .when(!items.is_empty() || first.is_some(), |section| {
                section.child(div().px_3().pt_3().pb_1().text_size(px(11.)).text_color(theme.muted).child(title))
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
}

impl Render for Workspace {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.global::<Theme>().clone();
        let browser = self.active_browser().clone();
        if std::mem::take(&mut self.focus_active) {
            browser.read(cx).focus_handle(cx).focus(window, cx);
        }
        let computer = browser.read(cx).showing_computer();
        let current = (!computer).then(|| browser.read(cx).dir().to_path_buf());
        window.set_window_title(&browser.read(cx).title());

        let window_layout = layout::get(cx);
        let widths = window_layout.saved;
        let previewing = window_layout.preview && !computer;
        let places = div()
            .id("sidebar")
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .py_1()
            .overflow_y_scroll()
            .child(self.render_section("Places", &self.places.folders.clone(), current.as_deref(), None, cx))
            .child(self.render_section("Bookmarks", &self.places.bookmarks.clone(), current.as_deref(), None, cx))
            .child({
                let computer_row = self.render_computer_row(computer, cx).into_any_element();
                self.render_section("Drives", &self.places.drives.clone(), current.as_deref(), Some(computer_row), cx)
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
            .on_click(cx.listener(|this, event: &ClickEvent, window, cx| {
                this.active_browser()
                    .update(cx, |browser, cx| browser.open_preferences_menu(event.position(), window, cx))
            }))
            .child(icons::glyph(icons::SETTINGS, theme.text_size, &theme));
        let sidebar = div()
            .size_full()
            .flex()
            .flex_col()
            .bg(theme.surface)
            .border_r_1()
            .border_color(theme.border)
            .child(places)
            .child(div().flex_shrink_0().px_1p5().pb_1p5().child(preferences));
        let sidebar = div()
            .relative()
            .w(px(widths.sidebar))
            .flex_shrink_0()
            .h_full()
            .child(sidebar)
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

        let content = div()
            .flex_1()
            .min_w_0()
            .h_full()
            .flex()
            .flex_col()
            .when(self.tabs.len() > 1, |content| content.child(self.render_tabs(cx)))
            .child(div().flex_1().min_h_0().child(browser));

        div()
            .key_context("Workspace")
            .on_action(cx.listener(|this, _: &NewTab, _, cx| {
                let dir = this.active_browser().read(cx).dir().to_path_buf();
                this.open_tab(dir, true, cx);
            }))
            .on_action(cx.listener(|this, _: &CloseTab, window, cx| this.close_tab(this.active, window, cx)))
            .on_action(cx.listener(|this, _: &NextTab, _, cx| this.activate(this.active + 1, cx)))
            .on_action(cx.listener(|this, _: &PrevTab, _, cx| this.activate(this.active + this.tabs.len() - 1, cx)))
            .on_action(cx.listener(|this, _: &ShowShortcuts, window, cx| this.toggle_shortcuts(window, cx)))
            .relative()
            .size_full()
            .flex()
            .bg(theme.bg)
            .text_color(theme.fg)
            .font_family(theme.font.clone())
            .text_size(theme.text_size)
            .on_drag_move(cx.listener(|_, event: &DragMoveEvent<Resizing>, window, cx| {
                let x = f32::from(event.event.position.x);
                let window_width = f32::from(window.viewport_size().width);
                let edge = event.drag(cx).0;
                let panes = cx.global_mut::<WindowLayout>();
                let preview = if panes.preview { panes.saved.preview } else { 0. };
                match edge {
                    Edge::Sidebar => {
                        let most = window_width - preview - LIST_ROOM;
                        panes.saved.sidebar = widths::clamp_sidebar(x.min(most));
                    }
                    Edge::Preview => {
                        let most = window_width - panes.saved.sidebar - LIST_ROOM;
                        panes.saved.preview = widths::clamp_preview((window_width - x).min(most));
                    }
                }
                cx.notify();
            }))
            .on_drop(cx.listener(|_, _: &Resizing, _, cx| layout::save(cx)))
            // The mouse's side buttons go back and forward wherever the pointer is in the window.
            .on_mouse_down(
                MouseButton::Navigate(NavigationDirection::Back),
                cx.listener(|this, _, _, cx| this.active_browser().update(cx, |b, cx| b.go_history(true, cx))),
            )
            .on_mouse_down(
                MouseButton::Navigate(NavigationDirection::Forward),
                cx.listener(|this, _, _, cx| this.active_browser().update(cx, |b, cx| b.go_history(false, cx))),
            )
            .child(sidebar)
            .child(content)
            .children(preview)
            .when_some(self.shortcuts.as_ref(), |root, (view, _)| {
                root.child(div().absolute().inset_0().child(view.clone()))
            })
    }
}
