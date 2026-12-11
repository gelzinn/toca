//! The Omarchy theme: the palette from `colors.toml`, light or dark.

use std::{collections::HashMap, fs, path::PathBuf};

/// A color as `0xRRGGBB`.
pub type Rgb = u32;

#[derive(Clone, Debug, PartialEq)]
pub struct Palette {
    pub accent: Rgb,
    pub background: Rgb,
    pub foreground: Rgb,
    /// The row highlight. Themes that don't name one get the accent blended into the
    /// background, so the selection always reads as the theme's own color.
    pub selection: Rgb,
    /// Panels a step off the background: the sidebar, the toolbar.
    pub surface: Rgb,
    /// Secondary text: sizes, dates, section titles.
    pub muted: Rgb,
    pub light: bool,
    /// Every color the file names, for anything beyond the roles above (`color1` for red).
    pub colors: HashMap<String, Rgb>,
}

/// What a machine without Omarchy gets: dark, with Omarchy's default yellow.
impl Default for Palette {
    fn default() -> Self {
        from_colors(HashMap::new(), None)
    }
}

/// The folder a theme switch replaces. Watching its parent catches the switch, since the
/// `theme` link itself is swapped rather than edited.
pub fn current_theme_dir() -> PathBuf {
    let state = std::env::var_os("XDG_STATE_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .unwrap_or_else(|| crate::places::home().join(".local/state"));
    state.join("omarchy/current/theme")
}

pub fn load() -> Palette {
    let dir = current_theme_dir();
    let Ok(text) = fs::read_to_string(dir.join("colors.toml")) else {
        return Palette::default();
    };
    let (colors, mode) = parse(&text);
    let light = match mode.as_deref() {
        Some("light") => Some(true),
        Some("dark") => Some(false),
        _ if dir.join("light.mode").exists() => Some(true),
        _ => None,
    };
    from_colors(colors, light)
}

fn from_colors(colors: HashMap<String, Rgb>, light: Option<bool>) -> Palette {
    let get = |key: &str| colors.get(key).copied();
    let background = get("background").unwrap_or(0x121212);
    let foreground = get("foreground").unwrap_or(0xdedede);
    let accent = get("accent").unwrap_or(0xffd60a);
    let light = light.unwrap_or_else(|| luminance(background) > 0.5);
    Palette {
        accent,
        background,
        foreground,
        selection: get("selection_background")
            .or_else(|| get("selection"))
            .unwrap_or_else(|| mix(background, accent, 0.35)),
        surface: get("lighter_background").unwrap_or_else(|| mix(background, foreground, 0.05)),
        // Secondary text has to stay readable: a theme's muted color is often meant for
        // borders and placeholders, too faint for sizes and dates.
        muted: get("muted")
            .or_else(|| get("color8"))
            .filter(|&c| contrast(c, background) >= MIN_MUTED_CONTRAST)
            .unwrap_or_else(|| readable_mix(background, foreground)),
        light,
        colors,
    }
}

/// Reads `key = value` lines. Omarchy themes write colors quoted, bare, or followed by a
/// comment, and all three have to read the same. Returns the colors and the `mode` key.
pub fn parse(text: &str) -> (HashMap<String, Rgb>, Option<String>) {
    let mut colors = HashMap::new();
    let mut mode = None;
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with('#') || line.starts_with('[') {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else { continue };
        let key = key.trim().trim_matches('"');
        let value = value_of(value);
        if key == "mode" {
            mode = Some(value.to_lowercase());
        } else if let Some(rgb) = parse_hex(value) {
            colors.insert(key.to_string(), rgb);
        }
    }
    (colors, mode)
}

/// The value after `=`: up to the closing quote when quoted (a `#` inside quotes is the color,
/// not a comment), otherwise up to a trailing `# comment`, keeping the `#` a bare hex color
/// starts with.
fn value_of(raw: &str) -> &str {
    let raw = raw.trim();
    for quote in ['"', '\''] {
        if let Some(rest) = raw.strip_prefix(quote) {
            return rest.split(quote).next().unwrap_or(rest);
        }
    }
    let search_from = usize::from(raw.starts_with('#'));
    match raw[search_from..].find('#') {
        Some(at) => raw[..search_from + at].trim(),
        None => raw,
    }
}

fn parse_hex(value: &str) -> Option<Rgb> {
    let hex = value.strip_prefix('#').unwrap_or(value);
    let hex = match hex.len() {
        6 => hex.to_string(),
        // `#abc` is shorthand for `#aabbcc`; an eight-digit color keeps its RGB.
        3 => hex.chars().flat_map(|c| [c, c]).collect(),
        8 => hex[..6].to_string(),
        _ => return None,
    };
    u32::from_str_radix(&hex, 16).ok()
}

/// The six hues icons are tinted with.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hue {
    Red,
    Green,
    Yellow,
    Blue,
    Magenta,
    Cyan,
}

