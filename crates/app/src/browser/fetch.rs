//! A file in a cloud account brought down before it's handed to its program, with how far
//! that's got in the status bar: otherwise the program sits waiting on the service, with
//! nothing to show that anything is happening.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use toca_core::cloud;

use super::*;
use crate::activity::{self, Activity};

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
                    this.publish_fetch(cx);
                    cx.notify();
                    this.fetching.is_some()
                });
                if !going.unwrap_or(false) {
                    break;
                }
            }
        });
        self.fetching = Some(Fetch { path: entry.path, name: entry.name, service, total, done, stop, _tick: tick });
        self.publish_fetch(cx);
        cx.notify();
    }

    /// The sidebar's entry for this tab's download.
    pub(super) fn fetch_key(&self, cx: &Context<Self>) -> String {
        format!("fetch:{}", cx.entity_id())
    }

    /// Tells the sidebar how far this tab's download has got, or that it's over.
    fn publish_fetch(&self, cx: &mut Context<Self>) {
        let key = self.fetch_key(cx);
        let Some(fetch) = &self.fetching else { return activity::end(&key, cx) };
        let stop = fetch.stop.clone();
        let activity = Activity {
            done: fetch.done.load(Ordering::Relaxed),
            total: fetch.total,
            stop: Some(std::rc::Rc::new(move |_: &mut App| stop.store(true, Ordering::Relaxed))),
            ..Activity::new(format!("Downloading {} from {}", fetch.name, fetch.service))
        };
        activity::set(&key, activity, cx);
    }

    /// Opens the file at `path` once it's down, or says why it isn't.
    fn fetched(&mut self, path: &Path, fetched: std::io::Result<bool>, cx: &mut Context<Self>) {
        // A download stopped for another one leaves that one going.
        let Some(fetch) = self.fetching.take_if(|fetch| fetch.path == path) else { return };
        self.publish_fetch(cx);
        let (name, service) = (fetch.name, fetch.service);
        match fetched {
            Ok(true) => {
                if std::fs::metadata(path).is_ok_and(|meta| meta.len() == 0) {
                    return self.copy_document(path.to_path_buf(), name, service, cx);
                }
                if let Err(error) = self.open_file(path) {
                    self.flash(format!("Couldn't open {name}: {error}"), cx);
                }
            }
            Ok(false) => self.flash(format!("Stopped downloading {name}"), cx),
            Err(error) => self.flash(format!("Couldn't download {name} from {service}: {error}"), cx),
        }
        cx.notify();
    }

    /// Keeps a copy of `entry`, a file in a cloud account, in the Downloads folder, under a
    /// name of its own there. A Google document, which the mount gives as an empty file, is
    /// brought down by rclone, made into a file on the way.
    pub(super) fn download(&mut self, entry: Entry, cx: &mut Context<Self>) {
        let downloads = places::downloads();
        if entry.size > 0 {
            return self.transfer(Mode::Copy, vec![entry.path], downloads, cx);
        }
        let name = entry.name.clone();
        let path = entry.path.clone();
        let work = cx.background_spawn(async move {
            if !cloud::in_drive_account(&entry.path) {
                return None;
            }
            let to = ops::free_name(&downloads, &entry.name);
            Some(cloud::copy_document_to(&entry.path, &to).map(|copied| copied.then_some(to)))
        });
        self.flash(format!("Downloading {name}…"), cx);
        let key = format!("document:{}", path.display());
        activity::set(&key, Activity::new(format!("Downloading {name}")), cx);
        cx.spawn(async move |this, cx| {
            let copied = work.await;
            let _ = cx.update(|cx| activity::end(&key, cx));
            this.update(cx, |this, cx| match copied {
                // An empty file in another account is copied as any file is.
                None => this.transfer(Mode::Copy, vec![path], places::downloads(), cx),
                Some(Ok(Some(to))) => {
                    let kept = to.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or(name);
                    this.flash(format!("Downloaded {kept} to Downloads"), cx);
                }
                Some(Ok(None)) => this.flash(format!("{name} is empty in Google Drive too"), cx),
                Some(Err(error)) => this.flash(format!("Couldn't download {name}: {error}"), cx),
            })
            .ok();
        })
        .detach();
    }

    /// Opens the page of the file at `path`, in a Google Drive account, on Drive's site, where
    /// it shows without being brought down.
    pub(super) fn open_on_site(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        let name = path.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
        self.flash(format!("Finding {name} in Google Drive…"), cx);
        let work = cx.background_spawn(async move { cloud::site_page(&path) });
        cx.spawn(async move |this, cx| {
            let page = work.await;
            this.update(cx, |this, cx| match page {
                Ok(Some(page)) => match launch::open_link(&page) {
                    Ok(()) => this.flash(format!("Opened {name} in Google Drive"), cx),
                    Err(error) => this.flash(format!("Couldn't open the browser: {error}"), cx),
                },
                Ok(None) => this.flash(format!("{name} isn't in a Google Drive account"), cx),
                Err(error) => this.flash(format!("Couldn't find {name} in Google Drive: {error}"), cx),
            })
            .ok();
        })
        .detach();
    }

    /// A file that came down empty: Google's own documents, Docs, Sheets and Slides, have no
    /// size until Drive makes them into files, and rclone's mount may give them as empty ones.
    /// One is brought down whole by rclone and opened from the copy; a file that's empty in the
    /// account too opens as it is.
    fn copy_document(&mut self, path: PathBuf, name: String, service: String, cx: &mut Context<Self>) {
        self.flash(format!("Bringing down {name} from {service}…"), cx);
        let copying = path.clone();
        let work = cx.background_spawn(async move { cloud::copy_document(&copying) });
        let key = format!("document:{}", path.display());
        activity::set(&key, Activity::new(format!("Bringing down {name} from {service}")), cx);
        cx.spawn(async move |this, cx| {
            let copied = work.await;
            let _ = cx.update(|cx| activity::end(&key, cx));
            this.update(cx, |this, cx| {
                let said = match copied {
                    Ok(Some(copy)) => match this.open_file(&copy) {
                        Ok(()) => {
                            format!("Opened a copy of {name} from {service}: changes to it stay on this computer")
                        }
                        Err(error) => format!("Couldn't open {name}: {error}"),
                    },
                    Ok(None) => match this.open_file(&path) {
                        Ok(()) => return,
                        Err(error) => format!("Couldn't open {name}: {error}"),
                    },
                    Err(error) => format!("Couldn't bring down {name} from {service}: {error}"),
                };
                this.flash(said, cx);
            })
            .ok();
        })
        .detach();
    }

    /// The status bar's line for a download going on, and how far it's got, when the file's
    /// size is known.
    pub(super) fn fetch_line(&self) -> Option<(String, Option<f32>)> {
        let fetch = self.fetching.as_ref()?;
        let done = fetch.done.load(Ordering::Relaxed);
        let what = format!("Downloading {} from {}", fetch.name, fetch.service);
        Some(match fetch.total {
            0 => (format!("{what}: {}", fmt::size(done)), None),
            total => {
                let line = format!("{what}: {} of {}", fmt::size(done), fmt::size(total));
                (line, Some((done as f64 / total as f64).min(1.) as f32))
            }
        })
    }

    /// Stops what the status bar shows going: a download, or else a copy.
    pub(super) fn stop_job(&mut self, cx: &mut Context<Self>) {
        match &self.fetching {
            Some(fetch) => fetch.stop.store(true, Ordering::Relaxed),
            None => self.ops.update(cx, |ops, _| ops.stop()),
        }
    }
}
