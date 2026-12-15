//! The window: the sidebar of places, the open tabs, and the preview as a sidebar on the right.

mod activities;
mod chooser;
mod drives;
mod render;
mod resize;
mod sidebar;
mod tabs;
mod unlock;

use std::{path::PathBuf, time::Duration};

use gpui::{App, Context, Entity, Focusable, Subscription, Task, Window, actions, prelude::*};
use toca_core::{
    cloud,
    places::{self, Places},
};

use crate::{
    add_account::{self, AddAccount, For},
    bookmark_watch::Bookmarks,
    browser::Browser,
    cloud_mounts,
    cloud_trash::{self, CloudTrash},
    icons,
    mount_watch::Mounts,
    settings_page::{self, SettingsPage, SidebarLists},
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
    /// Whether the window has been drawn with the workspace in it, which it isn't as it opens.
    drawn: bool,
    places: Places,
    shortcuts: Option<(Entity<Shortcuts>, Subscription)>,
    /// The settings page, in place of the tabs while it's open.
    settings: Option<(Entity<SettingsPage>, [Subscription; 3])>,
    /// The folder Back left the settings page for, as a browser leaves a page: Forward opens it
    /// again while the tab is still there and has nowhere further to go forward to.
    settings_ahead: Option<std::path::PathBuf>,
    /// The sheet adding a cloud account, or signing one in again, over the settings page.
    sign_in: Option<(Entity<AddAccount>, Subscription)>,
    /// The sheet showing a cloud account's trash, and whether the next render gives it the
    /// keyboard, or the settings page once it's closed over it.
    cloud_trash: Option<(Entity<CloudTrash>, Subscription)>,
    focus_cloud_trash: bool,
    /// An encrypted drive's passphrase, asked for to mount it.
    unlock: Option<unlock::UnlockPrompt>,
    focus_unlock: bool,
    gear: Gear,
    /// Set in the window `toca --choose` opens: the file chooser.
    chooser: Option<chooser::Chooser>,
    drives: drives::DriveWork,
    /// Where folders dragged from the list would go among the bookmarks: beside the one at
    /// this index, after it when the bool says so.
    bookmark_spot: Option<(usize, bool)>,
    /// The pointer is over the stack of what's going on, which spreads it out to show them all.
    activities_open: bool,
    _mounts: [Subscription; 4],
}

/// The gear at the foot of the sidebar: a click opens the settings page, and holding it down
/// opens the menu of the settings most often changed.
#[derive(Default)]
struct Gear {
    /// Counts presses, so a hold timer knows whether its press is the one still down.
    press: u64,
    down: bool,
    /// The press opened the menu, or closed it: its release isn't a click.
    spent: bool,
    _hold: Option<Task<()>>,
}

/// How long the gear is held down before its menu opens instead of the page.
const HOLD: Duration = Duration::from_millis(450);

/// Tells the lists which folders the sidebar has under Places, for their icons.
fn share_place_folders(places: &Places, cx: &mut App) {
    cx.set_global(icons::PlaceFolders(places.folders.iter().map(|place| (place.path.clone(), place.kind)).collect()));
}

impl Workspace {
    fn reload_places(&mut self, cx: &mut Context<Self>) {
        self.places = places::load();
        share_place_folders(&self.places, cx);
        self.load_unmounted(cx);
        self.share_lists(cx);
        cx.notify();
    }

    /// The settings page lists what the sidebar can show, as it is now.
    fn share_lists(&self, cx: &mut Context<Self>) {
        if let Some((page, _)) = &self.settings {
            let lists = SidebarLists { places: self.places.clone(), unmounted: self.drives.unmounted.clone() };
            page.update(cx, |page, cx| page.show_lists(lists, cx));
        }
    }

    pub fn new(dir: PathBuf, select: Option<String>, cx: &mut Context<Self>) -> Self {
        // A drive plugged in or taken out shows up in the sidebar without a restart.
        let mounts = cx.observe_global::<Mounts>(|this, cx| this.reload_places(cx));
        // So does a bookmark added or taken out, here or in another program.
        let bookmarks = cx.observe_global::<Bookmarks>(|this, cx| this.reload_places(cx));
        // A cloud account in trouble is marked, and the mark goes once it's fine.
        let accounts = cx.observe_global::<cloud_mounts::Known>(|_, cx| cx.notify());
        // What's going on in the background shows at the foot of the sidebar as it goes.
        let activities = cx.observe_global::<crate::activity::Activities>(|this, cx| {
            // The last card gone, as when stopped from its button, takes the pointer's place
            // over the stack with it: the next ones come in closed.
            if crate::activity::shown(cx).is_empty() {
                this.activities_open = false;
            }
            cx.notify();
        });
        let mut this = Self {
            tabs: Vec::new(),
            active: 0,
            focus_active: false,
            drawn: false,
            places: places::load(),
            shortcuts: None,
            sign_in: None,
            cloud_trash: None,
            focus_cloud_trash: false,
            unlock: None,
            focus_unlock: false,
            settings: None,
            settings_ahead: None,
            gear: Gear::default(),
            chooser: None,
            drives: drives::DriveWork::default(),
            bookmark_spot: None,
            activities_open: false,
            _mounts: [mounts, bookmarks, accounts, activities],
        };
        share_place_folders(&this.places, cx);
        this.load_unmounted(cx);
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

    /// Opens the settings page in place of the tabs, or leaves it. A file chooser has none: its
    /// gear opens the menu, as there's no room to leave the files for.
    fn toggle_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.settings.is_some() {
            return self.close_settings(cx);
        }
        if self.choosing() {
            let browser = self.active_browser().clone();
            return browser.update(cx, |browser, cx| browser.open_preferences_by_key(window, cx));
        }
        let lists = SidebarLists { places: self.places.clone(), unmounted: self.drives.unmounted.clone() };
        let page = cx.new(|cx| SettingsPage::new(lists, cx));
        let closed = cx.subscribe(&page, |this, _, _: &settings_page::Closed, cx| this.close_settings(cx));
        let unmount = cx.subscribe(&page, |this, _, settings_page::UnmountCloud(point, label), cx| {
            this.unmount(point.clone(), label.clone(), cx)
        });
        let sign_in = cx.subscribe_in(&page, window, |this, _, settings_page::SignIn(whom), window, cx| {
            this.open_sign_in(whom.clone(), window, cx)
        });
        page.read(cx).focus_handle(cx).focus(window, cx);
        self.settings = Some((page, [closed, unmount, sign_in]));
        cx.notify();
    }

