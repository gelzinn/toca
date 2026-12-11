//! How the window is laid out, remembered between runs in a small file in the XDG state
//! folder: the widths of the panes beside the list, how the list shows the folder, and the
//! order it's in.

use std::{fs, io};

use crate::{
    listing::{Sort, SortKey},
    store,
};

pub const SIDEBAR: f32 = 200.;
pub const PREVIEW: f32 = 300.;
const SIDEBAR_RANGE: (f32, f32) = (140., 420.);
const PREVIEW_RANGE: (f32, f32) = (220., 720.);
/// Icon sizes go from 0, the smallest, to this.
pub const ZOOM_MAX: u8 = 2;

/// How the list shows a folder.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum View {
    /// A row per entry with a larger icon, its name, and a line about it.
    List,
    /// A table: name, size and modification time in columns that sort.
    #[default]
    Details,
    /// Tiles with large thumbnails, filling the width.
    Grid,
}

impl View {
    pub const ALL: [View; 3] = [View::List, View::Details, View::Grid];

    pub fn label(self) -> &'static str {
        match self {
            View::List => "List",
            View::Details => "Details",
            View::Grid => "Grid",
        }
    }

    fn word(self) -> &'static str {
        match self {
            View::List => "list",
            View::Details => "details",
            View::Grid => "grid",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Layout {
    pub sidebar: f32,
    pub preview: f32,
    pub view: View,
    pub zoom: u8,
    pub sort: Sort,
    pub thumbnails: bool,
}

impl Default for Layout {
    fn default() -> Self {
        Self {
            sidebar: SIDEBAR,
            preview: PREVIEW,
            view: View::default(),
            zoom: 1,
            sort: Sort::default(),
            thumbnails: true,
        }
    }
}

impl Layout {
    /// Reads `name=value` lines. A value that doesn't parse is skipped and a width out of range
    /// is brought into it, so a hand-edited file can't hide a pane or swallow the window.
    pub fn parse(text: &str) -> Self {
        let mut layout = Self::default();
        let flag = store::flag;
        for (key, value) in store::pairs(text) {
            let width = value.parse::<f32>().ok().filter(|v| v.is_finite());
            match key {
                "sidebar" => layout.sidebar = width.map_or(layout.sidebar, clamp_sidebar),
                "preview" => layout.preview = width.map_or(layout.preview, clamp_preview),
                "view" => layout.view = View::ALL.into_iter().find(|v| v.word() == value).unwrap_or(layout.view),
                "zoom" => layout.zoom = value.parse::<u8>().map_or(layout.zoom, |z| z.min(ZOOM_MAX)),
                "sort" => layout.sort.key = SortKey::from_word(value).unwrap_or(layout.sort.key),
                "descending" => layout.sort.descending = flag(value).unwrap_or(layout.sort.descending),
                "folders_first" => layout.sort.folders_first = flag(value).unwrap_or(layout.sort.folders_first),
                "thumbnails" => layout.thumbnails = flag(value).unwrap_or(layout.thumbnails),
                _ => {}
            }
        }
        layout
    }

    pub fn to_text(self) -> String {
        format!(
            "sidebar={}\npreview={}\nview={}\nzoom={}\nsort={}\ndescending={}\nfolders_first={}\nthumbnails={}\n",
            self.sidebar.round(),
            self.preview.round(),
            self.view.word(),
            self.zoom,
            self.sort.key.word(),
            self.sort.descending,
            self.sort.folders_first,
            self.thumbnails,
        )
    }
}

pub fn clamp_sidebar(width: f32) -> f32 {
    width.clamp(SIDEBAR_RANGE.0, SIDEBAR_RANGE.1)
}

pub fn clamp_preview(width: f32) -> f32 {
    width.clamp(PREVIEW_RANGE.0, PREVIEW_RANGE.1)
}

pub fn load() -> Layout {
    fs::read_to_string(store::state_dir().join("layout")).map(|text| Layout::parse(&text)).unwrap_or_default()
}

pub fn save(layout: Layout) -> io::Result<()> {
    store::replace(&store::state_dir().join("layout"), &layout.to_text())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_what_it_writes() {
        let layout = Layout {
            sidebar: 260.,
            preview: 410.,
            view: View::Grid,
            zoom: 2,
            sort: Sort { key: SortKey::Modified, descending: true, folders_first: false },
            thumbnails: false,
        };
        assert_eq!(Layout::parse(&layout.to_text()), layout);
    }

    #[test]
    fn keeps_values_sensible() {
        assert_eq!(Layout::parse(""), Layout::default());
        assert_eq!(
            Layout::parse("sidebar=wide\npreview=NaN\nview=cards\nzoom=x\nsort=colour\ndescending=yes\nother=3"),
            Layout::default()
        );
        let clamped = Layout::parse("sidebar = 5\npreview=99999\nzoom=9");
        assert_eq!((clamped.sidebar, clamped.preview, clamped.zoom), (140., 720., ZOOM_MAX));
    }
}
