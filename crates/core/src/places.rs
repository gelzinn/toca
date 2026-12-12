//! The sidebar's places: the user's folders, their GTK bookmarks, and mounted drives.

use std::{
    ffi::OsStr,
    fs, io,
    os::unix::ffi::OsStrExt,
    path::{Path, PathBuf},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlaceKind {
    Home,
    Documents,
    Downloads,
    Pictures,
    Videos,
    Music,
    Bookmark,
    Drive,
    /// A cloud account, mounted through rclone.
    Cloud,
    Root,
    Trash,
}

impl PlaceKind {
    /// The folders Places can list, in the order they come at first.
    pub const FOLDERS: [PlaceKind; 7] = [
        PlaceKind::Home,
        PlaceKind::Documents,
        PlaceKind::Downloads,
        PlaceKind::Pictures,
        PlaceKind::Videos,
        PlaceKind::Music,
        PlaceKind::Trash,
    ];

    fn word(self) -> &'static str {
        match self {
            PlaceKind::Home => "home",
            PlaceKind::Documents => "documents",
            PlaceKind::Downloads => "downloads",
            PlaceKind::Pictures => "pictures",
            PlaceKind::Videos => "videos",
            PlaceKind::Music => "music",
            PlaceKind::Trash => "trash",
            PlaceKind::Bookmark => "bookmark",
            PlaceKind::Drive => "drive",
            PlaceKind::Cloud => "cloud",
            PlaceKind::Root => "root",
        }
    }
}

/// How Places is arranged: the order its folders come in, and whether each is shown.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Arrangement([(PlaceKind, bool); 7]);

impl Default for Arrangement {
    fn default() -> Self {
        Self(PlaceKind::FOLDERS.map(|kind| (kind, true)))
    }
}

impl Arrangement {
    /// Reads the folders' names in order, a hidden one with a dash before it. A name it doesn't
    /// know is skipped, and a folder it doesn't name comes after the others, shown.
    pub fn parse(text: &str) -> Self {
        let mut named: Vec<(PlaceKind, bool)> = Vec::new();
        for word in text.split(',').map(str::trim) {
            let (word, shown) = match word.strip_prefix('-') {
                Some(word) => (word, false),
                None => (word, true),
            };
            if let Some(kind) = PlaceKind::FOLDERS.into_iter().find(|kind| kind.word() == word)
                && !named.iter().any(|(seen, _)| *seen == kind)
            {
                named.push((kind, shown));
            }
        }
        for kind in PlaceKind::FOLDERS {
            if !named.iter().any(|(seen, _)| *seen == kind) {
                named.push((kind, true));
            }
        }
        let mut arrangement = Self::default();
        arrangement.0.copy_from_slice(&named);
        arrangement
    }

    pub fn words(self) -> String {
        let words: Vec<String> =
            self.0.iter().map(|(kind, shown)| format!("{}{}", if *shown { "" } else { "-" }, kind.word())).collect();
        words.join(",")
    }

    pub fn shows(self, kind: PlaceKind) -> bool {
        self.0.iter().any(|&(other, shown)| other == kind && shown)
    }

    /// Hides the folder if it's shown, and shows it if it's hidden.
    pub fn toggle(&mut self, kind: PlaceKind) {
        if let Some((_, shown)) = self.0.iter_mut().find(|(other, _)| *other == kind) {
            *shown = !*shown;
        }
    }

    /// Moves `kind` to where `target` is, which moves over to make room.
    pub fn move_to(&mut self, kind: PlaceKind, target: PlaceKind) {
        let position = |kind| self.0.iter().position(|(other, _)| *other == kind);
        let (Some(from), Some(to)) = (position(kind), position(target)) else { return };
        let mut order = self.0.to_vec();
        let moved = order.remove(from);
        order.insert(to, moved);
        self.0.copy_from_slice(&order);
    }

