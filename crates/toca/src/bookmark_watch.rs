//! The bookmarks changing, from toca or from another file manager or file chooser: the sidebar
//! follows GTK's bookmarks file.

use std::time::Duration;

use futures::StreamExt;
use gpui::{App, BorrowAppContext, Global};
use notify::{RecommendedWatcher, RecursiveMode, Watcher};
use toca_core::places;

/// Bumped whenever the bookmarks file changes; the sidebar observes it.
#[derive(Default)]
pub struct Bookmarks {
    pub generation: u64,
}

impl Global for Bookmarks {}

/// A save writes beside the file and renames it over; one refresh covers both.
const SETTLE: Duration = Duration::from_millis(100);

pub fn start(cx: &mut App) {
    cx.set_global(Bookmarks::default());
    let file = places::bookmarks_file();
    // The folder is watched rather than the file, which a save replaces; without the folder
    // yet, the one it would be made in.
    let Some(watched) = file.ancestors().skip(1).find(|dir| dir.is_dir()).map(|dir| dir.to_path_buf()) else {
        return;
    };
    let (tx, mut rx) = futures::channel::mpsc::unbounded::<()>();
    let watcher = RecommendedWatcher::new(
        move |event: notify::Result<notify::Event>| {
            let touches = event.is_ok_and(|event| {
                event.paths.iter().any(|path| file.starts_with(path) || path == &file)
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
    if let Err(error) = watcher.watch(&watched, RecursiveMode::NonRecursive) {
        return log::warn!("not following the bookmarks: {error}");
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
