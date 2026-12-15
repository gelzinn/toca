//! The settings, as a page in place of the tabs: a click on the gear at the foot of the sidebar
//! or Ctrl+, opens it, and Esc, the arrow back or a place in the sidebar leave it.

use std::{
    cell::RefCell,
    collections::{HashMap, HashSet},
    ffi::{OsStr, OsString},
    path::{Path, PathBuf},
    rc::Rc,
    time::Duration,
};

use futures::StreamExt;
use gpui::{
    App, AppContext, Bounds, Context, EventEmitter, FocusHandle, Focusable, KeyBinding, Pixels, ScrollHandle,
    SharedString, Window, actions, canvas, div, point, prelude::*, px,
};
use notify::RecommendedWatcher;
use toca_core::{
    address,
    cloud::{self, Rclone, Remote, Status},
    drives,
    drives::Unmounted,
    fmt, launch,
    places::{self, Place, PlaceKind, Places},
    settings::Settings,
    sidebar::{self, List, Sidebar},
};

use crate::{
    add_account::For,
    cloud_mounts::{self, Known},
    file_watch, icons, keeping, layout,
    mount_watch::Mounts,
    prefs,
    theme::Theme,
};

actions!(settings_page, [CloseSettings, NextSetting, PrevSetting, ToggleSetting]);

pub struct Closed;

/// An account to add, or to sign in again, on the sheet over the window.
pub struct SignIn(pub For);

/// A cloud account switched off: the window unmounts it as it does a drive, moving the tabs in
/// it out first.
pub struct UnmountCloud(pub PathBuf, pub String);

/// A setting that's on or off, with what it does in words.
struct Switch {
    title: &'static str,
    about: &'static str,
    on: fn(&Settings) -> bool,
    flip: fn(&mut Settings),
}

const GENERAL: [Switch; 2] = [
    Switch {
        title: "Folder sizes",
        about: "Count what each folder holds, through every folder inside, in the background. Each folder \
                shows the size it had last time at once. Slower on big folders and spinning disks.",
        on: |s| s.folder_sizes,
        flip: |s| s.folder_sizes = !s.folder_sizes,
    },
    Switch {
        title: "Git status",
        about: "In a git repository, mark files changed, new or ignored, and show the branch in the toolbar.",
        on: |s| s.git_status,
        flip: |s| s.git_status = !s.git_status,
    },
];

/// What the sidebar can list, as the window has it, for the page to switch each on or off.
#[derive(Clone, Default)]
pub struct SidebarLists {
    pub places: Places,
    pub unmounted: Vec<Unmounted>,
}

/// What a row turns on or off, or does.
#[derive(Clone)]
enum Row {
    Setting(fn(&mut Settings)),
    Unmounted,
    Place(PlaceKind),
    Hidden(List, OsString),
    InstallRclone,
    /// A folder kept in an account, by its id: sends it now, and its second button stops
    /// keeping it.
    Kept(String),
    /// Signs the account in again when it needs it, and checks it again otherwise.
    Account(String),
    AddAccount,
    /// Only says something.
    Note,
}

