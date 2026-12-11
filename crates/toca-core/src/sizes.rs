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
        atomic::{AtomicBool, Ordering},
    },
    time::{SystemTime, UNIX_EPOCH},
};

use rayon::prelude::*;

use crate::store;

/// How far below a counted folder the totals of the folders inside are kept too, so opening
/// one of them, or one inside that, shows its folders' sizes without waiting.
const DEPTH: usize = 2;

/// The most folders remembered; the least recently counted go first.
const KEEP: usize = 100_000;

/// What a folder holds, and what each folder inside it held, down to [`DEPTH`] levels.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Counted {
    pub total: u64,
    pub inside: Vec<(PathBuf, u64)>,
}

/// Counts a folder: the sizes of the files in it and in every folder below it. Links aren't
/// followed and other drives mounted inside aren't entered, so `/` doesn't count `/proc` or a
/// backup disk. What can't be read is left out. `None` when `stop` is set midway, as when the
/// folder is no longer on screen; a folder gone meanwhile holds nothing.
///
/// The folders below are read in parallel on the current rayon pool.
pub fn count(folder: &Path, stop: &AtomicBool) -> Option<Counted> {
    let Ok(metadata) = fs::symlink_metadata(folder) else { return Some(Counted::default()) };
    walk(folder, 0, metadata.dev(), stop)
}

fn walk(folder: &Path, depth: usize, device: u64, stop: &AtomicBool) -> Option<Counted> {
    let (mut total, folders) = read(folder, device, stop)?;
    if depth == DEPTH {
        total += folders.par_iter().map(|inner| sum(inner, device, stop)).sum::<Option<u64>>()?;
        return Some(Counted { total, inside: Vec::new() });
    }
    let below = folders.par_iter().map(|inner| walk(inner, depth + 1, device, stop)).collect::<Option<Vec<_>>>()?;
    let mut inside = Vec::new();
    for (inner, counted) in folders.into_iter().zip(below) {
        total += counted.total;
        inside.push((inner, counted.total));
        inside.extend(counted.inside);
    }
    Some(Counted { total, inside })
}

/// What a folder holds, without keeping what the folders in it held.
fn sum(folder: &Path, device: u64, stop: &AtomicBool) -> Option<u64> {
    let (total, folders) = read(folder, device, stop)?;
    Some(total + folders.par_iter().map(|inner| sum(inner, device, stop)).sum::<Option<u64>>()?)
}

/// The sizes of a folder's own files and the folders in it on the same drive. The listing says
/// which entries are folders, so only files and folders are looked up, and the folder is read
/// to the end and closed before any folder in it is opened, which keeps one folder open per
/// thread however deep the tree goes.
fn read(folder: &Path, device: u64, stop: &AtomicBool) -> Option<(u64, Vec<PathBuf>)> {
    if stop.load(Ordering::Relaxed) {
        return None;
    }
    let mut total = 0;
    let mut folders = Vec::new();
    let Ok(entries) = fs::read_dir(folder) else { return Some((0, folders)) };
    for entry in entries.flatten() {
        let Ok(kind) = entry.file_type() else { continue };
        if kind.is_dir() {
            if entry.metadata().is_ok_and(|metadata| metadata.dev() == device) {
                folders.push(entry.path());
            }
        } else if kind.is_file()
            && let Ok(metadata) = entry.metadata()
        {
            total += metadata.len();
        }
    }
    Some((total, folders))
}

/// Counts `folders` in the background, remembers what each holds, and hands each total to
/// `done` as soon as that folder is counted, so small folders don't wait for a large one.
/// Setting `stop` ends the counts midway, and nothing more is handed over or remembered.
pub fn spawn(folders: Vec<PathBuf>, stop: Arc<AtomicBool>, done: impl Fn(PathBuf, u64) + Send + Sync + 'static) {
    let done = Arc::new(done);
    let start = move |folders: Vec<PathBuf>, pool: &rayon::ThreadPool| {
        if folders.is_empty() {
            return;
        }
        let (stop, done) = (stop.clone(), done.clone());
        pool.spawn(move || {
            folders.par_iter().for_each(|folder| {
                if let Some(counted) = count(folder, &stop) {
                    remember(folder, &counted);
                    done(folder.clone(), counted.total);
                }
            });
        });
    };
    pools().fast.spawn(move || {
        let (spinning, other): (Vec<_>, Vec<_>) = folders.into_iter().partition(|folder| spins(folder));
        start(other, &pools().fast);
        start(spinning, &pools().spinning);
    });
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
        .and_then(|folder| {
            let mounts = fs::read_to_string("/proc/self/mountinfo").ok()?;
            mount_source(&mounts, &folder)
        })
        .is_some_and(|source| rotational(Path::new("/sys/class/block"), Path::new(&source)));
    KNOWN.lock().unwrap_or_else(PoisonError::into_inner).get_or_insert_default().insert(device, spinning);
    spinning
}

/// The device mounted where `folder` is, from `/proc/self/mountinfo`: the deepest mount point
/// above it, and of mounts on the same point, the last.
fn mount_source(mountinfo: &str, folder: &Path) -> Option<String> {
    let mut found: Option<(usize, String)> = None;
    for line in mountinfo.lines() {
        let Some((mount, rest)) = line.split_once(" - ") else { continue };
        let Some(point) = mount.split(' ').nth(4) else { continue };
        let Some(source) = rest.split(' ').nth(1) else { continue };
        let point = PathBuf::from(unescape(point));
        let depth = point.components().count();
        if folder.starts_with(&point) && found.as_ref().is_none_or(|(deepest, _)| depth >= *deepest) {
            found = Some((depth, unescape(source)));
        }
    }
    found.map(|(_, source)| source)
}

