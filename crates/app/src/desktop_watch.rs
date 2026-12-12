//! Keeps the theme in step with the desktop while the app runs.
//!
//! Two event sources, no polling: inotify on Omarchy's current-theme folder (a theme switch
//! swaps the `theme` link there; editing a theme writes inside it), and Hyprland's event socket,
//! which announces `configreloaded` once new values such as the rounding are in effect.

use std::{
    io::{BufRead, BufReader},
    os::unix::net::UnixStream,
    path::{Path, PathBuf},
    thread,
    time::Duration,
};

use futures::{StreamExt, channel::mpsc::UnboundedSender};
use gpui::{App, AppContext};
use notify::{RecommendedWatcher, RecursiveMode, Watcher};

use crate::theme::Theme;

/// A theme switch rewrites a dozen files at once; one reload after the burst is enough.
const SETTLE: Duration = Duration::from_millis(250);

pub fn start(cx: &mut App) {
    let (tx, mut rx) = futures::channel::mpsc::unbounded::<()>();
    follow_hyprland(tx.clone());
    let theme_dir = toca_core::theme::current_theme_dir();
    let mut watchers = watch_theme(&theme_dir, tx.clone());

    cx.spawn(async move |cx| {
        while rx.next().await.is_some() {
            cx.background_executor().timer(SETTLE).await;
            while rx.try_recv().is_ok() {}
            // The `theme` link may point somewhere new now, and Omarchy may have been installed
            // since start: watch whatever exists this time.
            watchers = watch_theme(&theme_dir, tx.clone());
            let theme = cx.background_spawn(async { Theme::from_desktop() }).await;
            cx.update(|cx| {
                cx.set_global(theme);
                cx.refresh_windows();
            });
        }
        drop(watchers);
    })
    .detach();
}

/// Watches the theme folder's parent (where the link is swapped) and the theme folder itself
/// (where colors are edited). Without Omarchy, the nearest folder that exists is watched
/// instead, so installing it later is noticed without a restart.
fn watch_theme(theme_dir: &Path, tx: UnboundedSender<()>) -> Vec<RecommendedWatcher> {
    let mut targets: Vec<PathBuf> = Vec::new();
    if theme_dir.is_dir() {
        targets.push(theme_dir.to_path_buf());
    }
    if let Some(parent) = theme_dir.parent().and_then(nearest_existing) {
        targets.push(parent);
    }
    targets
        .into_iter()
        .filter_map(|target| {
            let tx = tx.clone();
            let mut watcher = notify::recommended_watcher(move |event: notify::Result<notify::Event>| {
                if event.is_ok_and(|e| !e.kind.is_access()) {
                    let _ = tx.unbounded_send(());
                }
            })
            .ok()?;
            watcher.watch(&target, RecursiveMode::NonRecursive).ok()?;
            Some(watcher)
        })
        .collect()
}

fn nearest_existing(path: &Path) -> Option<PathBuf> {
    path.ancestors().find(|p| p.is_dir()).map(Path::to_path_buf)
}

/// Reads Hyprland's event socket on its own thread. If the socket drops (Hyprland restarted),
/// it reconnects and asks again, since values may have changed while it was away.
fn follow_hyprland(tx: UnboundedSender<()>) {
    let Some(socket) = hyprland_event_socket() else { return };
    thread::spawn(move || {
        let mut delay = Duration::from_millis(500);
        loop {
            if let Ok(stream) = UnixStream::connect(&socket) {
                delay = Duration::from_millis(500);
                if tx.unbounded_send(()).is_err() {
                    return;
                }
                for line in BufReader::new(stream).lines() {
                    let Ok(line) = line else { break };
                    if line.starts_with("configreloaded>>") && tx.unbounded_send(()).is_err() {
                        return;
                    }
                }
            }
            thread::sleep(delay);
            delay = (delay * 2).min(Duration::from_secs(10));
        }
    });
}

fn hyprland_event_socket() -> Option<PathBuf> {
    let signature = std::env::var_os("HYPRLAND_INSTANCE_SIGNATURE")?;
    let runtime = std::env::var_os("XDG_RUNTIME_DIR")?;
    Some(PathBuf::from(runtime).join("hypr").join(signature).join(".socket2.sock"))
}
