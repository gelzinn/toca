//! Reading one folder and putting its entries in order.

use std::{
    cmp::Ordering,
    fs, io,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    time::SystemTime,
};

use crate::{
    mime::{self, MimeDb},
    mounts,
    natural::natural_cmp,
};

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
    /// A file's size. A folder's own is nothing: what it holds is counted apart, when asked.
    pub size: u64,
    pub modified: Option<SystemTime>,
    /// When the file was made, where the filesystem keeps it.
    pub created: Option<SystemTime>,
    /// What kind of file it is, in words ("PNG image", "Folder"), once [`name_types`] has
    /// read the type database for it; empty until then.
    pub type_name: String,
    /// What sort of file it is, in a word ("Image", "Subtitle"), for the Type column; filled
    /// in with `type_name`.
    pub category: &'static str,
    pub hidden: bool,
    pub symlink: bool,
    pub executable: bool,
}

impl Entry {
    pub fn is_dir(&self) -> bool {
        self.kind == Kind::Dir
    }

    /// The extension in lowercase, for icons and the Extension column. Dotfiles like
    /// `.bashrc` have none: the dot marks them hidden, it doesn't start an extension. Nor do
    /// folders, whose names' dots are only part of their names.
    pub fn extension(&self) -> Option<String> {
        let ext = self.extension_as_named();
        (!ext.is_empty()).then(|| ext.to_lowercase())
    }

    /// The extension as the name has it, empty without one.
    fn extension_as_named(&self) -> &str {
        if self.is_dir() {
            return "";
        }
        let stem_start = usize::from(self.name.starts_with('.'));
        let name = &self.name[stem_start..];
        match name.rfind('.') {
            Some(dot) if dot > 0 => &name[dot + 1..],
            _ => "",
        }
    }

    fn from_dir_entry(dirent: &fs::DirEntry, windows: bool) -> io::Result<Self> {
        let symlink = dirent.file_type()?.is_symlink();
        let metadata = if symlink { None } else { Some(dirent.metadata()?) };
        Self::build(dirent.path(), symlink, metadata, windows)
    }

    /// The entry for one path, for results that don't come from reading a whole folder.
    pub fn from_path(path: &Path) -> io::Result<Self> {
        Self::from_path_on(path, path.parent().is_some_and(on_ntfs))
    }

    /// The entry for one path, already known to be on an NTFS drive with `windows`, or not.
    pub(crate) fn from_path_on(path: &Path, windows: bool) -> io::Result<Self> {
        let symlink = fs::symlink_metadata(path)?.file_type().is_symlink();
        Self::build(path.to_path_buf(), symlink, None, windows)
    }

    /// With `windows`, the entry is on an NTFS drive, and Windows' hidden attribute hides it
    /// as a leading dot does.
    fn build(path: PathBuf, symlink: bool, metadata: Option<fs::Metadata>, windows: bool) -> io::Result<Self> {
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
            hidden: name.starts_with('.') || (windows && hidden_by_windows(&path)),
            name,
            path,
            kind,
            size: if kind == Kind::Dir { 0 } else { metadata.len() },
            modified: metadata.modified().ok(),
            created: metadata.created().ok(),
            type_name: String::new(),
            category: "",
            symlink,
            executable: kind == Kind::File && metadata.permissions().mode() & 0o111 != 0,
        })
    }
}

/// Reads every entry of `dir`. An entry that vanishes or can't be read while the folder is
/// being read is left out rather than failing the whole folder.
pub fn read_dir(dir: &Path) -> io::Result<Vec<Entry>> {
    let mut entries = Vec::new();
    let windows = on_ntfs(dir);
    for dirent in fs::read_dir(dir)? {
        let Ok(dirent) = dirent else { continue };
        if let Ok(entry) = Entry::from_dir_entry(&dirent, windows) {
            entries.push(entry);
        }
    }
    Ok(entries)
}

