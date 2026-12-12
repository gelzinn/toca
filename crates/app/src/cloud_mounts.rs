//! Cloud accounts as drives: each account the sidebar shows is mounted through rclone once its
//! sign-in works, and stays mounted after toca closes, as the desktop's own online accounts do.

use std::ffi::OsStr;

use gpui::{App, AppContext, Task};
use toca_core::{
    cloud::{self, Remote, Status},
    sidebar::{List, Sidebar},
};

/// Mounts, in the background, every account the sidebar shows that isn't mounted yet and whose
/// sign-in works: after a restart, nothing of rclone's is left running.
pub fn start(cx: &mut App) {
    cx.background_spawn(async {
        let Some(rclone) = cloud::find() else { return };
        let sidebar = Sidebar::load();
        for remote in &rclone.remotes {
            let wanted = !sidebar.hides(List::Cloud, OsStr::new(&remote.name));
            if wanted && !rclone.mounted.contains_key(&remote.name) && signed_in(&remote.name) {
                report(remote, cloud::mount(remote, &rclone.remotes).map(drop));
            }
        }
    })
    .detach();
}

/// Mounts `remote` off the window's thread: why it didn't, when it didn't.
pub fn mount(remote: Remote, all: Vec<Remote>, cx: &mut App) -> Task<Result<(), &'static str>> {
    cx.background_spawn(async move {
        let mounted = cloud::mount(&remote, &all).map(drop);
        report(&remote, mounted);
        mounted
    })
}

fn signed_in(name: &str) -> bool {
    matches!(cloud::check(name), Status::SignedIn { .. })
}

fn report(remote: &Remote, result: Result<(), &'static str>) {
    if let Err(reason) = result {
        log::warn!("not mounting the account {}: {reason}", remote.name);
    }
}
