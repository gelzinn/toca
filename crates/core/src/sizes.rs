//! What folders hold. Folders are counted in parallel, every folder below one at once, and
//! what each held is remembered between visits and between runs: a folder shows its last
//! known size the moment it's listed, while a fresh count runs to confirm it.

use std::{
    collections::HashMap,
    fs,
    os::unix::{ffi::OsStrExt, fs::MetadataExt},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, MutexGuard, OnceLock, PoisonError,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::{SystemTime, UNIX_EPOCH},
};

use rayon::prelude::*;

use crate::{
    cloud::{self, Said},
    mounts, store,
};

/// How long the sizes counted in a cloud account are taken as they are, without listing the
/// account again: a listing asks the service for every file below the folder.
const CLOUD_FRESH: u64 = 5 * 60;

/// How far below a counted folder the totals of every folder inside are kept too, so opening
/// one of them, or one inside that, shows its folders' sizes without waiting.
const DEPTH: usize = 2;

/// Deeper than [`DEPTH`], a folder's total is kept when it holds this many entries or more:
/// those are the ones slow to count again, and few enough to keep all the way down.
const BIG: u64 = 1_000;

/// How many entries of each folder on a spinning disk are read before the next folder's turn,
/// so the small ones are all in before the large ones are counted whole.
const FIRST_LOOK: u64 = 5_000;

/// The most folders remembered; the least recently counted go first.
const KEEP: usize = 100_000;

/// What takes the total of each folder worth remembering as soon as it's counted.
type Keep<'a> = dyn Fn(&Path, u64) + Sync + 'a;

/// Counts a folder: the sizes of the files in it and in every folder below it. Links aren't
/// followed and other drives mounted inside aren't entered, so `/` doesn't count `/proc` or a
/// backup disk. What can't be read is left out, and a folder gone meanwhile holds nothing.
///
/// `keep` gets the total of the folder, of every folder down to [`DEPTH`] levels below it, and
/// of every folder deeper holding [`BIG`] entries or more, each as soon as it's counted, so what
/// was counted isn't lost when the count stops midway. `None` when `stop` is set midway, as
/// when the folder is no longer on screen, or once more than `limit` entries have been read.
///
/// The folders below are read in parallel on the current rayon pool.
fn count(folder: &Path, stop: &AtomicBool, limit: u64, keep: &Keep<'_>) -> Option<u64> {
    let Ok(metadata) = fs::symlink_metadata(folder) else { return Some(0) };
    let walk = Walk { device: metadata.dev(), stop, limit, read: AtomicU64::new(0), keep };
    walk.walk(folder, 0).map(|tally| tally.bytes)
}

#[derive(Clone, Copy, Default)]
struct Tally {
    bytes: u64,
    entries: u64,
}

impl std::ops::Add for Tally {
    type Output = Tally;

    fn add(self, other: Tally) -> Tally {
        Tally { bytes: self.bytes + other.bytes, entries: self.entries + other.entries }
    }
}

/// One folder's count, as it goes down the folders inside.
struct Walk<'a> {
    device: u64,
    stop: &'a AtomicBool,
    limit: u64,
    /// The entries read so far, to give up past `limit`.
    read: AtomicU64,
    keep: &'a Keep<'a>,
}

