//! The window: the sidebar of places, the open tabs, and the preview as a sidebar on the right.

mod chooser;
mod render;
mod resize;
mod sidebar;
mod tabs;

use std::path::PathBuf;

use gpui::{App, Context, Entity, Focusable, Subscription, Window, actions, prelude::*};
use toca_core::places::{self, Places};

use crate::{
    browser::Browser,
    icons,
    bookmark_watch::Bookmarks,
    mount_watch::Mounts,
    shortcuts::{Dismissed, Shortcuts},
};

pub use self::chooser::open_window as open_chooser;

actions!(workspace, [NewTab, CloseTab, NextTab, PrevTab, ShowShortcuts]);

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
    /// Set in the window `toca --choose` opens: the file chooser.
    chooser: Option<chooser::Chooser>,
    _mounts: [Subscription; 2],
}

/// Tells the lists which folders the sidebar has under Places, for their icons.
fn share_place_folders(places: &Places, cx: &mut App) {
    cx.set_global(icons::PlaceFolders(places.folders.iter().map(|place| (place.path.clone(), place.kind)).collect()));
}

impl Workspace {
    fn reload_places(&mut self, cx: &mut Context<Self>) {
        self.places = places::load();
        share_place_folders(&self.places, cx);
        cx.notify();
    }

    pub fn new(dir: PathBuf, select: Option<String>, cx: &mut Context<Self>) -> Self {
        // A drive plugged in or taken out shows up in the sidebar without a restart.
        let mounts = cx.observe_global::<Mounts>(|this, cx| this.reload_places(cx));
        // So does a bookmark added or taken out, here or in another program.
        let bookmarks = cx.observe_global::<Bookmarks>(|this, cx| this.reload_places(cx));
        let mut this = Self {
            tabs: Vec::new(),
            active: 0,
            focus_active: false,
            places: places::load(),
            shortcuts: None,
            chooser: None,
            _mounts: [mounts, bookmarks],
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

    fn navigate_active(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        let browser = self.active_browser().clone();
        browser.update(cx, |browser, cx| browser.navigate(path, cx));
        browser.read(cx).focus_handle(cx).focus(window, cx);
    }
}
