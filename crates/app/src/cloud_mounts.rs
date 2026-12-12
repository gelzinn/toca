//! Cloud accounts as drives: each account the sidebar shows is mounted through rclone once its
//! sign-in works, and stays mounted after toca closes, as the desktop's own online accounts do.
//! What's learned of the accounts on the way is kept, for the Settings page to open on.

use std::{collections::HashMap, ffi::OsStr};

use gpui::{App, AppContext, Global, Task};
use toca_core::{
    cloud::{self, Rclone, Remote, Status},
    sidebar::{List, Sidebar},
};

/// What toca last learned of rclone and its accounts: the Settings page opens on it, rather than
/// on a blank that fills in and pushes the page down.
#[derive(Clone, Default)]
pub struct Known {
    /// None until rclone is asked; then rclone, or None when it isn't installed.
    pub rclone: Option<Option<Rclone>>,
    pub statuses: HashMap<String, Status>,
}

impl Global for Known {}

/// Asks rclone what it has, checks each account, and mounts, in the background, every one the
/// sidebar shows that isn't mounted yet and whose sign-in works: after a restart, nothing of
/// rclone's is left running.
pub fn start(cx: &mut App) {
    cx.set_global(Known::default());
    cx.spawn(async move |cx| {
        let found = cx.background_spawn(async { cloud::find() }).await;
        cx.update(|cx| cx.global_mut::<Known>().rclone = Some(found.clone()));
        let Some(rclone) = found else { return };
        let sidebar = Sidebar::load();
        for remote in rclone.remotes.clone() {
            let mounted = rclone.mounted.get(&remote.name).cloned();
            let name = remote.name.clone();
            let status = cx.background_spawn(async move { cloud::check_account(&name, mounted.as_deref()) }).await;
            cx.update(|cx| learned(&remote.name, status, cx));
            let wanted = !sidebar.hides(List::Cloud, OsStr::new(&remote.name));
            if wanted && !rclone.mounted.contains_key(&remote.name) && matches!(status, Status::SignedIn { .. }) {
                let all = rclone.remotes.clone();
                cx.background_spawn(async move { report(&remote, cloud::mount(&remote, &all).map(drop)) }).detach();
            }
        }
    })
    .detach();
}

/// Keeps what an account's check said, for the next time Settings opens.
pub fn learned(name: &str, status: Status, cx: &mut App) {
    if cx.has_global::<Known>() {
        cx.global_mut::<Known>().statuses.insert(name.to_string(), status);
    }
}

/// Mounts `remote` off the window's thread: why it didn't, when it didn't.
pub fn mount(remote: Remote, all: Vec<Remote>, cx: &mut App) -> Task<Result<(), &'static str>> {
    cx.background_spawn(async move {
        let mounted = cloud::mount(&remote, &all).map(drop);
        report(&remote, mounted);
        mounted
    })
}

fn report(remote: &Remote, result: Result<(), &'static str>) {
    if let Err(reason) = result {
        log::warn!("not mounting the account {}: {reason}", remote.name);
    }
}
