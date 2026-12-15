//! File icons as Nerd Font glyphs: they come with Omarchy's font, scale with the text and take
//! the theme's colors.

use std::{
    path::PathBuf,
    sync::{Arc, LazyLock},
};

use gpui::{App, Div, Global, Hsla, Image, ImageFormat, ObjectFit, Pixels, Rgba, div, img, prelude::*, px};
use toca_core::{listing::Entry, places::PlaceKind, theme::Hue};

use crate::theme::Theme;

pub const BACK: &str = "\u{f053}";
pub const FORWARD: &str = "\u{f054}";
/// An arrow coming from the right and turning up, for the parent folder: it reads from the
/// path towards the folder above, as the path reads leftwards to it.
pub const PARENT: &str = "\u{f17bd}";
pub const CHEVRON: &str = "\u{f105}";
/// A window with its right side filled: the preview pane.
pub const PREVIEW_PANE: &str = "\u{ebf4}";
pub const SORT_UP: &str = "\u{f0de}";
pub const SORT_DOWN: &str = "\u{f0dd}";
pub const SORTED_UP: &str = "\u{f161}";
pub const SORTED_DOWN: &str = "\u{f160}";
pub const FILTER: &str = "\u{f0b0}";
pub const VIEW_LIST: &str = "\u{f0ca}";
pub const VIEW_DETAILS: &str = "\u{f00b}";
pub const VIEW_GRID: &str = "\u{f00a}";
pub const OPTIONS: &str = "\u{f1de}";
pub const SETTINGS: &str = "\u{f013}";
pub const CLOSE: &str = "\u{f00d}";
pub const SEARCH: &str = "\u{f002}";
pub const CHECK: &str = "\u{f00c}";
pub const DROPDOWN: &str = "\u{f107}";
pub const FOLDER: &str = "\u{f07b}";
pub const COMPUTER: &str = "\u{f108}";
pub const CLOUD: &str = "\u{f0c2}";
pub const PLUS: &str = "\u{f067}";
pub const BRANCH: &str = "\u{e725}";
/// An encrypted drive, locked until its passphrase unlocks it.
pub const LOCKED: &str = "\u{f023}";
const HARDDISK: &str = "\u{f02ca}";
const USB_DRIVE: &str = "\u{f287}";
const FOLDER_LINK: &str = "\u{f482}";
pub const FILE: &str = "\u{f15b}";
const TEXT: &str = "\u{f15c}";
const IMAGE: &str = "\u{f1c5}";
const VIDEO: &str = "\u{f1c8}";
const AUDIO: &str = "\u{f1c7}";
const ARCHIVE: &str = "\u{f1c6}";
const PDF: &str = "\u{f1c1}";
const CODE: &str = "\u{f1c9}";
const EXEC: &str = "\u{f489}";
const LINK: &str = "\u{f0c1}";

/// Every icon `entry` gives, so a column of them can be as wide as the widest.
const ENTRY_GLYPHS: [&str; 12] = [FOLDER, FOLDER_LINK, IMAGE, VIDEO, AUDIO, ARCHIVE, PDF, CODE, EXEC, TEXT, LINK, FILE];

/// The kinds of folder the sidebar lists under Places.
const PLACE_FOLDERS: [PlaceKind; 7] = [
    PlaceKind::Home,
    PlaceKind::Documents,
    PlaceKind::Downloads,
    PlaceKind::Pictures,
    PlaceKind::Videos,
    PlaceKind::Music,
    PlaceKind::Trash,
];

/// How wide a column of entries' icons drawn at this size has to be to hold any of them.
pub fn entry_column(size: Pixels, theme: &Theme) -> Pixels {
    size * theme.ink.widest(ENTRY_GLYPHS.into_iter().chain(PLACE_FOLDERS.map(place)))
}

/// The folders the sidebar lists under Places, which keep its icons in the list too: Downloads
/// looks the same wherever it shows.
#[derive(Default)]
pub struct PlaceFolders(pub Vec<(PathBuf, PlaceKind)>);

impl Global for PlaceFolders {}

