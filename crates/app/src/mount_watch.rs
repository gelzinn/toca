//! Drives coming and going: the sidebar and the Computer view follow the mount table.

use std::time::Duration;

use futures::StreamExt;
use gpui::{App, BorrowAppContext, Global};

/// Bumped whenever the mount table changes; views that list drives observe it.
#[derive(Default)]
pub struct Mounts {
    pub generation: u64,
}

impl Global for Mounts {}

/// A mount through udisks touches the table a few times in a row; one refresh covers them.
const SETTLE: Duration = Duration::from_millis(200);

pub fn start(cx: &mut App) {
    cx.set_global(Mounts::default());
    let (tx, mut rx) = futures::channel::mpsc::unbounded::<()>();
    let watcher = std::thread::Builder::new().name("mount-watch".into()).spawn(move || {
        let Ok(mountinfo) = std::fs::File::open("/proc/self/mountinfo") else { return };
        while toca_core::drives::wait_for_mount_change(&mountinfo).is_ok() {
            if tx.unbounded_send(()).is_err() {
                return;
            }
        }
    });
    if let Err(error) = watcher {
        log::warn!("not following mounts: {error}");
        return;
    }
    cx.spawn(async move |cx| {
        while rx.next().await.is_some() {
            cx.background_executor().timer(SETTLE).await;
            while rx.try_recv().is_ok() {}
            cx.update(|cx| cx.update_global::<Mounts, _>(|mounts, _| mounts.generation += 1));
        }
    })
    .detach();
}