/// Whether what's in `dir` is on an NTFS drive, where files carry Windows' attributes. Only
/// the mount table is read, and the folder's real path asked for only when an NTFS drive is
/// mounted at all and the folder isn't in a cloud account, where asking it goes to the service.
fn on_ntfs(dir: &Path) -> bool {
    let table = mounts::Table::read();
    let in_cloud = || table.at(dir).is_some_and(|mount| mounts::is_cloud(&mount.fs_type));
    table.has_ntfs() && !in_cloud() && fs::canonicalize(dir).is_ok_and(|dir| table.on_ntfs(&dir))
}

/// Windows' attribute for files it doesn't show.
const WINDOWS_HIDDEN: u32 = 0x2;

/// Whether Windows hides `path`. NTFS drivers, the kernel's and ntfs-3g, show a file's
/// attributes as the extended attribute `system.ntfs_attrib_be`, a big-endian u32. Asked only
/// on an NTFS drive; a file without it isn't hidden.
pub(crate) fn hidden_by_windows(path: &Path) -> bool {
    let mut attributes = [0u8; 4];
    matches!(rustix::fs::lgetxattr(path, "system.ntfs_attrib_be", &mut attributes), Ok(4)) && hidden_in(attributes)
}

fn hidden_in(attributes: [u8; 4]) -> bool {
    u32::from_be_bytes(attributes) & WINDOWS_HIDDEN != 0
}

/// What kind of file `entry` is, in words: the type's description from the database, its
/// name when it has none, or the extension's.
pub fn type_name(entry: &Entry, db: &MimeDb) -> String {
    match entry.kind {
        Kind::Dir => "Folder".into(),
        Kind::Other if entry.symlink => "Broken link".into(),
        Kind::Other => "Special file".into(),
        Kind::File => match db.for_name(&entry.name) {
            Some(mime) => mime::describe(mime).unwrap_or_else(|| mime.to_string()),
            None => entry.extension().map_or_else(|| "File".into(), |ext| format!("{} file", ext.to_uppercase())),
        },
    }
}

/// What sort of file `entry` is, in a word: an image, a subtitle, a document.
pub fn category(entry: &Entry, db: &MimeDb) -> &'static str {
    match entry.kind {
        Kind::Dir => "Folder",
        Kind::Other if entry.symlink => "Broken link",
        Kind::Other => "Special",
        Kind::File => category_of(db.for_name(&entry.name), entry.extension().as_deref(), entry.executable),
    }
}

fn category_of(mime: Option<&str>, extension: Option<&str>, executable: bool) -> &'static str {
    // Subtitles are text to the type database, but they go with a video, not with code.
    const SUBTITLES: &[&str] = &["application/x-subrip", "text/vtt", "text/x-ssa", "text/x-microdvd"];
    if mime.is_some_and(|mime| SUBTITLES.contains(&mime))
        || matches!(extension, Some("srt" | "vtt" | "ass" | "ssa" | "sbv"))
    {
        return "Subtitle";
    }
    let filtered = mime.and_then(filter_of).map(|filter| match filter {
        Filter::Images => "Image",
        Filter::Videos => "Video",
        Filter::Audio => "Audio",
        Filter::Documents => "Document",
        Filter::Archives => "Archive",
        Filter::Code => "Code",
        Filter::All | Filter::Folders => "File",
    });
    match (filtered, mime) {
        (Some(category), _) => category,
        (None, Some(mime)) if mime.starts_with("font/") || mime.starts_with("application/x-font") => "Font",
        (None, Some("application/x-iso9660-image" | "application/x-raw-disk-image" | "application/x-cd-image")) => {
            "Disk image"
        }
        _ if executable => "Program",
        _ => "File",
    }
}

/// Fills in what kind of file each entry is, for the Type column and the order by type.
pub fn name_types(entries: &mut [Entry], db: &MimeDb) {
    for entry in entries {
        name_type(entry, db);
    }
}

