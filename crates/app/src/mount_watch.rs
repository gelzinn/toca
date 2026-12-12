//! Drives coming and going: the sidebar and the Computer view follow the mount table, and the
//! drives plugged in or taken out, mounted or not.

use std::time::Duration;

use futures::StreamExt;
use gpui::{App, BorrowAppContext, Global};
use notify::{RecommendedWatcher, RecursiveMode, Watcher};

/// Bumped whenever the mount table or the drives plugged in change; views that list drives
/// observe it.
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
    let plugged = follow_plugs(tx.clone());
    let made_up = std::env::var_os("TOCA_MOUNTINFO").and_then(|file| follow_made_up(file.into(), tx.clone()));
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
        let _watchers = (plugged, made_up);
        while rx.next().await.is_some() {
            cx.background_executor().timer(SETTLE).await;
            while rx.try_recv().is_ok() {}
            cx.update(|cx| cx.update_global::<Mounts, _>(|mounts, _| mounts.generation += 1));
        }
    })
    .detach();
}

/// The made-up mount table a test lists its drives with changes as a file does, which the
/// kernel's doesn't.
fn follow_made_up(
    file: std::path::PathBuf,
    tx: futures::channel::mpsc::UnboundedSender<()>,
) -> Option<RecommendedWatcher> {
    let followed = file.clone();
    let mut watcher = RecommendedWatcher::new(
        move |event: notify::Result<notify::Event>| {
            if event.is_ok_and(|event| !event.kind.is_access() && event.paths.contains(&followed)) {
                let _ = tx.unbounded_send(());
            }
        },
        notify::Config::default(),
    )
    .ok()?;
    watcher.watch(file.parent()?, RecursiveMode::NonRecursive).ok()?;
    Some(watcher)
}

/// udev links each filesystem it finds by its UUID once a drive is plugged in, and takes the
/// link away with the drive: watching the links follows drives that aren't mounted.
fn follow_plugs(tx: futures::channel::mpsc::UnboundedSender<()>) -> Option<RecommendedWatcher> {
    let mut watcher = RecommendedWatcher::new(
        move |event: notify::Result<notify::Event>| {
            if event.is_ok_and(|event| event.kind.is_create() || event.kind.is_remove()) {
                let _ = tx.unbounded_send(());
            }
        },
        notify::Config::default(),
    )
    .ok()?;
    match watcher.watch(std::path::Path::new("/dev/disk/by-uuid"), RecursiveMode::NonRecursive) {
        Ok(()) => Some(watcher),
        Err(error) => {
            log::warn!("not following drives plugged in: {error}");
            None
        }
    }
}