/// What sits at the end of a row.
enum Control {
    Switch(bool),
    /// A button-like label for what Enter or a click does.
    Action(&'static str),
    /// What Enter or a click does, and a second button beside it, which does something else.
    Actions(&'static str, &'static str),
    Note(SharedString),
}

struct Line {
    row: Row,
    icon: Option<&'static str>,
    /// A mark in its own colours, drawn in place of `icon`.
    /// The cloud service the line is for, whose mark it shows in its colors.
    service: Option<String>,
    title: SharedString,
    about: SharedString,
    /// Whether `about` says something went wrong, in the theme's error color.
    alarm: bool,
    control: Control,
}

/// A heading, a line under it, and its cards of rows, each with a label of its own above it
/// when it needs one.
struct Group {
    title: &'static str,
    note: Option<SharedString>,
    cards: Vec<(Option<&'static str>, Vec<Line>)>,
}

/// What the page knows of rclone and its accounts, looked up as it opens.
#[derive(Default)]
struct Cloud {
    /// None while rclone is asked; then rclone, or None when it isn't installed.
    rclone: Option<Option<Rclone>>,
    statuses: HashMap<String, Status>,
    /// How many times rclone has been asked, so a check that began before the last time is
    /// known to be out of date.
    round: u64,
    /// Follows rclone arriving, or its config changing, so an install or a sign-in finished
    /// in a terminal shows here.
    watch: Option<(PathBuf, RecommendedWatcher)>,
    /// The accounts being mounted now.
    mounting: HashSet<String>,
    /// Why each account that didn't mount didn't, until it's tried again.
    unmountable: HashMap<String, &'static str>,
}

/// A save writes beside a file and renames it over; one look covers both.
const SETTLE: Duration = Duration::from_millis(300);

pub struct SettingsPage {
    focus: FocusHandle,
    /// The row the keyboard is on, counted through every card.
    cursor: usize,
    scroll: ScrollHandle,
    lists: SidebarLists,
    cloud: Cloud,
    /// Where each row was drawn, to scroll the one the keyboard moves to into view.
    rows: Rc<RefCell<Vec<Bounds<Pixels>>>>,
    /// Follows the mount table, so an account's row says whether it's mounted.
    _mounts: [gpui::Subscription; 3],
}

impl SettingsPage {
    pub fn new(lists: SidebarLists, cx: &mut Context<Self>) -> Self {
        let known = cx.try_global::<Known>().cloned().unwrap_or_default();
        let cloud = Cloud { rclone: known.rclone, statuses: known.statuses, ..Cloud::default() };
        let page = Self {
            focus: cx.focus_handle(),
            cursor: 0,
            scroll: ScrollHandle::new(),
            lists,
            cloud,
            rows: Rc::default(),
            _mounts: [
                cx.observe_global::<Mounts>(|page, cx| page.read_mounts(cx)),
                cx.observe_global::<Known>(|_, cx| cx.notify()),
                cx.observe_global::<keeping::Keeping>(|_, cx| cx.notify()),
            ],
        };
        page.look_for_rclone(cx);
        page
    }

    /// Asks rclone, off the window's thread, what it has, then checks each account's sign-in.
    pub fn look_for_rclone(&self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let found = cx.background_spawn(async { cloud::find() }).await;
            this.update(cx, |page, cx| page.found_rclone(found, cx)).ok();
        })
        .detach();
    }

    fn found_rclone(&mut self, found: Option<Rclone>, cx: &mut Context<Self>) {
        let follow = match &found {
            Some(rclone) => rclone.config.clone(),
            None => Some(PathBuf::from(cloud::INSTALLED_AT)),
        };
        if let Some(file) = follow.filter(|file| self.cloud.watch.as_ref().is_none_or(|(watched, _)| watched != file)) {
            self.follow(file, cx);
        }
        if cx.has_global::<Known>() {
            cx.global_mut::<Known>().rclone = Some(found.clone());
        }
        self.cloud.rclone = Some(found);
        self.cloud.round += 1;
        self.check_accounts(cx);
        cx.notify();
    }

    /// Checks the sign-in of every account not known to be signed in, each on its own.
    fn check_accounts(&mut self, cx: &mut Context<Self>) {
        let Some(Some(rclone)) = &self.cloud.rclone else { return };
        let unsure: Vec<String> = rclone
            .remotes
            .iter()
            .map(|remote| remote.name.clone())
            .filter(|name| !matches!(self.cloud.statuses.get(name), Some(Status::SignedIn { .. } | Status::Checking)))
            .collect();
        for name in unsure {
            self.check_account(name, cx);
        }
    }