impl Walk<'_> {
    fn walk(&self, folder: &Path, depth: usize) -> Option<Tally> {
        let (own, folders) = self.read(folder)?;
        let below = folders
            .par_iter()
            .map(|inner| self.walk(inner, depth + 1))
            .try_reduce(Tally::default, |one, other| Some(one + other))?;
        let tally = own + below;
        if depth <= DEPTH || tally.entries >= BIG {
            (self.keep)(folder, tally.bytes);
        }
        Some(tally)
    }

    /// The sizes of a folder's own files, and the folders in it on the same drive. The listing
    /// says which entries are folders, so only files and folders are looked up, and the folder
    /// is read to the end and closed before any folder in it is opened, which keeps one folder
    /// open per thread however deep the tree goes.
    fn read(&self, folder: &Path) -> Option<(Tally, Vec<PathBuf>)> {
        if self.stop.load(Ordering::Relaxed) {
            return None;
        }
        let mut tally = Tally::default();
        let mut folders = Vec::new();
        let Ok(entries) = fs::read_dir(folder) else { return Some((tally, folders)) };
        for entry in entries.flatten() {
            tally.entries += 1;
            let Ok(kind) = entry.file_type() else { continue };
            if kind.is_dir() {
                if entry.metadata().is_ok_and(|metadata| metadata.dev() == self.device) {
                    folders.push(entry.path());
                }
            } else if kind.is_file()
                && let Ok(metadata) = entry.metadata()
            {
                tally.bytes += metadata.len();
            }
        }
        if self.read.fetch_add(tally.entries, Ordering::Relaxed) + tally.entries > self.limit {
            return None;
        }
        Some((tally, folders))
    }
}

/// Counts `folders` one at a time, handing each total to `done`, but first only up to `limit`
/// entries of each: the small ones are all counted then, and only after them the large ones,
/// in full. For a spinning disk, which reads one folder at a time.
fn small_first(
    folders: Vec<PathBuf>,
    stop: &AtomicBool,
    limit: u64,
    keep: &Keep<'_>,
    done: &(dyn Fn(PathBuf, u64) + Sync),
) {
    let mut large = Vec::new();
    for folder in folders {
        match count(&folder, stop, limit, keep) {
            Some(total) => done(folder, total),
            None if stop.load(Ordering::Relaxed) => return,
            None => large.push(folder),
        }
    }
    for folder in large {
        let Some(total) = count(&folder, stop, u64::MAX, keep) else { return };
        done(folder, total);
    }
}

/// Counts `folders` in the background, remembers what each holds, and hands each total to
/// `done` as soon as that folder is counted, so small folders don't wait for a large one.
/// Setting `stop` ends the counts midway, and nothing more is handed over; what was counted
/// below them by then stays remembered.
pub fn spawn(folders: Vec<PathBuf>, stop: Arc<AtomicBool>, done: impl Fn(PathBuf, u64) + Send + Sync + 'static) {
    let done = Arc::new(done);
    pools().fast.spawn(move || {
        let (spinning, other): (Vec<_>, Vec<_>) = folders.into_iter().partition(|folder| spins(folder));
        if !spinning.is_empty() {
            let (stop, done) = (stop.clone(), done.clone());
            pools().spinning.spawn(move || small_first(spinning, &stop, FIRST_LOOK, &remember, &*done));
        }
        other.par_iter().for_each(|folder| {
            if let Some(total) = count(folder, &stop, u64::MAX, &remember) {
                done(folder.clone(), total);
            }
        });
    });
}

/// Counts what the folders inside `folder`, in a cloud account, hold, with one listing of every
/// file below it that rclone asks the service for: a walk through the mount would ask it once
/// for each folder. A few folders, as when one has just arrived, are listed each on its own
/// rather than all of `folder`. Hands each of `wanted` its total once its listing is whole, or
/// nothing when the listing failed, and remembers those of every folder down to [`DEPTH`]
/// levels below. Setting `stop` ends the listing, and nothing more is handed over.
pub fn spawn_cloud(
    folder: PathBuf,
    wanted: Vec<PathBuf>,
    stop: Arc<AtomicBool>,
    done: impl Fn(PathBuf, Option<u64>) + Send + 'static,
) {
    let counting = move || {
        if wanted.len() <= FEW_IN_CLOUD {
            for path in wanted {
                let totals = list_cloud(&path, DEPTH, &stop);
                if stop.load(Ordering::Relaxed) {
                    return;
                }
                done(path.clone(), totals.map(|totals| keep_cloud(&path, &totals)));
            }
            return;
        }
        let totals = list_cloud(&folder, DEPTH + 1, &stop);
        if stop.load(Ordering::Relaxed) {
            return;
        }
        let Some(totals) = totals else {
            return wanted.into_iter().for_each(|path| done(path, None));
        };
        keep_cloud(&folder, &totals);
        let counted = now();
        for path in wanted {
            let inside = path.strip_prefix(&folder).ok();
            let size = inside.and_then(|inside| totals.folders.get(inside)).copied().unwrap_or(0);
            // One made meanwhile isn't in the listing, and holds nothing yet.
            remembered().put(path.clone(), size, counted);
            done(path, Some(size));
        }
    };
    let _ = std::thread::Builder::new().name("toca-cloud-sizes".into()).spawn(counting);
}

