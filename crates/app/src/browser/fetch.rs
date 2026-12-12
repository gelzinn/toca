//! A file in a cloud account brought down before it's handed to its program, with how far
//! that's got in the status bar: otherwise the program sits waiting on the service, with
//! nothing to show that anything is happening.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use toca_core::cloud;

use super::*;

/// How often the status bar shows how far a download has got.
const TICK: Duration = Duration::from_millis(120);

pub(super) struct Fetch {
    path: PathBuf,
    name: String,
    /// The account's name in the sidebar ("Google Drive").
    service: String,
    /// The bytes to bring down, or 0 when the file's size isn't known.
    total: u64,
    done: Arc<AtomicU64>,
    stop: Arc<AtomicBool>,
    _tick: Task<()>,
}

impl Browser {
    /// Brings `entry`, a file in a cloud account, down into rclone's cache, and opens it in its
    /// program once it's here. Another file asked for meanwhile takes its place.
    pub(super) fn fetch_and_open(&mut self, entry: Entry, cx: &mut Context<Self>) {
        if self.fetching.as_ref().is_some_and(|fetch| fetch.path == entry.path) {
            return;
        }
        if let Some(fetch) = self.fetching.take() {
            fetch.stop.store(true, Ordering::Relaxed);
        }
        let mime = self.thumbs.read(cx).mime_for(&entry.name).map(str::to_string);
        let played = mime.is_some_and(|mime| mime.starts_with("video/") || mime.starts_with("audio/"));
        let parts = cloud::parts_to_fetch(entry.size, played);
        let total = if entry.size == 0 { 0 } else { parts.iter().map(|part| part.end - part.start).sum() };
        let service = cloud::holding(&entry.path)
            .and_then(|(_, point)| point.file_name().map(|name| name.to_string_lossy().into_owned()))
            .unwrap_or_else(|| "the cloud".to_string());
        let (done, stop) = (Arc::new(AtomicU64::new(0)), Arc::new(AtomicBool::new(false)));
        let (path, counted, stopped) = (entry.path.clone(), done.clone(), stop.clone());
        let work = cx.background_spawn(async move { cloud::fetch(&path, &parts, &counted, &stopped) });
        let path = entry.path.clone();
        cx.spawn(async move |this, cx| {
            let fetched = work.await;
            this.update(cx, |this, cx| this.fetched(&path, fetched, cx)).ok();
        })
        .detach();
        let tick = cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(TICK).await;
                let going = this.update(cx, |this, cx| {
                    cx.notify();
                    this.fetching.is_some()
                });
                if !going.unwrap_or(false) {
                    break;
                }
            }
        });
        self.fetching = Some(Fetch { path: entry.path, name: entry.name, service, total, done, stop, _tick: tick });
        cx.notify();
    }

    /// Opens the file at `path` once it's down, or says why it isn't.
    fn fetched(&mut self, path: &Path, fetched: std::io::Result<bool>, cx: &mut Context<Self>) {
        // A download stopped for another one leaves that one going.
        let Some(fetch) = self.fetching.take_if(|fetch| fetch.path == path) else { return };
        let (name, service) = (fetch.name, fetch.service);
        match fetched {
            Ok(true) => {
                if let Err(error) = launch::open(path) {
                    self.flash(format!("Couldn't open {name}: {error}"), cx);
                }
            }
            Ok(false) => self.flash(format!("Stopped downloading {name}"), cx),
            Err(error) => self.flash(format!("Couldn't download {name} from {service}: {error}"), cx),
        }
        cx.notify();
    }

    /// The status bar's line for a download going on, and how far it's got.
    pub(super) fn fetch_line(&self) -> Option<(String, f32)> {
        let fetch = self.fetching.as_ref()?;
        let done = fetch.done.load(Ordering::Relaxed);
        let what = format!("Downloading {} from {}", fetch.name, fetch.service);
        Some(match fetch.total {
            0 => (format!("{what}: {}", fmt::size(done)), 0.),
            total => {
                let line = format!("{what}: {} of {}", fmt::size(done), fmt::size(total));
                (line, (done as f64 / total as f64).min(1.) as f32)
            }
        })
    }

    /// Whether a download is going on of a file whose size isn't known, so how far it's got
    /// can't be shown.
    pub(super) fn fetching_unsized(&self) -> bool {
        self.fetching.as_ref().is_some_and(|fetch| fetch.total == 0)
    }

    /// Stops what the status bar shows going: a download, or else a copy.
    pub(super) fn stop_job(&mut self, cx: &mut Context<Self>) {
        match &self.fetching {
            Some(fetch) => fetch.stop.store(true, Ordering::Relaxed),
            None => self.ops.update(cx, |ops, _| ops.stop()),
        }
    }
}