    /// Opens the sheet adding an account, or signing one in again, over the window.
    fn open_sign_in(&mut self, whom: For, window: &mut Window, cx: &mut Context<Self>) {
        let sheet = cx.new(|cx| AddAccount::new(whom, window, cx));
        let events = cx.subscribe_in(&sheet, window, |this, _, event: &add_account::Event, window, cx| match event {
            add_account::Event::Dismissed => this.close_sign_in(window, cx),
            // Settings reads the accounts again, as the one added was left out of them until now.
            add_account::Event::Finished => {
                if let Some((page, _)) = &this.settings {
                    page.update(cx, |page, cx| page.look_for_rclone(cx));
                }
            }
        });
        if !sheet.read(cx).focus_handle(cx).contains_focused(window, cx) {
            sheet.read(cx).focus_handle(cx).focus(window, cx);
        }
        self.sign_in = Some((sheet, events));
        cx.notify();
    }

    /// Opens the sheet showing the trash of the cloud account rclone calls `name`.
    fn open_cloud_trash(&mut self, name: &str, cx: &mut Context<Self>) {
        let known = cx.try_global::<cloud_mounts::Known>();
        let Some(rclone) = known.and_then(|known| known.rclone.as_ref()?.as_ref()) else { return };
        let Some(remote) = rclone.remotes.iter().find(|remote| remote.name == name).cloned() else { return };
        let label = cloud::label(&remote, &rclone.remotes);
        let sheet = cx.new(|cx| CloudTrash::new(remote, label, cx));
        let events = cx.subscribe(&sheet, |this, _, event: &cloud_trash::Event, cx| match event {
            cloud_trash::Event::Dismissed => {
                this.cloud_trash = None;
                // Back to the settings page when it's open under the sheet, as after signing in.
                match this.settings.is_some() {
                    true => this.focus_cloud_trash = true,
                    false => this.focus_active = true,
                }
                cx.notify();
            }
        });
        self.cloud_trash = Some((sheet, events));
        self.focus_cloud_trash = true;
        cx.notify();
    }

    fn close_sign_in(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.sign_in = None;
        match &self.settings {
            Some((page, _)) => page.read(cx).focus_handle(cx).focus(window, cx),
            None => self.focus_active = true,
        }
        cx.notify();
    }

    /// Back, from the mouse's side button or Alt+Left: leaves the settings page for the folder
    /// under it, or goes back in the tab's history.
    fn go_back(&mut self, cx: &mut Context<Self>) {
        if self.settings.is_some() {
            self.settings_ahead = Some(self.active_browser().read(cx).dir().to_path_buf());
            return self.close_settings(cx);
        }
        self.active_browser().update(cx, |browser, cx| browser.go_history(true, cx));
    }

    /// Forward: opens again the settings page Back left, or goes forward in the tab's history.
    fn go_forward(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.settings.is_some() {
            return;
        }
        let browser = self.active_browser().read(cx);
        let reopen = browser.forward_is_empty() && self.settings_ahead.as_deref() == Some(browser.dir());
        if reopen {
            self.settings_ahead = None;
            return self.toggle_settings(window, cx);
        }
        self.active_browser().update(cx, |browser, cx| browser.go_history(false, cx));
    }

    fn close_settings(&mut self, cx: &mut Context<Self>) {
        if self.settings.take().is_some() {
            self.focus_active = true;
            cx.notify();
        }
    }

    /// The gear pressed: unless the press closes its open menu, holding it opens the menu.
    fn press_gear(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let closing = self.active_browser().update(cx, |browser, _| browser.press_menu_button("preferences"));
        self.gear.press += 1;
        self.gear.down = true;
        self.gear.spent = closing;
        if closing {
            return;
        }
        let press = self.gear.press;
        self.gear._hold = Some(cx.spawn_in(window, async move |this, cx| {
            cx.background_executor().timer(HOLD).await;
            this.update_in(cx, |this, window, cx| {
                if this.gear.press == press && this.gear.down {
                    this.gear.spent = true;
                    this.close_settings(cx);
                    let browser = this.active_browser().clone();
                    browser.update(cx, |browser, cx| browser.open_preferences_by_key(window, cx));
                }
            })
            .ok();
        }));
    }

    /// The gear let go of: over it, and not after a hold, it's a click.
    fn release_gear(&mut self, over: bool, window: &mut Window, cx: &mut Context<Self>) {
        if !std::mem::take(&mut self.gear.down) {
            return;
        }
        self.gear._hold = None;
        if !std::mem::take(&mut self.gear.spent) && over {
            self.toggle_settings(window, cx);
        }
    }

    pub fn active_browser(&self) -> &Entity<Browser> {
        &self.tabs[self.active].browser
    }

    fn navigate_active(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        self.close_settings(cx);
        let browser = self.active_browser().clone();
        browser.update(cx, |browser, cx| browser.navigate(path, cx));
        browser.read(cx).focus_handle(cx).focus(window, cx);
    }
}
