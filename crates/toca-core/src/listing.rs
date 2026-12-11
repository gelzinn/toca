//! Reading one folder and putting its entries in order.

use std::{
    cmp::Ordering,
    fs, io,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering as AtomicOrdering},
    time::SystemTime,
};

use crate::natural::natural_cmp;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Dir,
    File,
    /// A socket, a device, a FIFO, or a symlink whose target is gone.
    Other,
}

#[derive(Clone, Debug)]
pub struct Entry {
    /// What the list shows. A name that isn't UTF-8 shows with replacement characters, while
    /// `path` keeps the exact bytes, so opening or renaming it still reaches the right file.
    pub name: String,
    pub path: PathBuf,
    pub kind: Kind,
    pub size: u64,
    pub modified: Option<SystemTime>,
    pub hidden: bool,
    pub symlink: bool,
    pub executable: bool,
}

impl Entry {
    pub fn is_dir(&self) -> bool {
        self.kind == Kind::Dir
    }

    /// The extension in lowercase, for icons and the type sort. Dotfiles like `.bashrc` have
    /// none: the dot marks them hidden, it doesn't start an extension.
    pub fn extension(&self) -> Option<String> {
        let stem_start = usize::from(self.name.starts_with('.'));
        let name = &self.name[stem_start..];
        let dot = name.rfind('.')?;
        let ext = &name[dot + 1..];
        (dot > 0 && !ext.is_empty()).then(|| ext.to_lowercase())
    }

    fn from_dir_entry(dirent: &fs::DirEntry) -> io::Result<Self> {
        let symlink = dirent.file_type()?.is_symlink();
        let metadata = if symlink { None } else { Some(dirent.metadata()?) };
        Self::build(dirent.path(), symlink, metadata)
    }

    /// The entry for one path, for results that don't come from reading a whole folder.
    pub fn from_path(path: &Path) -> io::Result<Self> {
        let symlink = fs::symlink_metadata(path)?.file_type().is_symlink();
        Self::build(path.to_path_buf(), symlink, None)
    }

    fn build(path: PathBuf, symlink: bool, metadata: Option<fs::Metadata>) -> io::Result<Self> {
        let name =
            path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| path.display().to_string());
        // A symlink shows what it points to: a link to a folder opens like a folder. A broken
        // link falls back to the link itself, so it still lists and can be deleted.
        let metadata = match metadata {
            Some(metadata) => metadata,
            None => fs::metadata(&path).or_else(|_| fs::symlink_metadata(&path))?,
        };
        let kind = if metadata.is_dir() {
            Kind::Dir
        } else if metadata.is_file() {
            Kind::File
        } else {
            Kind::Other
        };
        Ok(Self {
            hidden: name.starts_with('.'),
            name,
            path,
            kind,
            size: metadata.len(),
            modified: metadata.modified().ok(),
            symlink,
            executable: kind == Kind::File && metadata.permissions().mode() & 0o111 != 0,
        })
    }
}

/// Reads every entry of `dir`. An entry that vanishes or can't be read while the folder is
/// being read is left out rather than failing the whole folder.
pub fn read_dir(dir: &Path) -> io::Result<Vec<Entry>> {
    let mut entries = Vec::new();
    for dirent in fs::read_dir(dir)? {
        let Ok(dirent) = dirent else { continue };
        if let Ok(entry) = Entry::from_dir_entry(&dirent) {
            entries.push(entry);
        }
    }
    Ok(entries)
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SortKey {
    #[default]
    Name,
    Size,
    Modified,
    Type,
}

impl SortKey {
    pub const ALL: [SortKey; 4] = [SortKey::Name, SortKey::Size, SortKey::Modified, SortKey::Type];

    pub fn label(self) -> &'static str {
        match self {
            SortKey::Name => "Name",
            SortKey::Size => "Size",
            SortKey::Modified => "Modified",
            SortKey::Type => "Type",
        }
    }

    /// The word kept for it in the layout file.
    pub fn word(self) -> &'static str {
        match self {
            SortKey::Name => "name",
            SortKey::Size => "size",
            SortKey::Modified => "modified",
            SortKey::Type => "type",
        }
    }

    pub fn from_word(word: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|key| key.word() == word)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Sort {
    pub key: SortKey,
    pub descending: bool,
    pub folders_first: bool,
}

impl Default for Sort {
    fn default() -> Self {
        Self { key: SortKey::Name, descending: false, folders_first: true }
    }
}

/// With `folders_first`, folders come first whatever the key and direction: flipping the order
/// of files shouldn't send the folders to the bottom of a long list.
pub fn sort_entries(entries: &mut [Entry], sort: Sort) {
    entries.sort_by(|a, b| {
        let folders = if sort.folders_first { b.is_dir().cmp(&a.is_dir()) } else { Ordering::Equal };
        folders.then_with(|| {
            let order = match sort.key {
                SortKey::Name => Ordering::Equal,
                SortKey::Size => a.size.cmp(&b.size),
                SortKey::Modified => a.modified.cmp(&b.modified),
                SortKey::Type => a.extension().cmp(&b.extension()),
            }
            .then_with(|| natural_cmp(&a.name, &b.name));
            if sort.descending { order.reverse() } else { order }
        })
    });
}