    /// `folders` in this order, each with whether it's shown.
    pub fn order(self, folders: &[Place]) -> Vec<(Place, bool)> {
        self.0
            .iter()
            .filter_map(|&(kind, shown)| {
                folders.iter().find(|place| place.kind == kind).map(|place| (place.clone(), shown))
            })
            .collect()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Place {
    pub label: String,
    pub path: PathBuf,
    pub kind: PlaceKind,
    /// A drive that can be unplugged, which looks like one.
    pub removable: bool,
}

#[derive(Clone, Debug, Default)]
pub struct Places {
    pub folders: Vec<Place>,
    pub bookmarks: Vec<Place>,
    pub drives: Vec<Place>,
    /// The bookmarks and drives the sidebar leaves out, and whether it lists unmounted drives.
    pub sidebar: crate::sidebar::Sidebar,
}

pub fn home() -> PathBuf {
    std::env::var_os("HOME").map(PathBuf::from).unwrap_or_else(|| "/".into())
}

fn config_home() -> PathBuf {
    std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .unwrap_or_else(|| home().join(".config"))
}

pub fn trash_files() -> PathBuf {
    std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .unwrap_or_else(|| home().join(".local/share"))
        .join("Trash/files")
}

/// Everything the sidebar lists, read fresh: bookmarks and mounts change while the app runs.
pub fn load() -> Places {
    let home = home();
    let user_dirs = fs::read_to_string(config_home().join("user-dirs.dirs")).unwrap_or_default();
    let bookmarks = fs::read_to_string(config_home().join("gtk-3.0/bookmarks")).unwrap_or_default();
    let mountinfo = crate::mounts::mountinfo();
    let user = std::env::var("USER").unwrap_or_default();

    let mut folders = vec![Place { label: "Home".into(), path: home.clone(), kind: PlaceKind::Home, removable: false }];
    folders.extend(user_folders(&user_dirs, &home).into_iter().filter(|p| p.path.is_dir()));
    let trash = trash_files();
    folders.push(Place { label: "Trash".into(), path: trash, kind: PlaceKind::Trash, removable: false });

    // A bookmark that repeats a folder above would only list it twice.
    let bookmarks =
        parse_bookmarks(&bookmarks).into_iter().filter(|b| !folders.iter().any(|f| f.path == b.path)).collect();

    let mut drives = parse_mounts(&mountinfo, &user);
    drives.insert(0, Place { label: "File System".into(), path: "/".into(), kind: PlaceKind::Root, removable: false });
    arrange_drives(&mut drives, &fs::read(drives_file()).unwrap_or_default());

    Places { folders, bookmarks, drives, sidebar: crate::sidebar::Sidebar::load() }
}

/// The user's Downloads folder, where user-dirs.dirs puts it.
pub fn downloads() -> PathBuf {
    let home = home();
    let user_dirs = fs::read_to_string(config_home().join("user-dirs.dirs")).unwrap_or_default();
    user_folders(&user_dirs, &home)
        .into_iter()
        .find(|place| place.kind == PlaceKind::Downloads)
        .map_or_else(|| home.join("Downloads"), |place| place.path)
}

/// The standard folders from `user-dirs.dirs`, in a fixed order. Entries that point at the home
/// folder itself (a common way to switch one off) are skipped.
fn user_folders(text: &str, home: &Path) -> Vec<Place> {
    const KNOWN: [(&str, &str, PlaceKind); 5] = [
        ("XDG_DOCUMENTS_DIR", "Documents", PlaceKind::Documents),
        ("XDG_DOWNLOAD_DIR", "Downloads", PlaceKind::Downloads),
        ("XDG_PICTURES_DIR", "Pictures", PlaceKind::Pictures),
        ("XDG_VIDEOS_DIR", "Videos", PlaceKind::Videos),
        ("XDG_MUSIC_DIR", "Music", PlaceKind::Music),
    ];
    KNOWN
        .iter()
        .filter_map(|(key, label, kind)| {
            let value = text.lines().find_map(|line| {
                let (k, v) = line.trim().split_once('=')?;
                (k.trim() == *key).then(|| v.trim().trim_matches('"').to_string())
            })?;
            let path = match value.strip_prefix("$HOME") {
                Some(rest) => home.join(rest.trim_start_matches('/')),
                None => PathBuf::from(value),
            };
            let normalized: PathBuf = path.components().collect();
            (normalized != home).then(|| Place { label: label.to_string(), path, kind: *kind, removable: false })
        })
        .collect()
}

/// GTK's bookmarks file, which file managers and the desktop's file choosers share.
pub fn bookmarks_file() -> PathBuf {
    config_home().join("gtk-3.0/bookmarks")
}

/// Whether `dir` is among the bookmarks.
pub fn is_bookmarked(dir: &Path) -> bool {
    fs::read_to_string(bookmarks_file())
        .is_ok_and(|text| text.lines().any(|line| bookmark_path(line).as_deref() == Some(dir)))
}

/// Where a folder goes among the bookmarks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Spot<'a> {
    End,
    Before(&'a Path),
    After(&'a Path),
}

/// What putting a folder in the bookmarks did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Put {
    Added,
    /// It was a bookmark already, somewhere else.
    Moved,
}

/// Puts `dir` among the bookmarks at `spot`, or moves it there when it's one already; None
/// when nothing changed, as for a bookmark put at the end.
pub fn put_bookmark(dir: &Path, spot: Spot) -> io::Result<Option<Put>> {
    let mut put = None;
    change_bookmarks(|text| {
        let (changed, how) = with_bookmark(text, dir, spot)?;
        put = Some(how);
        Some(changed)
    })?;
    Ok(put)
}

/// Moves the bookmark for `dir` to where the one for `target` is, which moves over to make
/// room; false when either isn't there.
pub fn move_bookmark(dir: &Path, target: &Path) -> io::Result<bool> {
    change_bookmarks(|text| moved_bookmark(text, dir, target))
}

fn moved_bookmark(text: &str, dir: &Path, target: &Path) -> Option<String> {
    let mut lines: Vec<&str> = text.lines().collect();
    let position = |dir| lines.iter().position(|line| bookmark_path(line).as_deref() == Some(dir));
    let (from, to) = (position(dir)?, position(target)?);
    if from == to {
        return None;
    }
    let line = lines.remove(from);
    lines.insert(to, line);
    Some(lines.iter().map(|line| format!("{line}\n")).collect())
}

/// Where the order the drives were put in is kept: a mount point a line.
fn drives_file() -> PathBuf {
    crate::store::state_dir().join("drives")
}

/// Puts the drives in the order kept in `order`; those it doesn't name, as a drive plugged in
/// for the first time, come after the others as they were.
fn arrange_drives(drives: &mut [Place], order: &[u8]) {
    let order: Vec<&Path> = order.split(|&byte| byte == b'\n').map(|line| Path::new(OsStr::from_bytes(line))).collect();
    drives.sort_by_key(|drive| order.iter().position(|path| *path == drive.path).unwrap_or(usize::MAX));
}

/// Moves the drive at `dir` to where the one at `target` is in `drives`, as the sidebar lists
/// them now, and keeps the order. Drives not plugged in now keep their place after these.
pub fn move_drive(drives: &[Place], dir: &Path, target: &Path) -> io::Result<()> {
    let mut paths: Vec<&Path> = drives.iter().map(|drive| drive.path.as_path()).collect();
    let position = |paths: &[&Path], dir| paths.iter().position(|path| *path == dir);
    let (Some(from), Some(to)) = (position(&paths, dir), position(&paths, target)) else { return Ok(()) };
    let moved = paths.remove(from);
    paths.insert(to, moved);
    let file = drives_file();
    let kept = fs::read(&file).unwrap_or_default();
    let mut text = Vec::new();
    let away = kept.split(|&byte| byte == b'\n').map(|line| Path::new(OsStr::from_bytes(line)));
    for path in paths.iter().copied().chain(away.filter(|path| !path.as_os_str().is_empty() && !paths.contains(path))) {
        let bytes = path.as_os_str().as_bytes();
        if !bytes.contains(&b'\n') {
            text.extend_from_slice(bytes);
            text.push(b'\n');
        }
    }
    crate::store::replace(&file, text)
}

/// Takes `dir` out of the bookmarks; false when it wasn't there.
pub fn remove_bookmark(dir: &Path) -> io::Result<bool> {
    change_bookmarks(|text| without_bookmark(text, dir))
}

/// Rewrites the bookmarks file as `change` has it, when it changes anything. A file kept
/// elsewhere and linked in, as dotfiles are, is written where it is.
fn change_bookmarks(change: impl FnOnce(&str) -> Option<String>) -> io::Result<bool> {
    let file = bookmarks_file();
    let file = fs::canonicalize(&file).unwrap_or(file);
    let text = match fs::read_to_string(&file) {
        Ok(text) => text,
        Err(e) if e.kind() == io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(e),
    };
    let Some(changed) = change(&text) else { return Ok(false) };
    crate::store::replace(&file, changed)?;
    Ok(true)
}

/// `text` with a line for `dir` at its end, unless one is there already. The other lines stay
/// as they are, labels and remote places too.
fn with_bookmark(text: &str, dir: &Path, spot: Spot) -> Option<(String, Put)> {
    let mut lines: Vec<String> = text.lines().map(str::to_string).collect();
    let line_of =
        |lines: &[String], dir: &Path| lines.iter().position(|line| bookmark_path(line).as_deref() == Some(dir));
    let had = line_of(&lines, dir);
    let line = match (had, spot) {
        (Some(_), Spot::End) => return None,
        (_, Spot::Before(beside) | Spot::After(beside)) if beside == dir => return None,
        // A bookmark moved keeps its line, and with it the label it may have.
        (Some(at), _) => lines.remove(at),
        (None, _) => crate::thumbnails::uri(dir),
    };
    let at = match spot {
        Spot::End => lines.len(),
        Spot::Before(beside) => line_of(&lines, beside).unwrap_or(lines.len()),
        Spot::After(beside) => line_of(&lines, beside).map_or(lines.len(), |at| at + 1),
    };
    if had == Some(at) {
        return None;
    }
    lines.insert(at, line);
    let how = if had.is_some() { Put::Moved } else { Put::Added };
    Some((lines.iter().map(|line| format!("{line}\n")).collect(), how))
}

/// `text` without the lines for `dir`, if it had any.
fn without_bookmark(text: &str, dir: &Path) -> Option<String> {
    let kept: Vec<&str> = text.lines().filter(|line| bookmark_path(line).as_deref() != Some(dir)).collect();
    (kept.len() != text.lines().count()).then(|| kept.iter().map(|line| format!("{line}\n")).collect())
}

/// The local folder a line of the bookmarks file points at.
fn bookmark_path(line: &str) -> Option<PathBuf> {
    let uri = line.trim().split(' ').next()?;
    Some(path_from_bytes(decode_escapes(uri.strip_prefix("file://")?, b'%', 2, 16)))
}

/// GTK's bookmarks file: one `file://` URI per line, percent-encoded, with an optional label.
fn parse_bookmarks(text: &str) -> Vec<Place> {
    text.lines()
        .filter_map(|line| {
            let line = line.trim();
            let (uri, label) = match line.split_once(' ') {
                Some((uri, label)) => (uri, Some(label.trim())),
                None => (line, None),
            };
            let path = path_from_bytes(decode_escapes(uri.strip_prefix("file://")?, b'%', 2, 16));
            let label = label
                .filter(|l| !l.is_empty())
                .map(str::to_string)
                .or_else(|| path.file_name().map(|n| n.to_string_lossy().into_owned()))
                .unwrap_or_else(|| path.display().to_string());
            Some(Place { label, path, kind: PlaceKind::Bookmark, removable: false })
        })
        .collect()
}

/// Removable and manually mounted drives: whatever is mounted under the user's media folder,
/// `/media` or `/mnt`, and cloud accounts rclone mounted anywhere. System mounts (`/boot`,
/// `/home`, tmpfs) stay out of the sidebar.
fn parse_mounts(mountinfo: &str, user: &str) -> Vec<Place> {
    let media = PathBuf::from(format!("/run/media/{user}"));
    let mut drives: Vec<Place> = mountinfo
        .lines()
        .filter_map(|line| {
            // Field 5 is the mount point, with spaces and other bytes escaped as octal; the
            // filesystem's type comes first past the " - ".
            let path = path_from_bytes(decode_escapes(line.split(' ').nth(4)?, b'\\', 3, 8));
            let (fs_type, source) = line.split_once(" - ").map_or(("", ""), |(_, rest)| {
                let mut fields = rest.split(' ');
                (fields.next().unwrap_or(""), fields.next().unwrap_or(""))
            });
            let cloud = crate::mounts::is_cloud(fs_type);
            let mine = cloud
                || (!user.is_empty() && path.starts_with(&media) && path != media)
                || path.starts_with("/media/")
                || path.starts_with("/mnt/");
            let label = path.file_name()?.to_string_lossy().into_owned();
            let kind = if cloud { PlaceKind::Cloud } else { PlaceKind::Drive };
            let removable = mine && !cloud && crate::drives::is_removable(Path::new(source));
            mine.then_some(Place { label, path, kind, removable })
        })
        .collect();
    drives.dedup_by(|a, b| a.path == b.path);
    drives
}

/// Decodes `marker` followed by exactly `digits` digits in `radix` into one byte, the way both
/// URIs (`%20`) and mountinfo (`\040`) escape a path. Works on bytes, so a path that isn't UTF-8
/// decodes to its exact bytes and a stray marker is kept as it is.
pub(crate) fn decode_escapes(s: &str, marker: u8, digits: usize, radix: u32) -> Vec<u8> {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == marker && i + digits < bytes.len() {
            let value = bytes[i + 1..=i + digits]
                .iter()
                .try_fold(0u32, |acc, &b| (b as char).to_digit(radix).map(|d| acc * radix + d));
            if let Some(byte) = value.and_then(|v| u8::try_from(v).ok()) {
                out.push(byte);
                i += digits + 1;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    out
}

pub(crate) fn path_from_bytes(bytes: Vec<u8>) -> PathBuf {
    use std::os::unix::ffi::OsStringExt;
    PathBuf::from(std::ffi::OsString::from_vec(bytes))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn user_dirs_skip_home_and_expand() {
        let text = "XDG_DESKTOP_DIR=\"$HOME/\"\nXDG_DOWNLOAD_DIR=\"$HOME/Downloads\"\n\
                    XDG_MUSIC_DIR=\"$HOME/\"\nXDG_PICTURES_DIR=\"/data/Fotos\"\n";
        let places = user_folders(text, Path::new("/home/u"));
        let got: Vec<_> = places.iter().map(|p| (p.label.as_str(), p.path.to_str().unwrap())).collect();
        assert_eq!(got, [("Downloads", "/home/u/Downloads"), ("Pictures", "/data/Fotos")]);
    }

    #[test]
    fn bookmarks_decode_and_label() {
        let text = "file:///work ssd\nfile:///home/u/My%20Stuff\n\nsftp://host/x remote\n";
        let places = parse_bookmarks(text);
        let got: Vec<_> = places.iter().map(|p| (p.label.as_str(), p.path.to_str().unwrap())).collect();
        assert_eq!(got, [("ssd", "/work"), ("My Stuff", "/home/u/My Stuff")]);
    }

    #[test]
    fn adds_and_removes_bookmarks_keeping_the_rest() {
        let text = "file:///work ssd\nsftp://host/x remote";
        let add = |text: &str, dir: &str| with_bookmark(text, Path::new(dir), Spot::End).map(|(text, _)| text);
        let added = add(text, "/home/u/My Stuff").unwrap();
        assert_eq!(added, "file:///work ssd\nsftp://host/x remote\nfile:///home/u/My%20Stuff\n");
        assert_eq!(add(&added, "/home/u/My Stuff"), None, "there already");
        assert_eq!(add(&added, "/work"), None, "there already, with a label");
        assert_eq!(add("", "/a").unwrap(), "file:///a\n");
        let removed = without_bookmark(&added, Path::new("/work")).unwrap();
        assert_eq!(removed, "sftp://host/x remote\nfile:///home/u/My%20Stuff\n");
        assert_eq!(without_bookmark(&removed, Path::new("/work")), None);
    }

    #[test]
    fn escapes_keep_bytes_and_stray_markers() {
        assert_eq!(decode_escapes("a%2", b'%', 2, 16), b"a%2");
        assert_eq!(decode_escapes("%C3%A1%zz", b'%', 2, 16), "á%zz".as_bytes());
        assert_eq!(decode_escapes("bad%FF", b'%', 2, 16), b"bad\xff");
        assert_eq!(decode_escapes("ação\\040x", b'\\', 3, 8), "ação x".as_bytes());
    }

    #[test]
    fn mounts_keep_only_user_drives() {
        let info = "36 1 0:32 / / rw - btrfs /dev/x rw\n\
                    90 36 8:34 / /run/media/u/My\\040HD rw - ntfs3 /dev/sdc2 rw\n\
                    91 36 8:35 / /boot rw - vfat /dev/sda1 rw\n\
                    92 36 8:36 / /mnt/backup rw - ext4 /dev/sdd1 rw\n\
                    93 36 0:70 / /run/user/1000/toca/cloud/Google\\040Drive rw - fuse.rclone gdrive: rw\n";
        let drives = parse_mounts(info, "u");
        let got: Vec<_> = drives.iter().map(|p| (p.label.as_str(), p.kind)).collect();
        assert_eq!(
            got,
            [("My HD", PlaceKind::Drive), ("backup", PlaceKind::Drive), ("Google Drive", PlaceKind::Cloud)]
        );
    }

    #[test]
    fn puts_a_bookmark_beside_another() {
        let text = "file:///a A\nsftp://host/x\nfile:///b\n";
        let put = |text: &str, dir: &str, spot| with_bookmark(text, Path::new(dir), spot);
        let (before, how) = put(text, "/new", Spot::Before(Path::new("/b"))).unwrap();
        assert_eq!((before.as_str(), how), ("file:///a A\nsftp://host/x\nfile:///new\nfile:///b\n", Put::Added));
        let (after, _) = put(text, "/new", Spot::After(Path::new("/a"))).unwrap();
        assert_eq!(after, "file:///a A\nfile:///new\nsftp://host/x\nfile:///b\n");
        let (moved, how) = put(text, "/a", Spot::After(Path::new("/b"))).unwrap();
        assert_eq!((moved.as_str(), how), ("sftp://host/x\nfile:///b\nfile:///a A\n", Put::Moved), "label kept");
        assert_eq!(put(text, "/a", Spot::Before(Path::new("/a"))), None, "beside itself");
        assert_eq!(put("file:///a\nfile:///b\n", "/a", Spot::Before(Path::new("/b"))), None, "where it is already");
        let (gone, _) = put(text, "/new", Spot::Before(Path::new("/gone"))).unwrap();
        assert!(gone.ends_with("file:///new\n"), "a bookmark taken away meanwhile: at the end");
    }

    #[test]
    fn moves_bookmarks_and_drives() {
        let text = "file:///a A\nsftp://host/x\nfile:///b\nfile:///c%20d\n";
        let moved = moved_bookmark(text, Path::new("/c d"), Path::new("/a")).unwrap();
        assert_eq!(moved, "file:///c%20d\nfile:///a A\nsftp://host/x\nfile:///b\n", "labels and remote places stay");
        let back = moved_bookmark(&moved, Path::new("/c d"), Path::new("/b")).unwrap();
        assert_eq!(back, text);
        assert_eq!(moved_bookmark(text, Path::new("/gone"), Path::new("/a")), None);

        let drive =
            |path: &str| Place { label: path.into(), path: path.into(), kind: PlaceKind::Drive, removable: false };
        let mut drives = [drive("/"), drive("/run/media/me/HD"), drive("/mnt/new"), drive("/run/media/me/USB")];
        arrange_drives(&mut drives, b"/run/media/me/USB\n/away\n/\n");
        let paths: Vec<_> = drives.iter().map(|drive| drive.label.as_str()).collect();
        assert_eq!(paths, ["/run/media/me/USB", "/", "/run/media/me/HD", "/mnt/new"], "the others after, as they were");
    }

    #[test]
    fn arranges_places() {
        use PlaceKind::*;
        let place = |kind, label: &str| Place {
            label: label.into(),
            path: PathBuf::from(format!("/{label}")),
            kind,
            removable: false,
        };
        let folders = [place(Home, "Home"), place(Downloads, "Downloads"), place(Trash, "Trash")];
        let labels = |arrangement: Arrangement| -> Vec<String> {
            arrangement
                .order(&folders)
                .into_iter()
                .map(|(place, shown)| format!("{}{}", if shown { "" } else { "-" }, place.label))
                .collect()
        };

        let mut arrangement = Arrangement::parse("trash, -downloads, nothing, trash");
        assert_eq!(labels(arrangement), ["Trash", "-Downloads", "Home"], "the rest after, shown");
        assert!(!arrangement.shows(Downloads) && arrangement.shows(Home) && arrangement.shows(Music));
        assert_eq!(Arrangement::parse(&arrangement.words()), arrangement);

        arrangement.toggle(Downloads);
        arrangement.move_to(Home, Trash);
        assert_eq!(labels(arrangement), ["Home", "Trash", "Downloads"], "up, before it");
        arrangement.move_to(Home, Downloads);
        assert_eq!(labels(arrangement), ["Trash", "Downloads", "Home"], "down, after it");
        assert_eq!(Arrangement::parse(""), Arrangement::default());
    }
}