/// Up to how many folders in a cloud account are listed each on its own.
const FEW_IN_CLOUD: usize = 3;

/// Lists everything below `folder` in its cloud account and adds it up, keeping the folders down
/// to `depth` levels below. Nothing when the listing fails or is stopped.
fn list_cloud(folder: &Path, depth: usize, stop: &AtomicBool) -> Option<Totals> {
    let remote = cloud::remote_of(folder)?;
    let mut totals = Totals { depth, ..Totals::default() };
    let mut command = cloud::rclone(["lsjson", remote.as_str(), "-R", "--fast-list", "--no-mimetype", "--no-modtime"]);
    let ran = cloud::watched(&mut command, stop, |said| {
        if let Said::Out(line) = said {
            totals.add(line);
        }
    });
    ran.is_ok_and(|ran| ran.status.success()).then_some(totals)
}

/// Remembers what a listing of `folder` added up to, it and the folders below it: its total.
fn keep_cloud(folder: &Path, totals: &Totals) -> u64 {
    let counted = now();
    let mut cache = remembered();
    cache.put(folder.to_path_buf(), totals.all, counted);
    for (inside, size) in &totals.folders {
        cache.put(folder.join(inside), *size, counted);
    }
    totals.all
}

/// What a listing of a cloud folder adds up to: all of it, and each folder down to `depth`
/// levels below, by its path from the top of the listing.
#[derive(Debug, Default)]
struct Totals {
    depth: usize,
    all: u64,
    folders: HashMap<PathBuf, u64>,
}

impl Totals {
    /// Adds a line of `rclone lsjson`, which lists one file or folder a line, with its path from
    /// the top. A folder holding no files is kept too, as holding nothing.
    fn add(&mut self, line: &str) {
        #[derive(serde::Deserialize)]
        struct Listed {
            #[serde(rename = "Path")]
            path: String,
            #[serde(rename = "Size")]
            size: i64,
            #[serde(rename = "IsDir", default)]
            is_dir: bool,
        }
        let Ok(listed) = serde_json::from_str::<Listed>(line.trim().trim_end_matches(',')) else { return };
        // Google documents have no size of their own, and list as -1, as folders do.
        let size = if listed.is_dir { 0 } else { u64::try_from(listed.size).unwrap_or(0) };
        self.all += size;
        let mut inside = PathBuf::new();
        let folders = listed.path.split('/').count() - usize::from(!listed.is_dir);
        for part in listed.path.split('/').take(folders.min(self.depth)) {
            inside.push(part);
            *self.folders.entry(inside.clone()).or_default() += size;
        }
    }
}

struct Pools {
    /// A thread a core, below the window in priority, for drives that read anywhere at once.
    fast: rayon::ThreadPool,
    /// One thread for spinning disks, where readers in parallel would only make the head jump
    /// between them.
    spinning: rayon::ThreadPool,
}

fn pools() -> &'static Pools {
    static POOLS: OnceLock<Pools> = OnceLock::new();
    POOLS.get_or_init(|| {
        let cores = std::thread::available_parallelism().map_or(4, |n| n.get()).min(16);
        Pools { fast: pool(cores, "toca-sizes"), spinning: pool(1, "toca-sizes-disk") }
    })
}

