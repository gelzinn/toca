//! Thumbnails for the window: looked up or made off the UI thread, and kept in memory only for
//! what was on screen recently.

use std::{
    collections::{HashMap, HashSet},
    io,
    path::PathBuf,
    sync::Arc,
    time::UNIX_EPOCH,
};

use gpui::{App, AppContext, Context, Entity, Global, RenderImage};
use toca_core::{
    listing::Entry,
    mime::MimeDb,
    thumbnails::{self, Size, Source, Thumbnailers},
};

/// Thumbnails being made at once. Thumbnailers are whole processes (ffmpeg for a video), and
/// scrolling past a folder of photos shouldn't start a hundred of them.
const WORKERS: usize = 3;

/// Decoded thumbnails kept, by size: about 20 MB of small ones for the list, and a few large
/// ones for the preview.
fn capacity(size: Size) -> usize {
    match size {
        Size::Normal => 300,
        Size::Large => 40,
        Size::XLarge => 12,
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct Key {
    path: PathBuf,
    mtime: u64,
    size: Size,
}

struct Request {
    key: Key,
    file_size: u64,
    mime: Option<String>,
}

/// What every worker needs, loaded once.
pub struct Shared {
    pub mime: MimeDb,
    thumbnailers: Thumbnailers,
    root: PathBuf,
}

pub struct Thumbs {
    shared: Arc<Shared>,
    ready: HashMap<Key, (Arc<RenderImage>, u64)>,
    /// Bumped on every use, to find the least recently used thumbnail to let go of.
    clock: u64,
    /// Newest last: the rows on screen now asked last, so they're made first.
    pending: Vec<Request>,
    queued: HashSet<Key>,
    failed: HashSet<Key>,
    running: usize,
}

pub struct ThumbStore(pub Entity<Thumbs>);

impl Global for ThumbStore {}

pub fn init(cx: &mut App) {
    let shared =
        Arc::new(Shared { mime: MimeDb::load(), thumbnailers: Thumbnailers::load(), root: thumbnails::cache_root() });
    let thumbs = cx.new(|_| Thumbs {
        shared,
        ready: HashMap::new(),
        clock: 0,
        pending: Vec::new(),
        queued: HashSet::new(),
        failed: HashSet::new(),
        running: 0,
    });
    cx.set_global(ThumbStore(thumbs));
}

impl Thumbs {
    pub fn mime_for(&self, name: &str) -> Option<&str> {
        self.shared.mime.for_name(name)
    }

    /// The file types and thumbnailers, for work that runs without the store at hand.
    pub fn shared(&self) -> Arc<Shared> {
        self.shared.clone()
    }

    /// Whether a thumbnail can be made for this entry at all, so the caller knows whether to
    /// ask for one rather than show its icon.
    pub fn can_thumbnail(&self, entry: &Entry) -> bool {
        !entry.is_dir() && entry.size > 0 && self.shared.thumbnailers.handles(self.mime_for(&entry.name))
    }

    /// Whether making the thumbnail of `entry` at `size` failed.
    pub fn has_failed(&self, entry: &Entry, size: Size) -> bool {
        let Some(mtime) = entry.modified.and_then(|modified| modified.duration_since(UNIX_EPOCH).ok()) else {
            return false;
        };
        self.failed.contains(&Key { path: entry.path.clone(), mtime: mtime.as_secs(), size })
    }

    /// The thumbnail if it's ready; otherwise it's asked for, and observers are notified once
    /// it is. Cheap enough to call from render: no disk is touched here.
    pub fn get(&mut self, entry: &Entry, size: Size, cx: &mut Context<Self>) -> Option<Arc<RenderImage>> {
        let mtime = entry.modified?.duration_since(UNIX_EPOCH).ok()?.as_secs();
        let key = Key { path: entry.path.clone(), mtime, size };
        self.clock += 1;
        if let Some((image, used)) = self.ready.get_mut(&key) {
            *used = self.clock;
            return Some(image.clone());
        }
        if self.failed.contains(&key) || !self.can_thumbnail(entry) {
            return None;
        }
        if self.queued.insert(key.clone()) {
            let mime = self.mime_for(&entry.name).map(str::to_string);
            self.pending.push(Request { key, file_size: entry.size, mime });
            self.pump(cx);
        } else if let Some(at) = self.pending.iter().position(|r| r.key == key) {
            // Asked again: still wanted, so it moves to the front of the line.
            let request = self.pending.remove(at);
            self.pending.push(request);
        }
        None
    }

    /// Drops the requests not started yet, as when the view moves to another folder: they
    /// were for rows no longer on screen.
    pub fn forget_pending(&mut self) {
        for request in self.pending.drain(..) {
            self.queued.remove(&request.key);
        }
    }

    fn pump(&mut self, cx: &mut Context<Self>) {
        while self.running < WORKERS
            && let Some(request) = self.pending.pop()
        {
            self.running += 1;
            let shared = self.shared.clone();
            let key = request.key.clone();
            let work = cx.background_spawn(async move { produce(&shared, &request) });
            cx.spawn(async move |this, cx| {
                let result = work.await;
                this.update(cx, |this, cx| this.finish(key, result, cx)).ok();
            })
            .detach();
        }
    }

    fn finish(&mut self, key: Key, result: io::Result<image::RgbaImage>, cx: &mut Context<Self>) {
        self.running -= 1;
        self.queued.remove(&key);
        match result {
            Ok(pixels) => {
                let image = Arc::new(RenderImage::new(vec![image::Frame::new(pixels)]));
                let size = key.size;
                self.ready.insert(key, (image, self.clock));
                self.evict(size, cx);
            }
            Err(error) => {
                log::debug!("no thumbnail for {}: {error}", key.path.display());
                self.failed.insert(key);
            }
        }
        cx.notify();
        self.pump(cx);
    }

    /// Lets go of the least recently shown thumbnails of `size` beyond its capacity, on the
    /// GPU as well: an image the window drew stays in its texture atlas until dropped there.
    fn evict(&mut self, size: Size, cx: &mut Context<Self>) {
        loop {
            let of_size: Vec<(&Key, u64)> =
                self.ready.iter().filter(|(k, _)| k.size == size).map(|(k, (_, used))| (k, *used)).collect();
            if of_size.len() <= capacity(size) {
                return;
            }
            let Some(oldest) = of_size.into_iter().min_by_key(|(_, used)| *used).map(|(k, _)| k.clone()) else {
                return;
            };
            if let Some((image, _)) = self.ready.remove(&oldest) {
                cx.drop_image(image, None);
            }
        }
    }
}

/// The thumbnail's pixels: from the shared cache if a current one is there, made otherwise.
fn produce(shared: &Shared, request: &Request) -> io::Result<image::RgbaImage> {
    let source = Source {
        path: &request.key.path,
        mtime: request.key.mtime,
        size: request.file_size,
        mime: request.mime.as_deref(),
    };
    let size = request.key.size;
    let path = match thumbnails::lookup(&shared.root, source, size) {
        Some(path) => path,
        None if thumbnails::failed(&shared.root, source) => {
            return Err(io::Error::other("failed before"));
        }
        None => thumbnails::generate(&shared.root, source, size, &shared.thumbnailers)?,
    };
    thumbnails::load_bgra(&path)
}
