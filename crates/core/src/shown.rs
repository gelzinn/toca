//! What other programs ask the file manager to show, through `org.freedesktop.FileManager1`: a
//! browser's "Show in folder", for one. The asking comes as `file://` URIs; what toca opens for
//! them is worked out here, with no bus in sight.

use std::path::{Path, PathBuf};

/// The most windows one request opens, so a request for a thousand files doesn't open a
/// thousand windows.
pub const MOST_WINDOWS: usize = 8;

/// The path a `file://` URI names, with its `%XX` bytes decoded; None for any other scheme, a
/// host other than this computer, or a relative path.
pub fn path_of(uri: &str) -> Option<PathBuf> {
    let rest = uri.strip_prefix("file://")?;
    let rest = match rest.find('/') {
        Some(0) => rest,
        Some(slash) if rest[..slash].eq_ignore_ascii_case("localhost") => &rest[slash..],
        _ => return None,
    };
    let rest = rest.split(['?', '#']).next().unwrap_or(rest);
    crate::ops::percent_decode(rest).filter(|path| path.is_absolute())
}

/// What to open toca on for `uris`: each folder when the folders themselves are asked for, or
/// for files, one window per folder they're in, on the first of them, which it selects.
pub fn to_open(uris: &[String], items: bool) -> Vec<PathBuf> {
    let mut opened: Vec<PathBuf> = Vec::new();
    let mut folders: Vec<PathBuf> = Vec::new();
    for path in uris.iter().filter_map(|uri| path_of(uri)) {
        if opened.len() == MOST_WINDOWS {
            break;
        }
        let folder =
            if items { path.parent().map(Path::to_path_buf).unwrap_or_else(|| path.clone()) } else { path.clone() };
        if !folders.contains(&folder) {
            folders.push(folder);
            opened.push(path);
        }
    }
    opened
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_file_uris_and_nothing_else() {
        assert_eq!(path_of("file:///home/u/Meus%20Documentos"), Some("/home/u/Meus Documentos".into()));
        assert_eq!(path_of("file://localhost/tmp/a.txt"), Some("/tmp/a.txt".into()));
        assert_eq!(path_of("file:///tmp/f%C3%A9rias.mp4"), Some("/tmp/férias.mp4".into()));
        assert_eq!(path_of("file:///tmp/a.txt?x=1"), Some("/tmp/a.txt".into()));
        assert_eq!(path_of("file://other-host/tmp/a.txt"), None);
        assert_eq!(path_of("https://example.com/a.txt"), None);
        assert_eq!(path_of("file:///tmp/bad%G1"), None);
        use std::os::unix::ffi::OsStrExt;
        let raw = path_of("file:///tmp/%FF").unwrap();
        assert_eq!(raw.as_os_str().as_bytes(), b"/tmp/\xff");
    }

    #[test]
    fn opens_a_window_per_folder_the_files_are_in() {
        let uris: Vec<String> =
            ["file:///a/1.txt", "file:///a/2.txt", "file:///b/3.txt", "mailto:x"].map(String::from).to_vec();
        assert_eq!(to_open(&uris, true), [PathBuf::from("/a/1.txt"), PathBuf::from("/b/3.txt")]);
        let folders: Vec<String> = ["file:///a", "file:///a", "file:///b"].map(String::from).to_vec();
        assert_eq!(to_open(&folders, false), [PathBuf::from("/a"), PathBuf::from("/b")]);
        let many: Vec<String> = (0..20).map(|n| format!("file:///d{n}/f")).collect();
        assert_eq!(to_open(&many, true).len(), MOST_WINDOWS);
    }
}