/// How much a folder holds: the sizes of the files in it and in every folder below it. Links
/// aren't followed and other drives mounted inside aren't entered, so `/` doesn't count
/// `/proc` or a backup disk. What can't be read is left out. `None` when `stop` is set midway,
/// because the folder is no longer on screen. A folder gone meanwhile holds nothing.
pub fn folder_size(path: &Path, stop: &AtomicBool) -> Option<u64> {
    use std::os::unix::fs::MetadataExt;
    let Ok(metadata) = fs::symlink_metadata(path) else { return Some(0) };
    let device = metadata.dev();
    let mut total = 0;
    let mut folders = vec![path.to_path_buf()];
    while let Some(folder) = folders.pop() {
        if stop.load(AtomicOrdering::Relaxed) {
            return None;
        }
        let Ok(entries) = fs::read_dir(&folder) else { continue };
        for entry in entries.flatten() {
            let Ok(metadata) = entry.metadata() else { continue };
            if metadata.is_dir() {
                if metadata.dev() == device {
                    folders.push(entry.path());
                }
            } else if metadata.is_file() {
                total += metadata.len();
            }
        }
    }
    Some(total)
}

/// What the list can be narrowed to, by the type of each file.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Filter {
    #[default]
    All,
    Folders,
    Images,
    Videos,
    Audio,
    Documents,
    Archives,
    Code,
}

impl Filter {
    pub const ALL: [Filter; 8] = [
        Filter::All,
        Filter::Folders,
        Filter::Images,
        Filter::Videos,
        Filter::Audio,
        Filter::Documents,
        Filter::Archives,
        Filter::Code,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Filter::All => "Everything",
            Filter::Folders => "Folders",
            Filter::Images => "Images",
            Filter::Videos => "Videos",
            Filter::Audio => "Audio",
            Filter::Documents => "Documents",
            Filter::Archives => "Archives",
            Filter::Code => "Code",
        }
    }

    /// Whether an entry of this type stays in the list. Folders stay whatever the filter, as
    /// the way to more of it, except that "Folders" keeps nothing else.
    pub fn admits(self, is_dir: bool, mime: Option<&str>) -> bool {
        match self {
            Filter::All => true,
            Filter::Folders => is_dir,
            _ if is_dir => true,
            kind => mime.and_then(filter_of) == Some(kind),
        }
    }
}