fn pool(threads: usize, name: &'static str) -> rayon::ThreadPool {
    rayon::ThreadPoolBuilder::new()
        .num_threads(threads)
        .thread_name(move |_| name.to_string())
        // A thread waiting on folders below may take on others meanwhile, nesting the walks.
        .stack_size(8 << 20)
        // On Linux the nice value is a thread's own: this one yields to the window.
        .start_handler(|_| {
            let _ = rustix::process::setpriority_process(None, 10);
        })
        .build()
        .expect("threads for counting folders")
}

/// Whether a folder is on a spinning disk, as the kernel marks the device behind its mount.
/// Only the mount table and the device's flag are read, once for each drive.
fn spins(folder: &Path) -> bool {
    static KNOWN: Mutex<Option<HashMap<u64, bool>>> = Mutex::new(None);
    let Ok(device) = fs::symlink_metadata(folder).map(|m| m.dev()) else { return false };
    if let Some(&known) = KNOWN.lock().unwrap_or_else(PoisonError::into_inner).get_or_insert_default().get(&device) {
        return known;
    }
    let spinning = fs::canonicalize(folder)
        .ok()
        .and_then(|folder| mounts::Table::read().at(&folder).map(|mount| mount.source.clone()))
        .is_some_and(|source| rotational(Path::new("/sys/class/block"), Path::new(&source)));
    KNOWN.lock().unwrap_or_else(PoisonError::into_inner).get_or_insert_default().insert(device, spinning);
    spinning
}

