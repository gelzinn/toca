//! The bookmarks changing, from toca or from another file manager or file chooser: the sidebar
//! follows GTK's bookmarks file, and toca's list of what it hides, from any of its windows.

use std::time::Duration;

use futures::StreamExt;
use gpui::{App, BorrowAppContext, Global};
use notify::{RecommendedWatcher, RecursiveMode, Watcher};
use toca_core::{places, sidebar};

/// Bumped whenever either file changes; the sidebar observes it.
#[derive(Default)]
pub struct Bookmarks {
    pub generation: u64,
}

impl Global for Bookmarks {}

/// A save writes beside the file and renames it over; one refresh covers both.
const SETTLE: Duration = Duration::from_millis(100);

pub fn start(cx: &mut App) {
    cx.set_global(Bookmarks::default());
    let files = [places::bookmarks_file(), sidebar::file()];
    let (tx, mut rx) = futures::channel::mpsc::unbounded::<()>();
    let followed = files.clone();
    let watcher = RecommendedWatcher::new(
        move |event: notify::Result<notify::Event>| {
            let touches = event.is_ok_and(|event| {
                event.paths.iter().any(|path| followed.iter().any(|file| file.starts_with(path) || path == file))
            });
            if touches {
                let _ = tx.unbounded_send(());
            }
        },
        notify::Config::default(),
    );
    let mut watcher = match watcher {
        Ok(watcher) => watcher,
        Err(error) => return log::warn!("not following the bookmarks: {error}"),
    };
    // The folders are watched rather than the files, which a save replaces; without a folder
    // yet, the one it would be made in.
    for file in &files {
        let Some(watched) = file.ancestors().skip(1).find(|dir| dir.is_dir()) else { continue };
        if let Err(error) = watcher.watch(watched, RecursiveMode::NonRecursive) {
            log::warn!("not following {}: {error}", file.display());
        }
    }
    cx.spawn(async move |cx| {
        let _watcher = watcher;
        while rx.next().await.is_some() {
            cx.background_executor().timer(SETTLE).await;
            while rx.try_recv().is_ok() {}
            cx.update(|cx| cx.update_global::<Bookmarks, _>(|bookmarks, _| bookmarks.generation += 1));
        }
    })
    .detach();
}
