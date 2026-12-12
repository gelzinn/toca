//! How the window is laid out, remembered between runs in a small file in the XDG state
//! folder: the widths of the panes beside the list, how the list shows the folder, and the
//! order it's in.

use std::{fs, io};

use crate::{
    listing::{Sort, SortKey},
    places::Arrangement,
    store,
};

pub const SIDEBAR: f32 = 200.;
pub const PREVIEW: f32 = 300.;
const SIDEBAR_RANGE: (f32, f32) = (140., 420.);
const PREVIEW_RANGE: (f32, f32) = (220., 720.);
/// Icon sizes go from 0, the smallest, to this.
pub const ZOOM_MAX: u8 = 2;

/// A column the list can show beside the name, which is always there.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Column {
    Extension,
    Type,
    Size,
    Modified,
    Created,
}

impl Column {
    /// In the order they stand, left to right.
    pub const ALL: [Column; 5] = [Column::Extension, Column::Type, Column::Size, Column::Modified, Column::Created];

    pub fn label(self) -> &'static str {
        self.sort_key().label()
    }

    /// The order a click on the column's heading puts the list in.
    pub fn sort_key(self) -> SortKey {
        match self {
            Column::Extension => SortKey::Extension,
            Column::Type => SortKey::Type,
            Column::Size => SortKey::Size,
            Column::Modified => SortKey::Modified,
            Column::Created => SortKey::Created,
        }
    }

    fn bit(self) -> u8 {
        1 << self as u8
    }
}

/// The columns shown, by default the extension, the size and when each was changed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Columns(u8);

impl Default for Columns {
    fn default() -> Self {
        Self(Column::Extension.bit() | Column::Size.bit() | Column::Modified.bit())
    }
}

impl Columns {
    pub fn shows(self, column: Column) -> bool {
        self.0 & column.bit() != 0
    }

    pub fn toggle(&mut self, column: Column) {
        self.0 ^= column.bit();
    }

    pub fn shown(self) -> impl Iterator<Item = Column> {
        Column::ALL.into_iter().filter(move |column| self.shows(*column))
    }

    /// The words for them in the layout file, as `type,size`; unknown words are skipped. The
    /// extension came after the others, so a file that doesn't name it shows it, as at first,
    /// and one where it was taken away says `-extension`.
    fn parse(value: &str) -> Self {
        let words: Vec<&str> = value.split(',').map(str::trim).collect();
        let extension = Column::Extension.sort_key().word();
        let named = words.iter().any(|word| word.trim_start_matches('-') == extension);
        let columns = Column::ALL
            .into_iter()
            .filter(|column| words.contains(&column.sort_key().word()) || (*column == Column::Extension && !named));
        Self(columns.fold(0, |bits, column| bits | column.bit()))
    }

    fn words(self) -> String {
        let hidden = (!self.shows(Column::Extension)).then(|| format!("-{}", Column::Extension.sort_key().word()));
        self.shown().map(|column| column.sort_key().word().to_string()).chain(hidden).collect::<Vec<_>>().join(",")
    }
}

/// How the list shows a folder.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum View {
    /// A row per entry with a larger icon, its name, and a line about it.
    List,
    /// A table: the name, and the columns picked, under headings that sort.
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

    fn from_word(word: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|view| view.word() == word)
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
    /// How the Computer view shows the drives, apart from the folders: tiles at first.
    pub drives: View,
    pub zoom: u8,
    pub sort: Sort,
    pub thumbnails: bool,
    pub columns: Columns,
    /// Whether the files whose names start with a dot are listed, which they aren't at first.
    pub hidden: bool,
    /// The folders the sidebar lists under Places, and in which order.
    pub places: Arrangement,
}

impl Default for Layout {
    fn default() -> Self {
        Self {
            sidebar: SIDEBAR,
            preview: PREVIEW,
            view: View::default(),
            drives: View::Grid,
            zoom: 1,
            sort: Sort::default(),
            thumbnails: true,
            columns: Columns::default(),
            hidden: false,
            places: Arrangement::default(),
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
                "view" => layout.view = View::from_word(value).unwrap_or(layout.view),
                "drives" => layout.drives = View::from_word(value).unwrap_or(layout.drives),
                "zoom" => layout.zoom = value.parse::<u8>().map_or(layout.zoom, |z| z.min(ZOOM_MAX)),
                "sort" => layout.sort.key = SortKey::from_word(value).unwrap_or(layout.sort.key),
                "descending" => layout.sort.descending = flag(value).unwrap_or(layout.sort.descending),
                "thumbnails" => layout.thumbnails = flag(value).unwrap_or(layout.thumbnails),
                "columns" => layout.columns = Columns::parse(value),
                "hidden" => layout.hidden = flag(value).unwrap_or(layout.hidden),
                "places" => layout.places = Arrangement::parse(value),
                _ => {}
            }
        }
        layout
    }

    pub fn to_text(self) -> String {
        format!(
            "sidebar={}\npreview={}\nview={}\ndrives={}\nzoom={}\nsort={}\ndescending={}\nthumbnails={}\ncolumns={}\n\
             hidden={}\nplaces={}\n",
            self.sidebar.round(),
            self.preview.round(),
            self.view.word(),
            self.drives.word(),
            self.zoom,
            self.sort.key.word(),
            self.sort.descending,
            self.thumbnails,
            self.columns.words(),
            self.hidden,
            self.places.words(),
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
    store::replace(&store::state_dir().join("layout"), layout.to_text())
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
            drives: View::Details,
            zoom: 2,
            sort: Sort { key: SortKey::Created, descending: true },
            thumbnails: false,
            columns: Columns::parse("created,type"),
            hidden: true,
            places: Arrangement::parse("trash,-music,home"),
        };
        assert_eq!(Layout::parse(&layout.to_text()), layout);
        assert!(layout.columns.shows(Column::Type) && !layout.columns.shows(Column::Size));
        let mut none = Layout { columns: Columns::parse(""), ..layout };
        none.columns.toggle(Column::Extension);
        assert_eq!(Layout::parse(&none.to_text()).columns.shown().count(), 0, "only the name");
    }

    #[test]
    fn shows_the_extension_to_layouts_from_before_it() {
        let before = Columns::parse("type,size,modified,created");
        assert!(before.shows(Column::Extension) && before.shows(Column::Created));
        let mut taken_away = before;
        taken_away.toggle(Column::Extension);
        assert_eq!(taken_away.words(), "type,size,modified,created,-extension");
        assert_eq!(Columns::parse(&taken_away.words()), taken_away);
    }

    #[test]
    fn keeps_values_sensible() {
        assert_eq!(Layout::parse(""), Layout::default());
        assert_eq!(
            Layout::parse("sidebar=wide\npreview=NaN\nview=cards\nzoom=x\nsort=colour\ndescending=yes\nother=3"),
            Layout::default()
        );
        // Folders used to have a switch of their own, now only the order by type has them first.
        assert_eq!(Layout::parse("folders_first=false"), Layout::default());
        let clamped = Layout::parse("sidebar = 5\npreview=99999\nzoom=9");
        assert_eq!((clamped.sidebar, clamped.preview, clamped.zoom), (140., 720., ZOOM_MAX));
    }
}
