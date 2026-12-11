//! The sidebar's places: the user's folders, their GTK bookmarks, and mounted drives.

use std::{
    fs,
    path::{Component, Path, PathBuf},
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
    Root,
    Trash,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Place {
    pub label: String,
    pub path: PathBuf,
    pub kind: PlaceKind,
}

#[derive(Clone, Debug, Default)]
pub struct Places {
    pub folders: Vec<Place>,
    pub bookmarks: Vec<Place>,
    pub drives: Vec<Place>,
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
    let mountinfo = fs::read_to_string("/proc/self/mountinfo").unwrap_or_default();
    let user = std::env::var("USER").unwrap_or_default();

    let mut folders = vec![Place { label: "Home".into(), path: home.clone(), kind: PlaceKind::Home }];
    folders.extend(user_folders(&user_dirs, &home).into_iter().filter(|p| p.path.is_dir()));
    let trash = trash_files();
    folders.push(Place { label: "Trash".into(), path: trash, kind: PlaceKind::Trash });

    // A bookmark that repeats a folder above would only list it twice.
    let bookmarks =
        parse_bookmarks(&bookmarks).into_iter().filter(|b| !folders.iter().any(|f| f.path == b.path)).collect();

    let mut drives = parse_mounts(&mountinfo, &user);
    drives.insert(0, Place { label: "File System".into(), path: "/".into(), kind: PlaceKind::Root });

    Places { folders, bookmarks, drives }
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
            (normalized != home).then(|| Place { label: label.to_string(), path, kind: *kind })
        })
        .collect()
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
            Some(Place { label, path, kind: PlaceKind::Bookmark })
        })
        .collect()
}

/// Removable and manually mounted drives: whatever is mounted under the user's media folder,
/// `/media` or `/mnt`. System mounts (`/boot`, `/home`, tmpfs) stay out of the sidebar.
fn parse_mounts(mountinfo: &str, user: &str) -> Vec<Place> {
    let media = PathBuf::from(format!("/run/media/{user}"));
    let mut drives: Vec<Place> = mountinfo
        .lines()
        .filter_map(|line| {
            // Field 5 is the mount point, with spaces and other bytes escaped as octal.
            let path = path_from_bytes(decode_escapes(line.split(' ').nth(4)?, b'\\', 3, 8));
            let mine = (!user.is_empty() && path.starts_with(&media) && path != media)
                || path.starts_with("/media/")
                || path.starts_with("/mnt/");
            let label = path.file_name()?.to_string_lossy().into_owned();
            mine.then_some(Place { label, path, kind: PlaceKind::Drive })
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

/// A path typed into the address bar: `~` is home, a `file://` URI is decoded, and a relative
/// path starts from `base`. `.` and `..` are resolved by name, as a shell's `cd` does.
pub fn resolve_typed(typed: &str, base: &Path, home: &Path) -> PathBuf {
    let typed = typed.trim();
    let raw = if let Some(uri) = typed.strip_prefix("file://") {
        crate::ops::percent_decode(uri).unwrap_or_else(|| PathBuf::from(typed))
    } else if typed == "~" {
        home.to_path_buf()
    } else if let Some(rest) = typed.strip_prefix("~/") {
        home.join(rest)
    } else {
        PathBuf::from(typed)
    };
    let joined = if raw.is_absolute() { raw } else { base.join(raw) };
    let mut resolved = PathBuf::new();
    for part in joined.components() {
        match part {
            Component::ParentDir => {
                resolved.pop();
            }
            Component::CurDir => {}
            other => resolved.push(other),
        }
    }
    resolved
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
                    92 36 8:36 / /mnt/backup rw - ext4 /dev/sdd1 rw\n";
        let drives = parse_mounts(info, "u");
        let got: Vec<_> = drives.iter().map(|p| p.label.as_str()).collect();
        assert_eq!(got, ["My HD", "backup"]);
    }

    #[test]
    fn typed_paths() {
        let base = Path::new("/home/u/www/projeto");
        let home = Path::new("/home/u");
        let resolve = |typed| resolve_typed(typed, base, home);
        assert_eq!(resolve("~"), PathBuf::from("/home/u"));
        assert_eq!(resolve("~/Música/rock "), PathBuf::from("/home/u/Música/rock"));
        assert_eq!(resolve("src/ui"), PathBuf::from("/home/u/www/projeto/src/ui"));
        assert_eq!(resolve(".."), PathBuf::from("/home/u/www"));
        assert_eq!(resolve("/etc/../usr/./share"), PathBuf::from("/usr/share"));
        assert_eq!(resolve("/.."), PathBuf::from("/"));
        assert_eq!(resolve("file:///home/u/Meus%20Documentos"), PathBuf::from("/home/u/Meus Documentos"));
    }
}