/// An entry's icon and tint, as `entry` gives them, but a folder of the sidebar's gets its icon.
pub fn entry_in(entry: &Entry, theme: &Theme, cx: &App) -> (&'static str, Hsla) {
    let place = entry
        .is_dir()
        .then(|| cx.try_global::<PlaceFolders>())
        .flatten()
        .and_then(|places| places.0.iter().find(|(path, _)| *path == entry.path).map(|(_, kind)| *kind));
    match place {
        Some(kind) => (self::place(kind), theme.accent),
        None => self::entry(entry, theme),
    }
}

/// An icon placed by its drawing rather than by its letter's box, so a box that centres it
/// centres what shows.
pub fn glyph(glyph: &'static str, size: Pixels, theme: &Theme) -> Div {
    let offset = theme.ink.get(glyph).offset;
    div().relative().left(-size * offset).text_size(size).child(glyph)
}

/// `icon`, made by [`glyph`] at `size`, with a red dot on its upper corner: something is wrong
/// with what it stands for.
pub fn flagged(icon: Div, size: Pixels, theme: &Theme) -> Div {
    let dot = (size * 0.5).max(px(6.)).min(px(10.));
    icon.child(div().absolute().top(-dot * 0.3).right(-dot * 0.6).size(dot).rounded_full().bg(theme.error))
}

pub fn entry(entry: &Entry, theme: &Theme) -> (&'static str, Hsla) {
    if entry.is_dir() {
        return (if entry.symlink { FOLDER_LINK } else { FOLDER }, theme.accent);
    }
    let ext = entry.extension();
    match ext.as_deref() {
        Some("png" | "jpg" | "jpeg" | "gif" | "webp" | "avif" | "heic" | "svg" | "bmp" | "ico" | "tiff") => {
            (IMAGE, theme.hue(Hue::Magenta))
        }
        Some("mp4" | "mkv" | "webm" | "mov" | "avi" | "m4v") => (VIDEO, theme.hue(Hue::Red)),
        Some("mp3" | "flac" | "ogg" | "opus" | "wav" | "m4a" | "aac") => (AUDIO, theme.hue(Hue::Cyan)),
        Some("zip" | "tar" | "gz" | "tgz" | "xz" | "zst" | "bz2" | "7z" | "rar" | "deb" | "rpm" | "iso") => {
            (ARCHIVE, theme.hue(Hue::Yellow))
        }
        Some("pdf") => (PDF, theme.hue(Hue::Red)),
        Some(
            "rs" | "ts" | "tsx" | "js" | "jsx" | "mjs" | "cjs" | "py" | "go" | "c" | "h" | "cpp" | "hpp" | "java"
            | "kt" | "swift" | "rb" | "php" | "lua" | "zig" | "dart" | "sql" | "html" | "css" | "scss" | "vue"
            | "svelte" | "json" | "toml" | "yaml" | "yml" | "xml" | "qml" | "nix",
        ) => (CODE, theme.hue(Hue::Blue)),
        Some("sh" | "bash" | "zsh" | "fish") => (EXEC, theme.hue(Hue::Green)),
        Some("md" | "txt" | "rst" | "org" | "log" | "csv" | "ini" | "conf" | "env") => (TEXT, theme.muted),
        _ if entry.symlink => (LINK, theme.muted),
        _ if entry.executable => (EXEC, theme.hue(Hue::Green)),
        _ => (FILE, theme.muted),
    }
}

/// A drive in the Computer view: plugged-in drives look like one.
pub fn drive(drive: &toca_core::drives::Drive) -> &'static str {
    if drive.fs_type == "fuse.rclone" {
        service_named(&drive.name)
    } else if drive.external {
        USB_DRIVE
    } else {
        HARDDISK
    }
}

const GOOGLE_DRIVE: &str = "\u{f02b6}";
const ONEDRIVE: &str = "\u{f03ca}";
const DROPBOX: &str = "\u{f01e3}";
const BOX: &str = "\u{f00d4}";
const CLOUDFLARE: &str = "\u{e792}";

/// A cloud service's mark, by the name [`mark`] gives it, or a cloud for one without.
pub fn service(kind: &str) -> &'static str {
    match kind {
        "drive" => GOOGLE_DRIVE,
        "onedrive" => ONEDRIVE,
        "dropbox" => DROPBOX,
        "box" => BOX,
        "r2" => CLOUDFLARE,
        _ => CLOUD,
    }
}

