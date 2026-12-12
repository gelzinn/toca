//! Following one file that may not be there yet, as rclone's config: its folder is watched,
//! and only a change to the file counts, not a program reading it.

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

fn changes(kind: &notify::EventKind) -> bool {
    use notify::event::{AccessKind, AccessMode, EventKind, ModifyKind};
    match kind {
        EventKind::Create(_) | EventKind::Remove(_) => true,
        EventKind::Modify(ModifyKind::Data(_) | ModifyKind::Name(_) | ModifyKind::Any) => true,
        EventKind::Access(AccessKind::Close(AccessMode::Write)) => true,
        _ => false,
    }
}
