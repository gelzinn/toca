//! What the preview pane reads about the selected entry beyond its listing.

use std::{io::Read, path::Path, path::PathBuf, time::SystemTime};

use crate::{listing::Entry, mime, thumbnails};

/// How much of a text file the preview reads and shows.
pub const TEXT_BYTES: usize = 8 * 1024;
pub const TEXT_LINES: usize = 60;
const TEXT_COLUMNS: usize = 200;

/// What the preview knows about one entry, read from disk off the UI thread.
#[derive(Debug)]
pub struct PreviewInfo {
    pub path: PathBuf,
    pub modified: Option<SystemTime>,
    pub dimensions: Option<(u32, u32)>,
    pub text: Option<Vec<String>>,
    pub items: Option<usize>,
}

/// Reads what the preview shows for `entry`, whose type is `mime` when the database knows it.
pub fn read(entry: &Entry, mime: Option<&str>) -> PreviewInfo {
    PreviewInfo {
        path: entry.path.clone(),
        modified: entry.modified,
        dimensions: is_image(mime).then(|| thumbnails::image_size(&entry.path)).flatten(),
        text: (!entry.is_dir() && textual(mime, entry.size)).then(|| read_text(&entry.path)).flatten(),
        items: entry.is_dir().then(|| std::fs::read_dir(&entry.path).map(|d| d.count()).ok()).flatten(),
    }
}

/// What the preview shows of `entry` from its listing alone, for a cloud account, where
/// reading a file's start or counting a folder fetches it from the service, which the service
/// counts against what it lets the account ask.
pub fn listed(entry: &Entry) -> PreviewInfo {
    PreviewInfo { path: entry.path.clone(), modified: entry.modified, dimensions: None, text: None, items: None }
}

/// The entry's kind in words: the type's description, or the type itself when it has none.
pub fn describe_kind(entry: &Entry, mime: Option<&str>) -> Option<String> {
    if entry.is_dir() {
        return Some("Folder".to_string());
    }
    mime.map(|m| mime::describe(m).unwrap_or_else(|| m.to_string()))
}

pub fn is_image(mime: Option<&str>) -> bool {
    mime.is_some_and(|m| m.starts_with("image/"))
}

/// Whether the file is text worth showing: a text type, or a small file of a type nobody knows.
pub fn textual(mime: Option<&str>, size: u64) -> bool {
    match mime {
        Some(m) => {
            m.starts_with("text/")
                || matches!(
                    m,
                    "application/json"
                        | "application/xml"
                        | "application/toml"
                        | "application/x-shellscript"
                        | "application/x-yaml"
                        | "application/yaml"
                        | "application/javascript"
                        | "application/sql"
                        | "application/x-desktop"
                        | "application/x-wine-extension-ini"
                )
        }
        None => size <= 1024 * 1024,
    }
}

/// The first lines of a text file, tabs as spaces; `None` for a file that turns out binary.
pub fn read_text(path: &Path) -> Option<Vec<String>> {
    let mut bytes = Vec::with_capacity(TEXT_BYTES);
    std::fs::File::open(path).ok()?.take(TEXT_BYTES as u64).read_to_end(&mut bytes).ok()?;
    if bytes.contains(&0) {
        return None;
    }
    // The read may have cut a character in two at the end; what's before it is shown.
    let text = match std::str::from_utf8(&bytes) {
        Ok(text) => text,
        Err(error) if error.error_len().is_none() => std::str::from_utf8(&bytes[..error.valid_up_to()]).ok()?,
        Err(_) => return None,
    };
    Some(
        text.lines()
            .take(TEXT_LINES)
            .map(|line| line.replace('\t', "    ").chars().take(TEXT_COLUMNS).collect())
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_types() {
        assert!(textual(Some("text/x-rust"), 10_000_000));
        assert!(textual(Some("application/json"), 10));
        assert!(!textual(Some("application/pdf"), 10));
        assert!(textual(None, 1024 * 1024));
        assert!(!textual(None, 1024 * 1024 + 1));
        assert!(is_image(Some("image/png")));
        assert!(!is_image(None));
    }

    #[test]
    fn reads_the_start_of_a_text() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("notes.txt");
        let long: String = (0..TEXT_LINES + 5).map(|n| format!("\tline {n}\n")).collect();
        std::fs::write(&path, long).unwrap();
        let lines = read_text(&path).unwrap();
        assert_eq!(lines.len(), TEXT_LINES);
        assert_eq!(lines[0], "    line 0");
    }

    #[test]
    fn binary_and_cut_characters() {
        let dir = tempfile::tempdir().unwrap();
        let binary = dir.path().join("a.bin");
        std::fs::write(&binary, b"abc\0def").unwrap();
        assert_eq!(read_text(&binary), None);

        // The read stops inside the "ç" at the end, cutting it in two.
        let cut = dir.path().join("cut.txt");
        let mut text = "a".repeat(TEXT_BYTES - 1);
        text.push('ç');
        std::fs::write(&cut, &text).unwrap();
        let lines = read_text(&cut).unwrap();
        assert_eq!(lines[0].len(), TEXT_COLUMNS);
        assert!(lines[0].chars().all(|c| c == 'a'));

        let broken = dir.path().join("latin1.txt");
        std::fs::write(&broken, b"caf\xe9 au lait").unwrap();
        assert_eq!(read_text(&broken), None);
    }
}