/// Which of the filters a file of this type belongs to, if any.
pub fn filter_of(mime: &str) -> Option<Filter> {
    const DOCUMENTS: &[&str] = &[
        "application/pdf",
        "application/rtf",
        "application/msword",
        "application/vnd.ms-excel",
        "application/vnd.ms-powerpoint",
        "application/epub+zip",
        "text/plain",
        "text/markdown",
        "text/csv",
        "text/rtf",
    ];
    const ARCHIVES: &[&str] = &[
        "application/zip",
        "application/gzip",
        "application/x-tar",
        "application/x-xz",
        "application/x-bzip",
        "application/x-bzip2",
        "application/x-7z-compressed",
        "application/vnd.rar",
        "application/x-rar",
        "application/zstd",
        "application/x-lzma",
        "application/x-lz4",
        "application/x-cpio",
        "application/x-archive",
        "application/java-archive",
        "application/vnd.debian.binary-package",
        "application/x-rpm",
    ];
    const CODE: &[&str] = &[
        "application/json",
        "application/javascript",
        "application/x-shellscript",
        "application/xml",
        "application/toml",
        "application/yaml",
        "application/x-yaml",
        "application/sql",
        "application/x-php",
        "application/x-ruby",
        "application/x-perl",
        "application/x-python",
        "application/x-desktop",
    ];
    let (top, sub) = mime.split_once('/')?;
    match top {
        "image" => Some(Filter::Images),
        "video" => Some(Filter::Videos),
        "audio" => Some(Filter::Audio),
        _ if DOCUMENTS.contains(&mime)
            || sub.starts_with("vnd.oasis.opendocument.")
            || sub.starts_with("vnd.openxmlformats-officedocument.") =>
        {
            Some(Filter::Documents)
        }
        _ if ARCHIVES.contains(&mime) || sub.ends_with("-compressed-tar") => Some(Filter::Archives),
        "text" => Some(Filter::Code),
        _ if CODE.contains(&mime) => Some(Filter::Code),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    fn names(entries: &[Entry]) -> Vec<&str> {
        entries.iter().map(|e| e.name.as_str()).collect()
    }

    #[test]
    fn reads_kinds_sizes_and_hidden() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir(dir.path().join("src")).unwrap();
        fs::write(dir.path().join("a.txt"), "hello").unwrap();
        fs::write(dir.path().join(".env"), "").unwrap();
        symlink(dir.path().join("src"), dir.path().join("link")).unwrap();
        symlink(dir.path().join("gone"), dir.path().join("broken")).unwrap();

        let mut entries = read_dir(dir.path()).unwrap();
        sort_entries(&mut entries, Sort::default());

        assert_eq!(names(&entries), ["link", "src", ".env", "a.txt", "broken"]);
        let by = |n: &str| entries.iter().find(|e| e.name == n).unwrap();
        assert!(by("link").is_dir() && by("link").symlink);
        assert_eq!(by("a.txt").size, 5);
        assert!(by(".env").hidden);
        assert_eq!(by("broken").kind, Kind::Other);
    }

    #[test]
    fn folders_stay_first_when_descending() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir(dir.path().join("b")).unwrap();
        fs::write(dir.path().join("small"), "1").unwrap();
        fs::write(dir.path().join("big"), "1234567").unwrap();
        let mut entries = read_dir(dir.path()).unwrap();
        sort_entries(&mut entries, Sort { key: SortKey::Size, descending: true, folders_first: true });
        assert_eq!(names(&entries), ["b", "big", "small"]);
    }

    #[test]
    fn extensions() {
        let entry = |name: &str| Entry {
            name: name.into(),
            path: name.into(),
            kind: Kind::File,
            size: 0,
            modified: None,
            hidden: false,
            symlink: false,
            executable: false,
        };
        assert_eq!(entry("Photo.JPG").extension().as_deref(), Some("jpg"));
        assert_eq!(entry(".bashrc").extension(), None);
        assert_eq!(entry(".config.toml").extension().as_deref(), Some("toml"));
        assert_eq!(entry("Makefile").extension(), None);
        assert_eq!(entry("trailing.").extension(), None);
    }

    #[test]
    fn executable_bit() {
        let dir = tempfile::tempdir().unwrap();
        let script = dir.path().join("run.sh");
        fs::write(&script, "#!/bin/sh").unwrap();
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
        let entries = read_dir(dir.path()).unwrap();
        assert!(entries[0].executable);
    }

    #[test]
    fn folders_first_or_mixed_in() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir(dir.path().join("b")).unwrap();
        fs::write(dir.path().join("a.txt"), "").unwrap();
        fs::write(dir.path().join("c.txt"), "").unwrap();
        let mut entries = read_dir(dir.path()).unwrap();
        sort_entries(&mut entries, Sort::default());
        assert_eq!(names(&entries), ["b", "a.txt", "c.txt"]);
        sort_entries(&mut entries, Sort { folders_first: false, ..Sort::default() });
        assert_eq!(names(&entries), ["a.txt", "b", "c.txt"]);
    }

    #[test]
    fn narrows_by_type() {
        assert_eq!(filter_of("image/png"), Some(Filter::Images));
        assert_eq!(filter_of("video/mp4"), Some(Filter::Videos));
        assert_eq!(filter_of("audio/x-opus+ogg"), Some(Filter::Audio));
        assert_eq!(filter_of("application/pdf"), Some(Filter::Documents));
        assert_eq!(filter_of("text/markdown"), Some(Filter::Documents));
        assert_eq!(filter_of("application/vnd.oasis.opendocument.text"), Some(Filter::Documents));
        assert_eq!(filter_of("application/x-compressed-tar"), Some(Filter::Archives));
        assert_eq!(filter_of("application/zip"), Some(Filter::Archives));
        assert_eq!(filter_of("text/rust"), Some(Filter::Code));
        assert_eq!(filter_of("application/json"), Some(Filter::Code));
        assert_eq!(filter_of("application/octet-stream"), None);

        assert!(Filter::Images.admits(true, None), "folders stay, to reach more images");
        assert!(Filter::Images.admits(false, Some("image/jpeg")));
        assert!(!Filter::Images.admits(false, Some("text/plain")));
        assert!(!Filter::Images.admits(false, None));
        assert!(!Filter::Folders.admits(false, Some("image/jpeg")));
        assert!(Filter::All.admits(false, None));
    }

    #[test]
    fn counts_what_folders_hold() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(dir.path().join("a/b")).unwrap();
        fs::write(dir.path().join("top.txt"), [0; 10]).unwrap();
        fs::write(dir.path().join("a/one.txt"), [0; 100]).unwrap();
        fs::write(dir.path().join("a/b/two.txt"), [0; 1000]).unwrap();
        std::os::unix::fs::symlink(dir.path().join("a"), dir.path().join("again")).unwrap();
        let go = AtomicBool::new(false);
        assert_eq!(folder_size(dir.path(), &go), Some(1110), "the link to a is not counted twice");
        assert_eq!(folder_size(&dir.path().join("a"), &go), Some(1100));
        assert_eq!(folder_size(dir.path(), &AtomicBool::new(true)), None);
    }
}
