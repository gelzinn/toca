//! What's cut or copied, put on the desktop's clipboard as files and not only as their paths:
//! file managers paste them, browsers and chat apps attach them, and a picture on its own pastes
//! as the picture into anything that takes one. GPUI puts only text on the clipboard, so these
//! are served from a thread of their own, through the compositor's data-control protocol.

use std::{
    fs,
    io::Cursor,
    path::{Path, PathBuf},
};

use toca_core::{ops::Mode, thumbnails};
use wl_clipboard_rs::copy::{MimeSource, MimeType, Options, Source};

/// A picture larger than this is offered as a file only: reading it in would hold the copy up.
const PICTURE_LIMIT: u64 = 40 * 1024 * 1024;

/// What the clipboard holds for `paths`, in every form it's offered in. The paths as text come
/// first, so a program that wants text pastes them.
pub fn forms(mode: Mode, paths: &[PathBuf], text: &str) -> Vec<(String, Vec<u8>)> {
    let uris: Vec<String> = paths.iter().map(|path| thumbnails::uri(path)).collect();
    let verb = if mode == Mode::Move { "cut" } else { "copy" };
    let mut forms = vec![
        ("text/plain;charset=utf-8".to_string(), text.as_bytes().to_vec()),
        ("text/uri-list".to_string(), format!("{}\r\n", uris.join("\r\n")).into_bytes()),
        ("x-special/gnome-copied-files".to_string(), format!("{verb}\n{}", uris.join("\n")).into_bytes()),
    ];
    if mode == Mode::Move {
        forms.push(("application/x-kde-cutselection".to_string(), b"1".to_vec()));
    }
    forms
}

/// The picture in `paths`, when it's the only thing in them: its own bytes under its own type,
/// and as a PNG, the type most programs take a pasted picture in, made from it when it's
/// another kind. Slow for a large photo, so it's for a background thread.
pub fn picture(paths: &[PathBuf]) -> Vec<(String, Vec<u8>)> {
    let [path] = paths else { return Vec::new() };
    let Some(kind) = picture_type(path) else { return Vec::new() };
    if fs::metadata(path).map_or(true, |meta| !meta.is_file() || meta.len() > PICTURE_LIMIT) {
        return Vec::new();
    }
    let Ok(bytes) = fs::read(path) else { return Vec::new() };
    if kind == "image/png" {
        return vec![(kind.to_string(), bytes)];
    }
    let mut png = Vec::new();
    let converted = image::load_from_memory(&bytes)
        .ok()
        .is_some_and(|picture| picture.write_to(&mut Cursor::new(&mut png), image::ImageFormat::Png).is_ok());
    let mut forms = vec![(kind.to_string(), bytes)];
    if converted {
        forms.push(("image/png".to_string(), png));
    }
    forms
}

/// The pictures a program can paste, by the file's extension.
fn picture_type(path: &Path) -> Option<&'static str> {
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    Some(match ext.as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "bmp" => "image/bmp",
        _ => return None,
    })
}

/// Puts `forms` on the clipboard, replacing what's there. A thread serves them to whoever
/// pastes until something else takes the clipboard. Fails where the compositor doesn't let a
/// program set the clipboard this way.
pub fn offer(forms: Vec<(String, Vec<u8>)>) -> Result<(), String> {
    let sources = forms
        .into_iter()
        .map(|(mime, bytes)| MimeSource { source: Source::Bytes(bytes.into()), mime_type: MimeType::Specific(mime) })
        .collect();
    Options::new().copy_multi(sources).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn offers_files_as_file_managers_take_them() {
        let paths = vec![PathBuf::from("/tmp/a b.txt"), PathBuf::from("/tmp/c.png")];
        let forms = forms(Mode::Move, &paths, "/tmp/a b.txt\n/tmp/c.png");
        let get =
            |mime: &str| forms.iter().find(|(m, _)| m == mime).map(|(_, b)| String::from_utf8_lossy(b).into_owned());
        assert_eq!(forms[0].0, "text/plain;charset=utf-8");
        assert_eq!(get("text/uri-list").unwrap(), "file:///tmp/a%20b.txt\r\nfile:///tmp/c.png\r\n");
        assert_eq!(get("x-special/gnome-copied-files").unwrap(), "cut\nfile:///tmp/a%20b.txt\nfile:///tmp/c.png");
        assert_eq!(get("application/x-kde-cutselection").unwrap(), "1");
        let copied = super::forms(Mode::Copy, &paths, "");
        assert!(copied.iter().all(|(m, _)| m != "application/x-kde-cutselection"));
    }

    #[test]
    fn offers_a_picture_on_its_own_as_a_png() {
        let dir = tempfile::tempdir().unwrap();
        let jpg = dir.path().join("foto.JPG");
        image::RgbImage::from_pixel(4, 3, image::Rgb([200, 10, 10]))
            .save_with_format(&jpg, image::ImageFormat::Jpeg)
            .unwrap();
        let forms = picture(&[jpg.clone()]);
        let types: Vec<&str> = forms.iter().map(|(m, _)| m.as_str()).collect();
        assert_eq!(types, ["image/jpeg", "image/png"]);
        assert!(forms[1].1.starts_with(b"\x89PNG"));
        assert!(picture(&[jpg.clone(), jpg]).is_empty(), "only a picture on its own");
        assert!(picture(&[dir.path().join("notas.txt")]).is_empty());
    }
}