    fn check_account(&mut self, name: String, cx: &mut Context<Self>) {
        self.cloud.statuses.insert(name.clone(), Status::Checking);
        let round = self.cloud.round;
        let mounted = match &self.cloud.rclone {
            Some(Some(rclone)) => rclone.mounted.get(&name).cloned(),
            _ => None,
        };
        cx.spawn(async move |this, cx| {
            let asked = name.clone();
            let status = cx.background_spawn(async move { cloud::check_account(&asked, mounted.as_deref()) }).await;
            this.update(cx, |page, cx| {
                // The config changed while this ran, as it does when a sign-in finishes: a
                // refusal from before then may no longer hold.
                if round < page.cloud.round && !matches!(status, Status::SignedIn { .. }) {
                    return page.check_account(name, cx);
                }
                page.cloud.statuses.insert(name.clone(), status);
                cloud_mounts::learned(&name, status, cx);
                if matches!(status, Status::SignedIn { .. }) {
                    page.mount(&name, cx);
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Mounts the account `name`, once its sign-in works, unless it's kept out of the sidebar or
    /// is mounted already.
    fn mount(&mut self, name: &str, cx: &mut Context<Self>) {
        let Some(Some(rclone)) = &self.cloud.rclone else { return };
        let Some(remote) = rclone.remotes.iter().find(|remote| remote.name == name) else { return };
        if !self.in_sidebar(name) || rclone.mounted.contains_key(name) || !self.cloud.mounting.insert(name.to_string())
        {
            return;
        }
        self.cloud.unmountable.remove(name);
        let mounting = cloud_mounts::mount(remote.clone(), rclone.remotes.clone(), cx);
        let name = name.to_string();
        cx.spawn(async move |this, cx| {
            let result = mounting.await;
            let mounted = cx.background_spawn(async { cloud::mounted() }).await;
            this.update(cx, |page, cx| {
                page.cloud.mounting.remove(&name);
                if let Err(why) = result {
                    page.cloud.unmountable.insert(name, why);
                }
                if let Some(Some(rclone)) = &mut page.cloud.rclone {
                    rclone.mounted = mounted;
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Reads which accounts are mounted again, once the mount table changed.
    fn read_mounts(&mut self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let mounted = cx.background_spawn(async { cloud::mounted() }).await;
            this.update(cx, |page, cx| {
                if let Some(Some(rclone)) = &mut page.cloud.rclone {
                    rclone.mounted = mounted;
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    fn in_sidebar(&self, name: &str) -> bool {
        !self.lists.places.sidebar.hides(List::Cloud, OsStr::new(name))
    }

    /// Takes a signed-in account out of the sidebar, unmounting it, or puts it back.
    fn flip_account(&mut self, name: &str, cx: &mut Context<Self>) {
        let shown = self.in_sidebar(name);
        if let Err(error) = sidebar::toggle(List::Cloud, OsStr::new(name)) {
            return log::warn!("couldn't change the sidebar: {error}");
        }
        self.lists.places.sidebar = Sidebar::load();
        if !shown {
            return self.mount(name, cx);
        }
        self.cloud.unmountable.remove(name);
        let Some(Some(rclone)) = &self.cloud.rclone else { return };
        let (Some(point), Some(remote)) =
            (rclone.mounted.get(name), rclone.remotes.iter().find(|remote| remote.name == name))
        else {
            return;
        };
        cx.emit(UnmountCloud(point.clone(), cloud::label(remote, &rclone.remotes)));
    }

    /// Looks for rclone again whenever `file` changes: its config, or where it's installed.
    fn follow(&mut self, file: PathBuf, cx: &mut Context<Self>) {
        let (watcher, mut rx) = match file_watch::follow(&file) {
            Ok(following) => following,
            Err(error) => return log::warn!("not following {}: {error}", file.display()),
        };
        self.cloud.watch = Some((file, watcher));
        cx.spawn(async move |this, cx| {
            while rx.next().await.is_some() {
                cx.background_executor().timer(SETTLE).await;
                while rx.try_recv().is_ok() {}
                if this.update(cx, |page, cx| page.look_for_rclone(cx)).is_err() {
                    break;
                }
            }
        })
        .detach();
    }

    /// The cloud's note and cards: installing rclone, or its accounts and adding one.
    fn cloud_cards(&self, cx: &App) -> (SharedString, Vec<(Option<&'static str>, Vec<Line>)>) {
        let note = |title: &str, about: &str| Line {
            row: Row::Note,
            alarm: false,
            icon: Some(icons::CLOUD),
            service: None,
            title: title.to_string().into(),
            about: about.to_string().into(),
            control: Control::Note("".into()),
        };
        let rclone = match &self.cloud.rclone {
            None => return ("Looking for rclone…".into(), vec![(None, vec![note("Looking for rclone…", "")])]),
            Some(None) => {
                let install = Line {
                    row: Row::InstallRclone,
                    alarm: false,
                    icon: Some(icons::CLOUD),
                    service: None,
                    title: "Install rclone".into(),
                    about: "Opens a terminal to install it, which asks for your password. This page follows \
                            when it's done."
                        .into(),
                    control: Control::Action("Install"),
                };
                return (
                    "toca reaches cloud accounts through rclone, which isn't installed.".into(),
                    vec![(None, vec![install])],
                );
            }
            Some(Some(rclone)) => rclone,
        };
        let mut accounts: Vec<Line> =
            (rclone.remotes.iter()).map(|remote| self.account_line(remote, &rclone.remotes, cx)).collect();
        if !rclone.listed {
            accounts.push(note(
                "Couldn't list the accounts",
                "rclone's config may be locked with a password, which toca doesn't ask for.",
            ));
        }
        let add = Line {
            row: Row::AddAccount,
            alarm: false,
            icon: Some(icons::PLUS),
            service: None,
            title: "Add an account".into(),
            about: "Google Drive, OneDrive, Dropbox, Box or pCloud: you sign in in your browser.".into(),
            control: Control::Action("Add"),
        };
        let note = format!("Accounts toca reaches through rclone {}.", rclone.version);
        (note.into(), vec![(None, accounts), (None, vec![add]), (Some(KEPT_LABEL), self.kept_lines(cx))])
    }

    fn account_line(&self, remote: &Remote, all: &[Remote], cx: &App) -> Line {
        let status = self.cloud.statuses.get(&remote.name).copied().unwrap_or(Status::Checking);
        let shown = self.in_sidebar(&remote.name);
        let mounting = self.cloud.mounting.contains(&remote.name);
        let mounted = matches!(&self.cloud.rclone, Some(Some(rclone)) if rclone.mounted.contains_key(&remote.name));
        let unmountable = self.cloud.unmountable.get(&remote.name).copied();
        let state = match status {
            Status::Checking => "checking its sign-in".to_string(),
            Status::SignedIn { used: Some(used), total: Some(total) } => {
                format!("{} of {} used", fmt::size(used), fmt::size(total))
            }
            Status::SignedIn { used: Some(used), total: None } => format!("{} used", fmt::size(used)),
            Status::SignedIn { .. } => "signed in".to_string(),
            Status::SignedOut => "the sign-in expired or was taken back".to_string(),
            Status::Unreachable => "couldn't reach it".to_string(),
            Status::Limited => "the service is turning requests away for now; try again in a minute".to_string(),
            Status::Failed => "couldn't check the sign-in".to_string(),
        };
        let signed_in = matches!(status, Status::SignedIn { .. });
        let control = match status {
            Status::Checking => Control::Note("Checking…".into()),
            Status::SignedIn { .. } if mounting || (shown && !mounted && unmountable.is_none()) => {
                Control::Note("Mounting…".into())
            }
            Status::SignedIn { .. } if shown && unmountable.is_some() => Control::Action("Try again"),
            Status::SignedIn { .. } => Control::Switch(shown),
            Status::Unreachable | Status::Limited | Status::Failed => Control::Action("Check again"),
            Status::SignedOut => Control::Action("Sign in again"),
        };
        let place = match (signed_in, shown, mounted, unmountable) {
            (false, ..) => String::new(),
            _ if let Some(why) = cloud_mounts::remount_trouble(&remote.name, cx) => {
                format!(" · couldn't mount it again as its sign-in changed: {why}; trying again every minute")
            }
            (true, true, false, Some(why)) => format!(" · couldn't put it in the sidebar: {why}"),
            (true, true, true, _) => " · in the sidebar".into(),
            (true, false, true, _) => " · still in the sidebar, in use".into(),
            (true, false, false, _) => " · not in the sidebar".into(),
            (true, true, false, None) => " · going in the sidebar".into(),
        };
        Line {
            row: Row::Account(remote.name.clone()),
            alarm: false,
            icon: Some(icons::service(icons::mark(remote))),
            service: Some(icons::mark(remote).to_string()),
            title: cloud::label(remote, all).into(),
            about: format!("{} · {state}{place}. {}", remote.name, cloud::reach(remote)).into(),
            control,
        }
    }

    /// Runs `words` in a terminal in the home folder, for rclone's prompts.
    fn in_terminal(words: &[String]) {
        let args: Vec<&OsStr> = words.iter().map(OsStr::new).collect();
        if let Err(error) = launch::run_in_terminal(Path::new(&places::home()), &args) {
            log::warn!("couldn't open a terminal: {error}");
        }
    }

    /// The sidebar's lists changed: drives came or went, or a bookmark was added.
    pub fn show_lists(&mut self, lists: SidebarLists, cx: &mut Context<Self>) {
        self.lists = lists;
        cx.notify();
    }

    fn groups(&self, cx: &App) -> Vec<Group> {
        let settings = prefs::get(cx);
        let general = GENERAL
            .iter()
            .map(|switch| Line {
                row: Row::Setting(switch.flip),
                alarm: false,
                icon: None,
                service: None,
                title: switch.title.into(),
                about: switch.about.into(),
                control: Control::Switch((switch.on)(&settings)),
            })
            .collect();
        let shown = &self.lists.places.sidebar;
        let places = layout::saved(cx)
            .places
            .order(&self.lists.places.folders)
            .into_iter()
            .map(|(place, on)| Line {
                row: Row::Place(place.kind),
                alarm: false,
                icon: Some(icons::place(place.kind)),
                service: None,
                about: homely(&place),
                title: place.label.into(),
                control: Control::Switch(on),
            })
            .collect();
        let hideable = |list: List, place: &Place| Line {
            row: Row::Hidden(list, place.path.clone().into_os_string()),
            alarm: false,
            icon: Some(icons::place_of(place)),
            service: None,
            title: place.label.clone().into(),
            about: homely(place),
            control: Control::Switch(!shown.hides(list, place.path.as_os_str())),
        };
        let bookmarks = self.lists.places.bookmarks.iter().map(|place| hideable(List::Bookmarks, place)).collect();
        // A cloud account comes and goes from the sidebar with its switch under Cloud.
        let drives = self
            .lists
            .places
            .drives
            .iter()
            .filter(|place| place.kind != PlaceKind::Cloud)
            .map(|place| hideable(List::Drives, place))
            .collect();
        let not_mounted = self
            .lists
            .unmounted
            .iter()
            .map(|drive| Line {
                row: Row::Hidden(List::Drives, drive.key.clone()),
                alarm: false,
                icon: Some(if drive.locked { icons::LOCKED } else { icons::place(PlaceKind::Drive) }),
                service: None,
                title: drive.label.clone().into(),
                about: format!("{} · {}", drives::describe_fs(&drive.fs_type), fmt::size(drive.size)).into(),
                control: Control::Switch(!shown.hides(List::Drives, &drive.key)),
            })
            .collect();
        let unmounted = vec![Line {
            row: Row::Unmounted,
            alarm: false,
            icon: None,
            service: None,
            title: "Show unmounted drives".into(),
            about: "List the drives that aren't mounted in the sidebar, dimmed: a click mounts one and opens it. \
                    Drives inside the computer may ask for your password first."
                .into(),
            control: Control::Switch(shown.unmounted),
        }];
        let (cloud_note, cloud) = self.cloud_cards(cx);
        let groups = [
            Group { title: "GENERAL", note: None, cards: vec![(None, general)] },
            Group { title: "CLOUD", note: Some(cloud_note), cards: cloud },
            Group {
                title: "PLACES",
                note: Some("The folders at the top of the sidebar.".into()),
                cards: vec![(None, places)],
            },
            Group {
                title: "BOOKMARKS",
                note: Some("A bookmark hidden here stays in the bookmarks other programs list.".into()),
                cards: vec![(None, bookmarks)],
            },
            Group {
                title: "DRIVES",
                note: Some("A drive hidden here still shows in the Computer view.".into()),
                cards: vec![(None, unmounted), (Some("Mounted"), drives), (Some("Not mounted"), not_mounted)],
            },
        ];
        groups
            .into_iter()
            .map(|group| Group {
                cards: group.cards.into_iter().filter(|(_, card)| !card.is_empty()).collect(),
                ..group
            })
            .filter(|group| !group.cards.is_empty())
            .collect()
    }

    fn lines(&self, cx: &App) -> Vec<Line> {
        self.groups(cx).into_iter().flat_map(|group| group.cards).flat_map(|(_, card)| card).collect()
    }

    fn flip(&mut self, ix: usize, cx: &mut Context<Self>) {
        let Some(line) = self.lines(cx).into_iter().nth(ix) else { return };
        self.cursor = ix;
        let changed = match line.row {
            Row::Setting(flip) => {
                prefs::change(cx, flip);
                Ok(())
            }
            Row::Place(kind) => {
                layout::change(cx, |saved| saved.places.toggle(kind));
                Ok(())
            }
            Row::Unmounted => sidebar::toggle_unmounted(),
            Row::Hidden(list, key) => sidebar::toggle(list, &key),
            Row::InstallRclone => return Self::in_terminal(&cloud::install_command()),
            Row::AddAccount => return cx.emit(SignIn(For::New)),
            Row::Account(name) => {
                let status = self.cloud.statuses.get(&name).copied();
                if matches!(status, Some(Status::SignedIn { .. })) {
                    if self.in_sidebar(&name) && self.cloud.unmountable.contains_key(&name) {
                        self.mount(&name, cx);
                    } else if !self.cloud.mounting.contains(&name) {
                        self.flip_account(&name, cx);
                    }
                } else if status.is_some_and(Status::needs_sign_in) {
                    if let Some(Some(rclone)) = &self.cloud.rclone
                        && let Some(remote) = rclone.remotes.iter().find(|remote| remote.name == name)
                    {
                        let label = cloud::label(remote, &rclone.remotes);
                        cx.emit(SignIn(For::Again { name: name.clone(), label, kind: remote.kind.clone() }));
                    }
                } else if status != Some(Status::Checking) {
                    self.cloud.statuses.remove(&name);
                    self.check_accounts(cx);
                }
                return cx.notify();
            }
            Row::Kept(id) => {
                if let Some(kept) = self.kept(&id, cx) {
                    keeping::send_now(kept, cx).detach();
                }
                return;
            }
            Row::Note => return,
        };
        match changed {
            // The sidebar follows the file a moment later; the switch moves now.
            Ok(()) => self.lists.places.sidebar = Sidebar::load(),
            Err(error) => log::warn!("couldn't change the sidebar: {error}"),
        }
        cx.notify();
    }

    /// A row's second button: stops keeping a kept folder.
    fn second(&mut self, ix: usize, cx: &mut Context<Self>) {
        let Some(line) = self.lines(cx).into_iter().nth(ix) else { return };
        self.cursor = ix;
        if let Row::Kept(id) = line.row
            && let Some(kept) = self.kept(&id, cx)
        {
            keeping::stop(kept, cx).detach();
        }
        cx.notify();
    }

    fn kept(&self, id: &str, cx: &App) -> Option<toca_core::keep::Kept> {
        cx.try_global::<keeping::Keeping>()?.kept.iter().find(|kept| kept.id == id).cloned()
    }

    /// The folders kept in accounts: where each goes and how its last runs went.
    fn kept_lines(&self, cx: &App) -> Vec<Line> {
        let Some(keeping) = cx.try_global::<keeping::Keeping>() else { return Vec::new() };
        let home = places::home();
        (keeping.kept.iter())
            .map(|kept| {
                let report = keeping.reports.get(&kept.id).cloned().unwrap_or_default();
                let (state, alarm) = keeping::state(&report);
                let sending = report.sending.is_some();
                Line {
                    row: Row::Kept(kept.id.clone()),
                    alarm,
                    icon: Some(icons::FOLDER),
                    service: None,
                    title: keeping::name(kept).into(),
                    about: format!(
                        "{} → {}/{} · {state}",
                        address::homely(&kept.folder, &home),
                        kept.service,
                        kept.path
                    )
                    .into(),
                    control: if sending {
                        Control::Note("Sending…".into())
                    } else {
                        Control::Actions("Send now", "Stop")
                    },
                }
            })
            .collect()
    }

    fn step(&mut self, by: isize, cx: &mut Context<Self>) {
        let last = self.lines(cx).len().saturating_sub(1);
        self.cursor = self.cursor.saturating_add_signed(by).min(last);
        self.reveal(self.cursor);
        cx.notify();
    }

    /// Scrolls just enough for the row at `ix` to be in view, as it was last drawn.
    fn reveal(&self, ix: usize) {
        let Some(row) = self.rows.borrow().get(ix).copied() else { return };
        let view = self.scroll.bounds();
        let margin = px(24.);
        let mut offset = self.scroll.offset();
        if row.top() - margin < view.top() {
            offset.y += view.top() - (row.top() - margin);
        } else if row.bottom() + margin > view.bottom() {
            offset.y -= row.bottom() + margin - view.bottom();
        }
        let lowest = -self.scroll.max_offset().y;
        self.scroll.set_offset(point(offset.x, offset.y.clamp(lowest, px(0.))));
    }
}

/// Whether a file event is the file changing, as against being read.
/// Where a place is, as a path under home reads.
/// Above the folders kept in accounts, with what keeping one does.
const KEPT_LABEL: &str = "Kept folders: what's new or changed goes every 15 minutes, while toca is closed too; \
                          what's deleted on the computer stays in the account";

/// A button-like label in a row.
fn button(label: &'static str, theme: &Theme) -> gpui::Div {
    div()
        .flex_shrink_0()
        .px_3()
        .py_1()
        .rounded(theme.small_radius())
        .border_1()
        .border_color(theme.border)
        .bg(theme.bg)
        .text_size(px(12.))
        .child(label)
}

fn homely(place: &Place) -> SharedString {
    address::homely(&place.path, &places::home()).into()
}

impl EventEmitter<Closed> for SettingsPage {}

impl EventEmitter<UnmountCloud> for SettingsPage {}

impl EventEmitter<SignIn> for SettingsPage {}

impl Focusable for SettingsPage {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

/// A switch drawn as a pill with its knob at the side it's set to.
fn toggle(on: bool, theme: &Theme) -> impl IntoElement {
    div()
        .w(px(34.))
        .h(px(20.))
        .flex_shrink_0()
        .px(px(3.))
        .flex()
        .items_center()
        .when(on, |pill| pill.justify_end())
        .rounded_full()
        .bg(if on { theme.accent } else { theme.border })
        .child(div().size(px(14.)).rounded_full().bg(if on { theme.on_accent } else { theme.muted }))
}

impl Render for SettingsPage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.global::<Theme>().clone();
        let focused = self.focus.is_focused(window);
        let card_radius = theme.radius.max(px(4.));
        let inner = (card_radius - px(1.)).max(px(0.));
        let groups = self.groups(cx);
        let count = groups.iter().flat_map(|group| &group.cards).map(|(_, card)| card.len()).sum();
        self.rows.borrow_mut().resize(count, Bounds::default());
        let mut ix = 0;
        let mut row = |line: Line, first: bool, last: bool, cx: &mut Context<Self>| {
            let at = ix;
            ix += 1;
            let rows = self.rows.clone();
            // An account's control changes as its check goes on: a column of one width keeps
            // its words from wrapping again with each.
            let control_column = matches!(line.row, Row::Account(_)).then_some(px(104.));
            let control = match line.control {
                Control::Switch(on) => toggle(on, &theme).into_any_element(),
                Control::Action(label) => button(label, &theme).into_any_element(),
                Control::Note(text) => {
                    div().flex_shrink_0().text_size(px(12.)).text_color(theme.muted).child(text).into_any_element()
                }
                Control::Actions(first, second) => div()
                    .flex_shrink_0()
                    .flex()
                    .gap_2()
                    .child(button(first, &theme))
                    .child(button(second, &theme).id(("second", at)).hover(|button| button.bg(theme.hover)).on_click(
                        cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.second(at, cx);
                        }),
                    ))
                    .into_any_element(),
            };
            let control = match control_column {
                Some(width) => div().w(width).flex_shrink_0().flex().justify_end().child(control).into_any_element(),
                None => control,
            };
            div()
                .id(("setting", at))
                .relative()
                .px_4()
                .when(line.icon.is_some(), |row| row.py_2())
                .when(line.icon.is_none(), |row| row.py_3())
                .flex()
                .items_center()
                .gap_3()
                .cursor_pointer()
                .when(!first, |row| row.border_t_1().border_color(theme.border))
                // A row's color stops at the card's rounded corners: GPUI clips children to a
                // square, so the first and last rows round their own outer corners.
                .when(first, |row| row.rounded_t(inner))
                .when(last, |row| row.rounded_b(inner))
                .hover(|row| row.bg(theme.hover))
                .when(focused && at == self.cursor, |row| row.bg(theme.selection))
                .on_click(cx.listener(move |this, _, _, cx| this.flip(at, cx)))
                .child(canvas(move |bounds, _, _| rows.borrow_mut()[at] = bounds, |_, _, _, _| {}).absolute().inset_0())
                .children(line.icon.map(|glyph| {
                    let mark = div().w(px(18.)).flex().flex_shrink_0().justify_center().text_color(theme.muted);
                    match &line.service {
                        Some(kind) => mark.child(icons::service_mark(kind, theme.text_size, &theme)),
                        None => mark.child(icons::glyph(glyph, theme.text_size, &theme)),
                    }
                }))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .mr_3()
                        .flex()
                        .flex_col()
                        .gap_0p5()
                        .child(div().truncate().child(line.title))
                        .child(
                            div()
                                .text_size(px(12.))
                                .text_color(if line.alarm { theme.error } else { theme.muted })
                                .child(line.about),
                        ),
                )
                .child(control)
        };
        let mut column = div().w_full().max_w(px(720.)).px_6().py_6().flex().flex_col().gap_8();
        for group in groups {
            // The heading and its note line up with the rows' text: their padding, past the
            // card's border.
            let mut section = div().flex().flex_col().gap_3().child(
                div()
                    .pl(px(17.))
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(theme.muted)
                            .font_weight(gpui::FontWeight::BOLD)
                            .child(group.title),
                    )
                    .children(group.note.map(|note| div().text_size(px(12.)).text_color(theme.muted).child(note))),
            );
            for (label, card) in group.cards {
                if let Some(label) = label {
                    section = section.child(div().pl(px(17.)).text_size(px(12.)).text_color(theme.muted).child(label));
                }
                let last = card.len() - 1;
                let rows: Vec<_> =
                    card.into_iter().enumerate().map(|(i, line)| row(line, i == 0, i == last, cx)).collect();
                section = section.child(
                    div()
                        .flex()
                        .flex_col()
                        .bg(theme.surface)
                        .border_1()
                        .border_color(theme.border)
                        .rounded(card_radius)
                        .children(rows),
                );
            }
            column = column.child(section);
        }
        div()
            .key_context("Settings Overlay")
            .track_focus(&self.focus)
            .on_action(cx.listener(|_, _: &CloseSettings, _, cx| cx.emit(Closed)))
            .on_action(cx.listener(|this, _: &NextSetting, _, cx| this.step(1, cx)))
            .on_action(cx.listener(|this, _: &PrevSetting, _, cx| this.step(-1, cx)))
            .on_action(cx.listener(|this, _: &ToggleSetting, _, cx| this.flip(this.cursor, cx)))
            .size_full()
            .flex()
            .flex_col()
            .bg(theme.bg)
            .child(
                div()
                    // The same height, padding and back button as a folder's toolbar, so going
                    // back is where it always is.
                    .h(px(44.))
                    .flex_shrink_0()
                    .px_2()
                    .flex()
                    .items_center()
                    .gap_1()
                    .child(
                        div()
                            .id("settings-back")
                            .size(px(28.))
                            .flex()
                            .flex_shrink_0()
                            .items_center()
                            .justify_center()
                            .rounded(theme.small_radius())
                            .text_color(theme.fg)
                            .cursor_pointer()
                            .hover(|s| s.bg(theme.hover))
                            .on_click(cx.listener(|_, _, _, cx| cx.emit(Closed)))
                            .child(icons::BACK),
                    )
                    .child(div().ml_2().font_weight(gpui::FontWeight::BOLD).child("Settings"))
                    .child(div().flex_1())
                    .child(div().text_size(px(12.)).text_color(theme.muted).child("Esc to go back")),
            )
            .child(
                div()
                    .id("settings-scroll")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .track_scroll(&self.scroll)
                    .child(div().w_full().flex().justify_center().child(column)),
            )
    }
}

pub fn bind_keys(cx: &mut App) {
    let context = Some("Settings");
    cx.bind_keys([
        KeyBinding::new("escape", CloseSettings, context),
        KeyBinding::new("ctrl-,", CloseSettings, context),
        // Back leaves the page, as it leaves a folder; the window takes it.
        KeyBinding::new("alt-left", crate::browser::GoBack, context),
        KeyBinding::new("down", NextSetting, context),
        KeyBinding::new("up", PrevSetting, context),
        KeyBinding::new("space", ToggleSetting, context),
        KeyBinding::new("enter", ToggleSetting, context),
    ]);
}