pub fn name_type(entry: &mut Entry, db: &MimeDb) {
    entry.type_name = type_name(entry, db);
    entry.category = category(entry, db);
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SortKey {
    #[default]
    Name,
    Size,
    Type,
    Extension,
    Modified,
    Created,
}

impl SortKey {
    pub const ALL: [SortKey; 6] =
        [SortKey::Name, SortKey::Extension, SortKey::Type, SortKey::Size, SortKey::Modified, SortKey::Created];

    pub fn label(self) -> &'static str {
        match self {
            SortKey::Name => "Name",
            SortKey::Size => "Size",
            SortKey::Type => "Type",
            SortKey::Extension => "Extension",
            SortKey::Modified => "Modified",
            SortKey::Created => "Created",
        }
    }

    /// The word kept for it in the layout file.
    pub fn word(self) -> &'static str {
        match self {
            SortKey::Name => "name",
            SortKey::Size => "size",
            SortKey::Type => "type",
            SortKey::Extension => "extension",
            SortKey::Modified => "modified",
            SortKey::Created => "created",
        }
    }

    pub fn from_word(word: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|key| key.word() == word)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Sort {
    pub key: SortKey,
    pub descending: bool,
}

/// Folders and files are ordered together by the key, so the newest file can come before a
/// folder. Only by type or extension do folders come first, as a type of their own, whichever
/// way the types run. Within a type, files go by the kind of it, then by extension.
pub fn sort_entries(entries: &mut [Entry], sort: Sort) {
    entries.sort_by(|a, b| {
        let by_kind = matches!(sort.key, SortKey::Type | SortKey::Extension);
        let folders = if by_kind { b.is_dir().cmp(&a.is_dir()) } else { Ordering::Equal };
        folders.then_with(|| {
            let order = match sort.key {
                SortKey::Name => Ordering::Equal,
                SortKey::Size => a.size.cmp(&b.size),
                SortKey::Type => natural_cmp(a.category, b.category)
                    .then_with(|| natural_cmp(&a.type_name, &b.type_name))
                    .then_with(|| extension_cmp(a, b)),
                SortKey::Extension => extension_cmp(a, b),
                SortKey::Modified => a.modified.cmp(&b.modified),
                SortKey::Created => a.created.cmp(&b.created),
            }
            .then_with(|| natural_cmp(&a.name, &b.name));
            if sort.descending { order.reverse() } else { order }
        })
    });
}