/// Whether the kernel calls a block device rotational. A partition has no flag of its own and
/// takes its disk's; a source that isn't a device, as with network or memory drives, isn't one.
fn rotational(sys: &Path, source: &Path) -> bool {
    if !source.is_absolute() {
        return false;
    }
    let Ok(device) = fs::canonicalize(source) else { return false };
    let Some(name) = device.file_name() else { return false };
    let entry = sys.join(name);
    let flag = |at: &Path| fs::read_to_string(at.join("queue/rotational")).ok().map(|flag| flag.trim() == "1");
    flag(&entry)
        .or_else(|| fs::canonicalize(&entry).ok().and_then(|path| path.parent().and_then(flag)))
        .unwrap_or(false)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Remembered {
    size: u64,
    /// When it was counted, in seconds since 1970, to keep the newer of two counts.
    counted: u64,
}

/// What folders held when last counted, by path.
#[derive(Debug, Default)]
pub struct Cache {
    folders: HashMap<PathBuf, Remembered>,
    /// What was counted since the last save, which the next one writes.
    fresh: Vec<(PathBuf, Remembered)>,
}

const HEADER: &[u8] = b"toca folder sizes 1\n";

impl Cache {
    pub fn get(&self, folder: &Path) -> Option<u64> {
        self.folders.get(folder).map(|remembered| remembered.size)
    }

    /// Whether `folder` was counted less than `seconds` ago.
    pub fn counted_within(&self, folder: &Path, seconds: u64) -> bool {
        self.folders.get(folder).is_some_and(|remembered| now().saturating_sub(remembered.counted) < seconds)
    }

    /// Whether a folder in a cloud account was counted a little while ago, so it needn't be
    /// listed again yet.
    pub fn fresh_in_cloud(&self, folder: &Path) -> bool {
        self.counted_within(folder, CLOUD_FRESH)
    }

    pub fn put(&mut self, folder: PathBuf, size: u64, counted: u64) {
        let remembered = Remembered { size, counted };
        self.fresh.push((folder.clone(), remembered));
        self.folders.insert(folder, remembered);
    }

    pub fn len(&self) -> usize {
        self.folders.len()
    }

    pub fn is_empty(&self) -> bool {
        self.folders.is_empty()
    }

    /// Takes in another count of a folder, another window's perhaps, if it's newer.
    fn take(&mut self, folder: PathBuf, theirs: Remembered) {
        let ours = self.folders.entry(folder).or_insert(theirs);
        if theirs.counted > ours.counted {
            *ours = theirs;
        }
    }

    /// Forgets the least recently counted folders past `keep`.
    fn trim(&mut self, keep: usize) {
        if self.folders.len() <= keep {
            return;
        }
        let mut times: Vec<u64> = self.folders.values().map(|remembered| remembered.counted).collect();
        let cut = times.len() - keep;
        let (_, &mut oldest_kept, _) = times.select_nth_unstable(cut);
        self.folders.retain(|_, remembered| remembered.counted >= oldest_kept);
    }

    /// Paths are kept as their bytes, since a folder's name needn't be UTF-8: for each folder,
    /// its size and when it was counted as little-endian `u64`s, the path's length as a `u32`,
    /// and the path.
    fn encode(&self) -> Vec<u8> {
        let mut out = HEADER.to_vec();
        for (folder, remembered) in &self.folders {
            let path = folder.as_os_str().as_bytes();
            let Ok(length) = u32::try_from(path.len()) else { continue };
            out.extend_from_slice(&remembered.size.to_le_bytes());
            out.extend_from_slice(&remembered.counted.to_le_bytes());
            out.extend_from_slice(&length.to_le_bytes());
            out.extend_from_slice(path);
        }
        out
    }

    /// Reads what [`Cache::encode`] wrote; anything else, a file cut short included, is an
    /// empty cache, as the counts will be redone anyway.
    fn decode(bytes: &[u8]) -> Cache {
        fn take<'a>(bytes: &mut &'a [u8], n: usize) -> Option<&'a [u8]> {
            let (head, tail) = bytes.split_at_checked(n)?;
            *bytes = tail;
            Some(head)
        }
        fn read(mut bytes: &[u8]) -> Option<Cache> {
            let mut cache = Cache::default();
            if take(&mut bytes, HEADER.len())? != HEADER {
                return None;
            }
            while !bytes.is_empty() {
                let size = u64::from_le_bytes(take(&mut bytes, 8)?.try_into().ok()?);
                let counted = u64::from_le_bytes(take(&mut bytes, 8)?.try_into().ok()?);
                let length = u32::from_le_bytes(take(&mut bytes, 4)?.try_into().ok()?);
                let path = take(&mut bytes, length as usize)?;
                let folder = PathBuf::from(std::ffi::OsStr::from_bytes(path));
                cache.folders.insert(folder, Remembered { size, counted });
            }
            Some(cache)
        }
        read(bytes).unwrap_or_default()
    }

    fn load(file: &Path) -> Cache {
        fs::read(file).map(|bytes| Cache::decode(&bytes)).unwrap_or_default()
    }
}

fn file() -> PathBuf {
    store::state_dir().join("folder-sizes")
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |since| since.as_secs())
}

/// What's remembered of folder sizes in this process, read from disk on first use.
pub fn remembered() -> MutexGuard<'static, Cache> {
    static CACHE: OnceLock<Mutex<Cache>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(Cache::load(&file()))).lock().unwrap_or_else(PoisonError::into_inner)
}

/// Reads what's remembered in the background, so the first folder listed needn't wait on it.
pub fn preload() {
    let _ = std::thread::Builder::new().name("toca-sizes-load".into()).spawn(|| drop(remembered()));
}

fn remember(folder: &Path, total: u64) {
    let now = now();
    remembered().put(folder.to_path_buf(), total, now);
}

