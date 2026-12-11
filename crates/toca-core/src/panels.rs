//! The widths of the panes beside the list, the places on the left and the preview on the
//! right, remembered between runs in a small file in the XDG state folder.

use std::{fs, io, path::PathBuf};

use crate::places;

pub const SIDEBAR: f32 = 200.;
pub const PREVIEW: f32 = 300.;
const SIDEBAR_RANGE: (f32, f32) = (140., 420.);
const PREVIEW_RANGE: (f32, f32) = (220., 720.);

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Widths {
    pub sidebar: f32,
    pub preview: f32,
}

impl Default for Widths {
    fn default() -> Self {
        Self { sidebar: SIDEBAR, preview: PREVIEW }
    }
}

impl Widths {
    /// Reads `name=width` lines. A width that isn't a number is skipped and one out of range is
    /// brought into it, so a hand-edited file can't hide a pane or swallow the window.
    pub fn parse(text: &str) -> Self {
        let mut widths = Self::default();
        for (key, value) in text.lines().filter_map(|line| line.split_once('=')) {
            let Some(value) = value.trim().parse::<f32>().ok().filter(|v| v.is_finite()) else { continue };
            match key.trim() {
                "sidebar" => widths.sidebar = clamp_sidebar(value),
                "preview" => widths.preview = clamp_preview(value),
                _ => {}
            }
        }
        widths
    }

    pub fn to_text(self) -> String {
        format!("sidebar={}\npreview={}\n", self.sidebar.round(), self.preview.round())
    }
}

pub fn clamp_sidebar(width: f32) -> f32 {
    width.clamp(SIDEBAR_RANGE.0, SIDEBAR_RANGE.1)
}

pub fn clamp_preview(width: f32) -> f32 {
    width.clamp(PREVIEW_RANGE.0, PREVIEW_RANGE.1)
}

fn file() -> PathBuf {
    std::env::var_os("XDG_STATE_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .unwrap_or_else(|| places::home().join(".local/state"))
        .join("toca/panels")
}

pub fn load() -> Widths {
    fs::read_to_string(file()).map(|text| Widths::parse(&text)).unwrap_or_default()
}

/// Writes beside the file and renames over it, so a crash mid-write leaves the old widths.
pub fn save(widths: Widths) -> io::Result<()> {
    let path = file();
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    let partial = path.with_extension("partial");
    fs::write(&partial, widths.to_text())?;
    fs::rename(partial, path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_what_it_writes() {
        let widths = Widths { sidebar: 260., preview: 410. };
        assert_eq!(Widths::parse(&widths.to_text()), widths);
    }

    #[test]
    fn keeps_widths_sensible() {
        assert_eq!(Widths::parse(""), Widths::default());
        assert_eq!(Widths::parse("sidebar=wide\npreview=NaN\nother=3"), Widths::default());
        assert_eq!(Widths::parse("sidebar = 5\npreview=99999"), Widths { sidebar: 140., preview: 720. });
    }
}