/// The mount table writes a space, tab, newline or backslash in a path as an octal escape.
fn unescape(field: &str) -> String {
    let mut out = Vec::with_capacity(field.len());
    let bytes = field.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'\\'
            && let Some(code) = field.get(i + 1..i + 4).and_then(|octal| u8::from_str_radix(octal, 8).ok())
        {
            out.push(code);
            i += 4;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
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
}

const HEADER: &[u8] = b"toca folder sizes 1\n";

impl Cache {
    pub fn get(&self, folder: &Path) -> Option<u64> {
        self.folders.get(folder).map(|remembered| remembered.size)
    }

    pub fn put(&mut self, folder: PathBuf, size: u64, counted: u64) {
        self.folders.insert(folder, Remembered { size, counted });
    }

    pub fn len(&self) -> usize {
        self.folders.len()
    }

    pub fn is_empty(&self) -> bool {
        self.folders.is_empty()
    }

    /// Takes in another window's counts, keeping whichever count of a folder is newer.
    fn merge(&mut self, other: Cache) {
        for (folder, theirs) in other.folders {
            let ours = self.folders.entry(folder).or_insert(theirs);
            if theirs.counted > ours.counted {
                *ours = theirs;
            }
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
                cache.put(PathBuf::from(std::ffi::OsStr::from_bytes(path)), size, counted);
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

fn remember(folder: &Path, counted: &Counted) {
    let now = now();
    let mut cache = remembered();
    cache.put(folder.to_path_buf(), counted.total, now);
    for (inner, total) in &counted.inside {
        cache.put(inner.clone(), *total, now);
    }
}

/// Writes what's remembered to disk in the background, merged with what other windows wrote
/// meanwhile. Called once a folder's counts are done, as a window can close at any time.
pub fn save() {
    pools().fast.spawn(|| {
        static SAVING: Mutex<()> = Mutex::new(());
        let _one_at_a_time = SAVING.lock().unwrap_or_else(PoisonError::into_inner);
        let file = file();
        let on_disk = Cache::load(&file);
        let bytes = {
            let mut cache = remembered();
            cache.merge(on_disk);
            cache.trim(KEEP);
            cache.encode()
        };
        let _ = store::replace(&file, bytes);
    });
}

#[cfg(test)]
mod tests {
    use super::*;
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

    #[test]
    fn counts_what_folders_hold() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(dir.path().join("a/b")).unwrap();
        fs::write(dir.path().join("top.txt"), [0; 10]).unwrap();
        fs::write(dir.path().join("a/one.txt"), [0; 100]).unwrap();
        fs::write(dir.path().join("a/b/two.txt"), [0; 1000]).unwrap();
        symlink(dir.path().join("a"), dir.path().join("again")).unwrap();
        let go = AtomicBool::new(false);
        assert_eq!(count(dir.path(), &go).unwrap().total, 1110, "the link to a is not counted twice");
        assert_eq!(count(&dir.path().join("a"), &go).unwrap().total, 1100);
        assert_eq!(count(&dir.path().join("gone"), &go), Some(Counted::default()));
        assert_eq!(count(dir.path(), &AtomicBool::new(true)), None);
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
        let counted = count(dir.path(), &AtomicBool::new(false)).unwrap();
        assert_eq!(counted.total, plain(dir.path()));
        // Each folder one or two levels down is kept, with what it holds, and none deeper.
        let mut kept: Vec<_> = counted.inside.iter().map(|(p, _)| p.strip_prefix(dir.path()).unwrap()).collect();
        kept.sort();
        let expected: Vec<&Path> = ["a", "a/b", "a/g", "h", "h/i", "k"].iter().map(Path::new).collect();
        assert_eq!(kept, expected);
        for (folder, total) in &counted.inside {
            assert_eq!(*total, plain(folder), "{}", folder.display());
        }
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

        let encoded = cache.encode();
        assert!(Cache::decode(&encoded[..encoded.len() - 1]).is_empty(), "cut short");
        assert!(Cache::decode(b"something else").is_empty());

        let mut other = Cache::default();
        other.put(PathBuf::from("/home/x"), 9, 30);
        other.put(odd.clone(), 1, 5);
        cache.merge(other);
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
    fn finds_the_device_behind_a_folder() {
        let mountinfo = "\
22 1 254:0 / / rw,relatime shared:1 - btrfs /dev/mapper/root rw
40 22 254:0 /@home /home rw,relatime shared:2 - btrfs /dev/mapper/root rw
61 22 8:34 / /run/media/me/My\\040Disk rw,relatime shared:3 - ntfs3 /dev/sdc2 rw
62 61 0:60 / /run/media/me/My\\040Disk rw,relatime shared:4 - tmpfs tmpfs rw";
        let source = |path: &str| mount_source(mountinfo, Path::new(path));
        assert_eq!(source("/home/me/www").as_deref(), Some("/dev/mapper/root"));
        assert_eq!(source("/run/media/me/My Disk/films").as_deref(), Some("tmpfs"), "the later mount covers");
        assert_eq!(source("/run/media/me/My Diskette").as_deref(), Some("/dev/mapper/root"), "whole names only");
        assert_eq!(unescape("a\\134b\\011c"), "a\\b\tc");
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
