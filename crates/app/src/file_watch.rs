//! Following one file that may not be there yet, as rclone's config, or what's in a folder:
//! only a change counts, not a program reading.

use std::path::Path;

use futures::channel::mpsc::{UnboundedReceiver, unbounded};
use notify::{RecommendedWatcher, RecursiveMode, Watcher};

/// A watcher of `file`, to keep for as long as it's followed, and what it sends on each change.
pub fn follow(file: &Path) -> notify::Result<(RecommendedWatcher, UnboundedReceiver<()>)> {
    let (tx, rx) = unbounded::<()>();
    let followed = file.to_path_buf();
    let mut watcher = RecommendedWatcher::new(
        move |event: notify::Result<notify::Event>| {
            // rclone reads its config on every run, the checks' too: only a change counts.
            let touches = event.is_ok_and(|event| {
                changes(&event.kind) && event.paths.iter().any(|path| path == &followed || followed.starts_with(path))
            });
            if touches {
                let _ = tx.unbounded_send(());
            }
        },
        notify::Config::default(),
    )?;
    let dir = file.ancestors().skip(1).find(|dir| dir.is_dir());
    let dir = dir.ok_or_else(|| notify::Error::path_not_found().add_path(file.to_path_buf()))?;
    watcher.watch(dir, RecursiveMode::NonRecursive)?;
    Ok((watcher, rx))
}

/// A watcher of what's in `dir`, made when it isn't there yet, and what it sends on each change
/// to a file in it.
pub fn follow_dir(dir: &Path) -> notify::Result<(RecommendedWatcher, UnboundedReceiver<()>)> {
    std::fs::create_dir_all(dir).map_err(notify::Error::io)?;
    let (tx, rx) = unbounded::<()>();
    let mut watcher = RecommendedWatcher::new(
        move |event: notify::Result<notify::Event>| {
            if event.is_ok_and(|event| changes(&event.kind)) {
                let _ = tx.unbounded_send(());
            }
        },
        notify::Config::default(),
    )?;
    watcher.watch(dir, RecursiveMode::NonRecursive)?;
    Ok((watcher, rx))
}

fn changes(kind: &notify::EventKind) -> bool {
    use notify::event::{AccessKind, AccessMode, EventKind, ModifyKind};
    match kind {
        EventKind::Create(_) | EventKind::Remove(_) => true,
        EventKind::Modify(ModifyKind::Data(_) | ModifyKind::Name(_) | ModifyKind::Any) => true,
        EventKind::Access(AccessKind::Close(AccessMode::Write)) => true,
        _ => false,
    }
}
