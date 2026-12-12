//! Where each icon's drawing sits. Nerd Fonts draw most icons wider than a letter, starting at
//! its left edge, so an icon centred by the box the text system gives it sits off to the
//! right, each by its own amount. The extents here are read from the font file itself, so an
//! icon can be centred by what shows.

use std::{path::PathBuf, process::Command};

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Ink {
    /// How wide the drawing is, in ems.
    pub width: f32,
    /// How far right of the middle of its letter's box the middle of the drawing is, in ems.
    pub offset: f32,
}

/// The icons of one font, by character.
#[derive(Default)]
pub struct GlyphInk(Vec<(char, Ink)>);

impl GlyphInk {
    /// Measures the icons of the file the family resolves to. Without one, or in a font with
    /// no icons, every icon is taken to fill its box.
    pub fn load(family: &str) -> Self {
        font_file(family).and_then(|path| std::fs::read(path).ok()).map(|data| Self::measure(&data)).unwrap_or_default()
    }

    fn measure(data: &[u8]) -> Self {
        let Ok(face) = ttf_parser::Face::parse(data, 0) else { return Self::default() };
        let em = f32::from(face.units_per_em());
        let mut glyphs = Vec::new();
        let subtables = face.tables().cmap.map(|cmap| cmap.subtables);
        for subtable in subtables.into_iter().flatten().filter(|s| s.is_unicode()) {
            subtable.codepoints(|code| {
                let Some(ch) = char::from_u32(code).filter(|&c| is_icon(c)) else { return };
                let Some(id) = subtable.glyph_index(code) else { return };
                let (Some(rect), Some(advance)) = (face.glyph_bounding_box(id), face.glyph_hor_advance(id)) else {
                    return;
                };
                let (left, right) = (f32::from(rect.x_min), f32::from(rect.x_max));
                let offset = ((left + right) / 2. - f32::from(advance) / 2.) / em;
                glyphs.push((ch, Ink { width: (right - left) / em, offset }));
            });
        }
        glyphs.sort_by_key(|(ch, _)| *ch);
        glyphs.dedup_by_key(|(ch, _)| *ch);
        Self(glyphs)
    }

    pub fn get(&self, glyph: &str) -> Ink {
        let Some(ch) = glyph.chars().next() else { return Ink::default() };
        self.0.binary_search_by_key(&ch, |(c, _)| *c).map(|ix| self.0[ix].1).unwrap_or_default()
    }

    /// How wide the widest of these icons is drawn, in ems.
    pub fn widest<'a>(&self, glyphs: impl IntoIterator<Item = &'a str>) -> f32 {
        glyphs.into_iter().map(|glyph| self.get(glyph).width).fold(0., f32::max)
    }
}

/// Nerd Fonts keep their icons in Unicode's private use areas.
fn is_icon(ch: char) -> bool {
    matches!(ch, '\u{e000}'..='\u{f8ff}' | '\u{f0000}'..='\u{ffffd}')
}

/// The file fontconfig picks for the family, as the text system does.
fn font_file(family: &str) -> Option<PathBuf> {
    let output = Command::new("fc-match").args(["--format=%{file}", family]).output().ok()?;
    let path = PathBuf::from(String::from_utf8(output.stdout).ok()?.trim());
    path.is_file().then_some(path)
}