/// Extensions in order, `TXT` with `txt`: those the same but for case go by name.
fn extension_cmp(a: &Entry, b: &Entry) -> Ordering {
    let (a, b) = (a.extension_as_named(), b.extension_as_named());
    if a.eq_ignore_ascii_case(b) { Ordering::Equal } else { natural_cmp(a, b) }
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
    fn windows_hides_by_its_attribute() {
        assert!(hidden_in(0x2u32.to_be_bytes()), "hidden");
        assert!(hidden_in(0x16u32.to_be_bytes()), "hidden, system, folder: $RECYCLE.BIN");
        assert!(!hidden_in(0x10u32.to_be_bytes()), "a plain folder");
        assert!(!hidden_in(0x24u32.to_be_bytes()), "system and archive, but not hidden");
        assert!(!hidden_by_windows(Path::new("/proc/self")), "no attribute is no attribute");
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

        assert_eq!(names(&entries), [".env", "a.txt", "broken", "link", "src"]);
        let by = |n: &str| entries.iter().find(|e| e.name == n).unwrap();
        assert!(by("link").is_dir() && by("link").symlink);
        assert_eq!(by("a.txt").size, 5);
        assert!(by(".env").hidden);
        assert_eq!(by("broken").kind, Kind::Other);
    }

    #[test]
    fn folders_come_first_only_by_type() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir(dir.path().join("b")).unwrap();
        fs::write(dir.path().join("small.txt"), "1").unwrap();
        fs::write(dir.path().join("big.png"), "1234567").unwrap();
        let mut entries = read_dir(dir.path()).unwrap();
        let mut db = MimeDb::default();
        db.add("50:image/png:*.png\n50:text/plain:*.txt\n");
        name_types(&mut entries, &db);
        // A folder holds nothing of its own, so it goes with the smallest files.
        sort_entries(&mut entries, Sort { key: SortKey::Size, descending: true });
        assert_eq!(names(&entries), ["big.png", "small.txt", "b"]);
        sort_entries(&mut entries, Sort { key: SortKey::Name, descending: false });
        assert_eq!(names(&entries), ["b", "big.png", "small.txt"]);
        for descending in [false, true] {
            sort_entries(&mut entries, Sort { key: SortKey::Type, descending });
            assert_eq!(entries[0].name, "b", "folders first either way");
        }
        let by = |n: &str| entries.iter().find(|e| e.name == n).unwrap().type_name.clone();
        assert_eq!(by("b"), "Folder");
        assert!(!by("big.png").is_empty());
    }

    #[test]
    fn names_types_the_database_doesnt_know() {
        let db = MimeDb::default();
        let file = |name: &str| Entry { name: name.into(), ..entry(name) };
        assert_eq!(type_name(&file("notes.xyz"), &db), "XYZ file");
        assert_eq!(type_name(&file("Makefile"), &db), "File");
    }

    #[test]
    fn orders_by_when_files_were_made() {
        let mut entries: Vec<Entry> = ["old", "new", "unknown"].iter().map(|n| entry(n)).collect();
        entries[0].created = Some(SystemTime::UNIX_EPOCH);
        entries[1].created = Some(SystemTime::now());
        sort_entries(&mut entries, Sort { key: SortKey::Created, descending: true });
        assert_eq!(names(&entries), ["new", "old", "unknown"]);
    }

    fn entry(name: &str) -> Entry {
        Entry {
            name: name.into(),
            path: name.into(),
            kind: Kind::File,
            size: 0,
            modified: None,
            created: None,
            type_name: String::new(),
            category: "",
            hidden: false,
            symlink: false,
            executable: false,
        }
    }

    #[test]
    fn extensions() {
        assert_eq!(entry("Photo.JPG").extension().as_deref(), Some("jpg"));
        assert_eq!(entry(".bashrc").extension(), None);
        assert_eq!(entry(".config.toml").extension().as_deref(), Some("toml"));
        assert_eq!(entry("Makefile").extension(), None);
        assert_eq!(entry("trailing.").extension(), None);
        let folder = Entry { kind: Kind::Dir, ..entry("photos.2024") };
        assert_eq!(folder.extension(), None, "a folder's dot is part of its name");
    }

    #[test]
    fn puts_files_in_categories() {
        let mut db = MimeDb::default();
        db.add("50:image/jpeg:*.jpg\n50:text/markdown:*.md\n50:video/mp4:*.mp4\n50:application/x-subrip:*.srt\n");
        db.add("50:text/vtt:*.vtt\n50:font/ttf:*.ttf\n50:application/zip:*.zip\n50:text/x-rust:*.rs\n");
        let category = |name: &str| self::category(&entry(name), &db);
        assert_eq!(category("cover.jpg"), "Image");
        assert_eq!(category("publish.md"), "Document");
        assert_eq!(category("video.mp4"), "Video");
        assert_eq!(category("captions.srt"), "Subtitle");
        assert_eq!(category("captions.vtt"), "Subtitle", "text to the database, but a subtitle");
        assert_eq!(category("captions.ass"), "Subtitle", "by its extension alone");
        assert_eq!(category("Font.ttf"), "Font");
        assert_eq!(category("backup.zip"), "Archive");
        assert_eq!(category("main.rs"), "Code");
        assert_eq!(category("Makefile"), "File");
        assert_eq!(self::category(&Entry { executable: true, ..entry("run") }, &db), "Program");
        assert_eq!(self::category(&Entry { kind: Kind::Dir, ..entry("src") }, &db), "Folder");
    }

    #[test]
    fn orders_by_extension_and_by_category() {
        let mut db = MimeDb::default();
        db.add("50:image/png:*.png\n50:image/jpeg:*.jpg\n50:text/plain:*.txt\n");
        let mut entries: Vec<Entry> = ["b.txt", "a.png", "c.jpg", "d.TXT"].iter().map(|n| entry(n)).collect();
        entries.push(Entry { kind: Kind::Dir, ..entry("z") });
        name_types(&mut entries, &db);
        sort_entries(&mut entries, Sort { key: SortKey::Extension, descending: false });
        assert_eq!(names(&entries), ["z", "c.jpg", "a.png", "b.txt", "d.TXT"], "folders first, case aside");
        sort_entries(&mut entries, Sort { key: SortKey::Type, descending: false });
        assert_eq!(names(&entries), ["z", "b.txt", "d.TXT", "c.jpg", "a.png"], "documents, then images");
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
}