/// Writes what was counted since the last save to disk in the background, merged with what
/// other windows wrote meanwhile. Called once a folder's counts are done, and when they stop,
/// as a window can close at any time.
pub fn save() {
    // One save waiting behind the one writing is enough: it writes whatever came in by then.
    static WAITING: AtomicBool = AtomicBool::new(false);
    if WAITING.swap(true, Ordering::AcqRel) {
        return;
    }
    pools().fast.spawn(|| {
        static SAVING: Mutex<()> = Mutex::new(());
        let _one_at_a_time = SAVING.lock().unwrap_or_else(PoisonError::into_inner);
        WAITING.store(false, Ordering::Release);
        let fresh = std::mem::take(&mut remembered().fresh);
        if fresh.is_empty() {
            return;
        }
        let file = file();
        let mut merged = Cache::load(&file);
        for (folder, remembered) in &fresh {
            merged.take(folder.clone(), *remembered);
        }
        merged.trim(KEEP);
        if store::replace(&file, merged.encode()).is_err() {
            remembered().fresh.extend(fresh);
            return;
        }
        // The counts on disk, other windows' among them, take the place of those here, with
        // what was counted meanwhile on top: the lock is held only for that.
        let replaced = {
            let mut cache = remembered();
            for (folder, remembered) in &cache.fresh {
                merged.take(folder.clone(), *remembered);
            }
            std::mem::replace(&mut cache.folders, merged.folders)
        };
        drop(replaced);
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adds_up_a_cloud_listing() {
        let mut totals = Totals { depth: DEPTH + 1, ..Totals::default() };
        for line in [
            "[",
            r#"{"Path":"top.txt","Name":"top.txt","Size":10,"ModTime":"","IsDir":false},"#,
            r#"{"Path":"Motion/a.mp4","Name":"a.mp4","Size":100,"ModTime":"","IsDir":false},"#,
            r#"{"Path":"Motion/Cenas/Fundo/Mais/b.aep","Name":"b.aep","Size":5,"IsDir":false},"#,
            r#"{"Path":"Motion/Planilha.xlsx","Name":"Planilha.xlsx","Size":-1,"IsDir":false},"#,
            r#"{"Path":"Motion","Name":"Motion","Size":-1,"IsDir":true},"#,
            r#"{"Path":"Vazia","Name":"Vazia","Size":-1,"IsDir":true},"#,
            r#"{"Path":"Vazia/Dentro","Name":"Dentro","Size":-1,"IsDir":true}"#,
            "]",
        ] {
            totals.add(line);
        }
        assert_eq!(totals.all, 115);
        let size = |path: &str| totals.folders.get(Path::new(path)).copied();
        assert_eq!(size("Motion"), Some(105));
        assert_eq!(size("Motion/Cenas"), Some(5));
        assert_eq!(size("Motion/Cenas/Fundo"), Some(5));
        assert_eq!(size("Motion/Cenas/Fundo/Mais"), None, "deeper than what's kept");
        assert_eq!(size("top.txt"), None);
        assert_eq!(size("Vazia"), Some(0), "a folder holding no files is known to hold nothing");
        assert_eq!(size("Vazia/Dentro"), Some(0));
    }
    use std::os::unix::fs::symlink;

    /// The count one folder at a time, as toca did before, to check the parallel one against.
    fn plain(folder: &Path) -> u64 {
        let device = fs::symlink_metadata(folder).unwrap().dev();
        let mut total = 0;
        let mut folders = vec![folder.to_path_buf()];
        while let Some(folder) = folders.pop() {
            for entry in fs::read_dir(&folder).unwrap().flatten() {
                let metadata = entry.metadata().unwrap();
                if metadata.is_dir() && metadata.dev() == device {
                    folders.push(entry.path());
                } else if metadata.is_file() {
                    total += metadata.len();
                }
            }
        }
        total
    }

    /// A count to the end, and what it kept, by path below `folder`.
    fn kept(folder: &Path, stop: &AtomicBool) -> (Option<u64>, Vec<(PathBuf, u64)>) {
        let kept = Mutex::new(Vec::new());
        let total = count(folder, stop, u64::MAX, &|inner, total| {
            kept.lock().unwrap().push((inner.strip_prefix(folder).unwrap().to_path_buf(), total));
        });
        let mut kept = kept.into_inner().unwrap();
        kept.sort();
        (total, kept)
    }

    fn total(folder: &Path) -> Option<u64> {
        count(folder, &AtomicBool::new(false), u64::MAX, &|_, _| {})
    }

    #[test]
    fn counts_what_folders_hold() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(dir.path().join("a/b")).unwrap();
        fs::write(dir.path().join("top.txt"), [0; 10]).unwrap();
        fs::write(dir.path().join("a/one.txt"), [0; 100]).unwrap();
        fs::write(dir.path().join("a/b/two.txt"), [0; 1000]).unwrap();
        symlink(dir.path().join("a"), dir.path().join("again")).unwrap();
        assert_eq!(total(dir.path()), Some(1110), "the link to a is not counted twice");
        assert_eq!(total(&dir.path().join("a")), Some(1100));
        assert_eq!(total(&dir.path().join("gone")), Some(0));
        assert_eq!(kept(dir.path(), &AtomicBool::new(true)), (None, Vec::new()));
    }

    #[test]
    fn agrees_with_counting_one_folder_at_a_time() {
        let dir = tempfile::tempdir().unwrap();
        let mut size = 1;
        for path in ["a/b/c/d/e", "a/b/f", "a/g", "h/i/j", "k"] {
            fs::create_dir_all(dir.path().join(path)).unwrap();
            let mut folder = dir.path().to_path_buf();
            for part in path.split('/') {
                folder.push(part);
                for n in 0..3 {
                    fs::write(folder.join(format!("{n}.bin")), vec![0; size]).unwrap();
                    size = size * 3 % 997 + 1;
                }
            }
        }
        let (total, kept) = kept(dir.path(), &AtomicBool::new(false));
        assert_eq!(total, Some(plain(dir.path())));
        // The folder and each folder one or two levels down is kept, with what it holds, and
        // none of the small ones deeper.
        let paths: Vec<&Path> = kept.iter().map(|(folder, _)| folder.as_path()).collect();
        let expected: Vec<&Path> = ["", "a", "a/b", "a/g", "h", "h/i", "k"].iter().map(Path::new).collect();
        assert_eq!(paths, expected);
        for (folder, total) in &kept {
            assert_eq!(*total, plain(&dir.path().join(folder)), "{}", folder.display());
        }
    }

    #[test]
    fn keeps_large_folders_at_any_depth() {
        let dir = tempfile::tempdir().unwrap();
        let deep = dir.path().join("a/b/c/d");
        fs::create_dir_all(deep.join("e")).unwrap();
        for n in 0..BIG {
            fs::write(deep.join(format!("{n}")), [0; 2]).unwrap();
        }
        let (_, kept) = kept(dir.path(), &AtomicBool::new(false));
        let paths: Vec<&Path> = kept.iter().map(|(folder, _)| folder.as_path()).collect();
        let expected: Vec<&Path> = ["", "a", "a/b", "a/b/c", "a/b/c/d"].iter().map(Path::new).collect();
        assert_eq!(paths, expected, "a/b/c holds d's entries, and e is small");
        assert_eq!(kept[4].1, 2 * BIG);
    }

    #[test]
    fn keeps_what_was_counted_before_a_stop() {
        let dir = tempfile::tempdir().unwrap();
        for folder in ["a", "b"] {
            fs::create_dir(dir.path().join(folder)).unwrap();
            fs::write(dir.path().join(folder).join("x"), [0; 5]).unwrap();
        }
        let stop = AtomicBool::new(false);
        let kept = Mutex::new(Vec::new());
        // One thread, so the other folder can't be read while the first is being kept.
        let one = rayon::ThreadPoolBuilder::new().num_threads(1).build().unwrap();
        let whole = one.install(|| {
            count(dir.path(), &stop, u64::MAX, &|folder, total| {
                kept.lock().unwrap().push((folder.to_path_buf(), total));
                stop.store(true, Ordering::Relaxed);
            })
        });
        assert_eq!(whole, None);
        let kept = kept.into_inner().unwrap();
        assert_eq!(kept.len(), 1, "the first folder counted is kept, then the count stops");
        assert_eq!(kept[0].1, 5);
    }

    #[test]
    fn counts_small_folders_before_large_ones() {
        let dir = tempfile::tempdir().unwrap();
        let large = dir.path().join("large");
        fs::create_dir_all(large.join("inner")).unwrap();
        for n in 0..20 {
            fs::write(large.join("inner").join(format!("{n}")), [0; 1]).unwrap();
        }
        let small = dir.path().join("small");
        fs::create_dir(&small).unwrap();
        fs::write(small.join("x"), [0; 3]).unwrap();
        let done = Mutex::new(Vec::new());
        let folders = vec![large.clone(), small.clone()];
        small_first(folders, &AtomicBool::new(false), 10, &|_, _| {}, &|folder, total| {
            done.lock().unwrap().push((folder, total));
        });
        assert_eq!(done.into_inner().unwrap(), [(small, 3), (large, 20)]);
    }

    #[test]
    fn remembers_any_path_and_the_newer_count() {
        let odd = PathBuf::from(std::ffi::OsStr::from_bytes(b"/tmp/n\xe3o-utf8\nnova linha"));
        let mut cache = Cache::default();
        cache.put(odd.clone(), 42, 10);
        cache.put(PathBuf::from("/home/x"), 7, 20);
        let read = Cache::decode(&cache.encode());
        assert_eq!(read.get(&odd), Some(42));
        assert_eq!(read.get(Path::new("/home/x")), Some(7));
        assert_eq!(read.len(), 2);

        assert_eq!(cache.fresh.len(), 2, "what's counted waits for the next save");
        assert!(read.fresh.is_empty(), "what's read was saved");

        let encoded = cache.encode();
        assert!(Cache::decode(&encoded[..encoded.len() - 1]).is_empty(), "cut short");
        assert!(Cache::decode(b"something else").is_empty());

        cache.take(PathBuf::from("/home/x"), Remembered { size: 9, counted: 30 });
        cache.take(odd.clone(), Remembered { size: 1, counted: 5 });
        assert_eq!(cache.get(Path::new("/home/x")), Some(9), "theirs is newer");
        assert_eq!(cache.get(&odd), Some(42), "ours is newer");

        for n in 0..10 {
            cache.put(PathBuf::from(format!("/f{n}")), n, 100 + n);
        }
        cache.trim(3);
        assert_eq!(cache.len(), 3);
        assert_eq!(cache.get(Path::new("/f9")), Some(9));
        assert_eq!(cache.get(&odd), None, "the oldest go first");
    }

    #[test]
    fn spinning_disks_by_the_kernel_flag() {
        let sys = tempfile::tempdir().unwrap();
        let dev = tempfile::tempdir().unwrap();
        let disk = sys.path().join("devices/sdc");
        fs::create_dir_all(disk.join("queue")).unwrap();
        fs::write(disk.join("queue/rotational"), "1\n").unwrap();
        fs::create_dir_all(disk.join("sdc2")).unwrap();
        let ssd = sys.path().join("devices/nvme0n1");
        fs::create_dir_all(ssd.join("queue")).unwrap();
        fs::write(ssd.join("queue/rotational"), "0\n").unwrap();
        let block = sys.path().join("class");
        fs::create_dir(&block).unwrap();
        symlink(&disk, block.join("sdc")).unwrap();
        symlink(disk.join("sdc2"), block.join("sdc2")).unwrap();
        symlink(&ssd, block.join("nvme0n1")).unwrap();
        for name in ["sdc2", "nvme0n1"] {
            fs::write(dev.path().join(name), "").unwrap();
        }
        assert!(rotational(&block, &dev.path().join("sdc2")), "a partition takes its disk's flag");
        assert!(!rotational(&block, &dev.path().join("nvme0n1")));
        assert!(!rotational(&block, Path::new("tmpfs")));
    }
}