impl Palette {
    /// A hue by name (`red`, the current format) or by terminal slot (`color1`, the older
    /// format most user themes still use).
    pub fn hue(&self, hue: Hue) -> Option<Rgb> {
        let (name, slot) = match hue {
            Hue::Red => ("red", "color1"),
            Hue::Green => ("green", "color2"),
            Hue::Yellow => ("yellow", "color3"),
            Hue::Blue => ("blue", "color4"),
            Hue::Magenta => ("magenta", "color5"),
            Hue::Cyan => ("cyan", "color6"),
        };
        self.colors.get(name).or_else(|| self.colors.get(slot)).copied()
    }
}

/// WCAG's floor for large text, which sizes and dates in a list are close enough to.
const MIN_MUTED_CONTRAST: f32 = 3.0;

/// The background mixed toward the text just far enough to read as secondary text.
fn readable_mix(background: Rgb, foreground: Rgb) -> Rgb {
    let mut t = 0.55;
    let mut color = mix(background, foreground, t);
    while contrast(color, background) < MIN_MUTED_CONTRAST && t < 1.0 {
        t = (t + 0.05).min(1.0);
        color = mix(background, foreground, t);
    }
    color
}

/// WCAG contrast ratio between two colors, from 1 (none) to 21.
pub fn contrast(a: Rgb, b: Rgb) -> f32 {
    let (x, y) = (luminance(a), luminance(b));
    (x.max(y) + 0.05) / (x.min(y) + 0.05)
}

/// Mixes `b` into `a` by `t` (0 is all `a`, 1 is all `b`).
pub fn mix(a: Rgb, b: Rgb, t: f32) -> Rgb {
    let channel = |shift: u32| {
        let x = ((a >> shift) & 0xff) as f32;
        let y = ((b >> shift) & 0xff) as f32;
        ((x + (y - x) * t).round() as u32).min(255) << shift
    };
    channel(16) | channel(8) | channel(0)
}

/// Relative luminance per WCAG, from 0 (black) to 1 (white).
pub fn luminance(rgb: Rgb) -> f32 {
    let linear = |shift: u32| {
        let c = ((rgb >> shift) & 0xff) as f32 / 255.0;
        if c <= 0.03928 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) }
    };
    0.2126 * linear(16) + 0.7152 * linear(8) + 0.0722 * linear(0)
}

/// Black or white, whichever reads better on `background`: text on the accent can't be a fixed
/// color, since accents range from pale yellow to deep blue.
pub fn readable_on(background: Rgb) -> Rgb {
    if luminance(background) > 0.4 { 0x000000 } else { 0xffffff }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quoted_bare_and_commented() {
        let (colors, mode) = parse(
            "mode = \"light\"\naccent = \"#4d5bb6\"\nbackground = #fafafa # paper\n\
             foreground='#111'\n# comment = #ffffff\n[section]\nbogus = \"nope\"\n",
        );
        assert_eq!(mode.as_deref(), Some("light"));
        assert_eq!(colors["accent"], 0x4d5bb6);
        assert_eq!(colors["background"], 0xfafafa);
        assert_eq!(colors["foreground"], 0x111111);
        assert!(!colors.contains_key("comment") && !colors.contains_key("bogus"));
    }

    #[test]
    fn roles_fall_back_from_the_palette() {
        let (colors, _) = parse("background = \"#000000\"\naccent = \"#ffffff\"\n");
        let palette = from_colors(colors, None);
        assert!(!palette.light);
        assert_eq!(palette.selection, mix(0x000000, 0xffffff, 0.35));
        assert!(contrast(palette.muted, palette.background) >= MIN_MUTED_CONTRAST);
        assert_eq!(Palette::default().accent, 0xffd60a);
    }

    #[test]
    fn light_by_luminance_when_unmarked() {
        let (colors, _) = parse("background = \"#eff1f5\"\n");
        assert!(from_colors(colors, None).light);
    }

    #[test]
    fn hues_by_name_or_slot() {
        let (named, _) = parse("red = \"#d20f39\"\ncolor1 = \"#000001\"\n");
        let (slots, _) = parse("color1 = \"#d35f5f\"\n");
        assert_eq!(from_colors(named, None).hue(Hue::Red), Some(0xd20f39));
        assert_eq!(from_colors(slots, None).hue(Hue::Red), Some(0xd35f5f));
        assert_eq!(Palette::default().hue(Hue::Cyan), None);
    }

    #[test]
    fn faint_muted_falls_back_to_a_readable_mix() {
        let (colors, _) = parse("background = \"#eff1f5\"\nforeground = \"#4c4f69\"\nmuted = \"#acb0be\"\n");
        let palette = from_colors(colors, None);
        assert_ne!(palette.muted, 0xacb0be);
        assert!(contrast(palette.muted, palette.background) >= 3.0);
    }

    #[test]
    fn readable_text() {
        assert_eq!(readable_on(0xffd60a), 0x000000);
        assert_eq!(readable_on(0x4d5bb6), 0xffffff);
    }
}