/// A cloud service's mark, by the name a mounted account's folder has.
pub fn service_named(name: &str) -> &'static str {
    service(kind_named(name).unwrap_or_default())
}

/// Which mark an account has: rclone's name for its service, or `r2` for Cloudflare's, which
/// rclone names `s3` as it does every S3 storage.
pub fn mark(remote: &toca_core::cloud::Remote) -> &str {
    match (remote.kind.as_str(), remote.provider.as_deref()) {
        ("s3", Some("Cloudflare")) => "r2",
        (kind, _) => kind,
    }
}

/// The [`mark`] of the account whose folder is called `name`.
pub fn kind_named(name: &str) -> Option<&'static str> {
    let known = [
        ("Google Drive", "drive"),
        ("OneDrive", "onedrive"),
        ("Dropbox", "dropbox"),
        ("Box", "box"),
        ("pCloud", "pcloud"),
        ("Cloudflare R2", "r2"),
    ];
    known.into_iter().find(|(service, _)| name.starts_with(service)).map(|(_, kind)| kind)
}

static GOOGLE_DRIVE_LOGO: LazyLock<Arc<Image>> = LazyLock::new(|| {
    Arc::new(Image::from_bytes(ImageFormat::Svg, include_bytes!("../assets/google-drive.svg").to_vec()))
});

/// A service's own color, for its mark.
fn brand(kind: &str) -> Option<Hsla> {
    let rgb = match kind {
        "dropbox" => 0x0061ff,
        "onedrive" => 0x0a84de,
        "box" => 0x0061d5,
        "pcloud" => 0x17bed0,
        "r2" => 0xf38020,
        _ => return None,
    };
    let [_, r, g, b] = u32::to_be_bytes(rgb);
    Some(Rgba { r: f32::from(r) / 255., g: f32::from(g) / 255., b: f32::from(b) / 255., a: 1. }.into())
}

/// A cloud service's mark in its own colors, for icons of `size`: Google Drive's logo, the
/// others' glyphs in their color, and a plain cloud, in the color around it, for the rest. Each
/// is drawn as wide as a folder's icon, so a mark the font draws small doesn't look out of place
/// beside the icons around it, nor the logo large.
pub fn service_mark(kind: &str, size: Pixels, theme: &Theme) -> Div {
    let width = theme.ink.get(FOLDER).width.clamp(0.6, 1.2);
    if kind == "drive" {
        let logo = img(GOOGLE_DRIVE_LOGO.clone()).w(size * width).h(size * width * (78. / 87.3));
        return div().flex().items_center().child(logo.object_fit(ObjectFit::Contain));
    }
    let glyph_char = service(kind);
    let drawn = theme.ink.get(glyph_char).width;
    let scale = if drawn > 0. { (width / drawn).clamp(1., 1.6) } else { 1. };
    let mark = glyph(glyph_char, size * scale, theme).line_height(size);
    match brand(kind) {
        Some(color) => mark.text_color(color),
        None => mark,
    }
}

/// A place's icon: its kind's, or its service's for a cloud account.
/// A place in the sidebar, as the Computer view draws it when it's a drive.
pub fn place_of(place: &toca_core::places::Place) -> &'static str {
    match place.kind {
        PlaceKind::Cloud => service_named(&place.label),
        PlaceKind::Drive if place.removable => USB_DRIVE,
        kind => self::place(kind),
    }
}

pub fn place(kind: PlaceKind) -> &'static str {
    match kind {
        PlaceKind::Home => "\u{f015}",
        PlaceKind::Documents => "\u{f15c}",
        PlaceKind::Downloads => "\u{f019}",
        PlaceKind::Pictures => "\u{f03e}",
        PlaceKind::Videos => "\u{f03d}",
        PlaceKind::Music => "\u{f001}",
        PlaceKind::Bookmark => "\u{f07b}",
        PlaceKind::Drive => HARDDISK,
        PlaceKind::Cloud => CLOUD,
        PlaceKind::Root => HARDDISK,
        PlaceKind::Trash => "\u{f1f8}",
    }
}
