//! The window's colors, corners and type, taken from the desktop.

use std::{process::Command, sync::Arc};

use gpui::{App, Global, Hsla, Pixels, SharedString, px, rgb};
use toca_core::theme::{Hue, Palette, Rgb, mix, readable_on};

use crate::ink::GlyphInk;

#[derive(Clone)]
pub struct Theme {
    pub bg: Hsla,
    pub fg: Hsla,
    pub muted: Hsla,
    pub surface: Hsla,
    pub border: Hsla,
    pub hover: Hsla,
    pub selection: Hsla,
    pub accent: Hsla,
    /// Text on the accent, black or white as reads better.
    pub on_accent: Hsla,
    pub error: Hsla,
    /// Hyprland's window rounding, so panels inside the window match its corners.
    pub radius: Pixels,
    pub font: SharedString,
    pub text_size: Pixels,
    /// Where the font draws its icons, to centre them by.
    pub ink: Arc<GlyphInk>,
    palette: Palette,
}

impl Global for Theme {}

fn color(value: Rgb) -> Hsla {
    rgb(value).into()
}

impl Theme {
    /// Makes this the theme every window is drawn in, and the colour new windows show until
    /// their first frame is drawn.
    pub fn install(self, cx: &mut App) {
        gpui_platform_linux::set_window_placeholder(Some(self.bg.to_rgb()));
        cx.set_global(self);
    }

    pub fn new(palette: Palette, rounding: f32, font: SharedString) -> Self {
        let p = &palette;
        Self {
            bg: color(p.background),
            fg: color(p.foreground),
            muted: color(p.muted),
            surface: color(p.surface),
            border: color(mix(p.background, p.foreground, 0.10)),
            hover: color(mix(p.background, p.foreground, 0.07)),
            selection: color(p.selection),
            accent: color(p.accent),
            on_accent: color(readable_on(p.accent)),
            error: color(p.hue(Hue::Red).unwrap_or(0xe06c75)),
            radius: px(rounding),
            font,
            text_size: px(13.),
            ink: Arc::default(),
            palette,
        }
    }

    /// The desktop as it is now: the Omarchy palette, Hyprland's rounding and Omarchy's font.
    pub fn from_desktop() -> Self {
        let font = omarchy_font();
        let ink = Arc::new(GlyphInk::load(&font));
        Self { ink, ..Self::new(toca_core::theme::load(), hyprland_rounding(), font) }
    }

    /// Small things (rows, buttons) round less than the window, or they turn into pills when
    /// a theme rounds windows a lot.
    pub fn small_radius(&self) -> Pixels {
        self.radius.min(px(4.))
    }

    /// A palette hue for icon tints; themes that don't name it get the muted color.
    pub fn hue(&self, hue: Hue) -> Hsla {
        self.palette.hue(hue).map(color).unwrap_or(self.muted)
    }
}

/// Reads `decoration:rounding` from Hyprland. Outside Hyprland the corners stay square, which
/// is also Omarchy's default.
fn hyprland_rounding() -> f32 {
    let Ok(output) = Command::new("hyprctl").args(["getoption", "decoration:rounding", "-j"]).output() else {
        return 0.;
    };
    let text = String::from_utf8_lossy(&output.stdout);
    text.split("\"int\":")
        .nth(1)
        .and_then(|rest| rest.trim_start().split(|c: char| !c.is_ascii_digit()).next())
        .and_then(|n| n.parse().ok())
        .unwrap_or(0.)
}

/// The font Omarchy uses everywhere (Setup > Font). It's a Nerd Font, which is also where the
/// file icons come from.
fn omarchy_font() -> SharedString {
    Command::new("omarchy-font-current")
        .output()
        .ok()
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .filter(|f| !f.is_empty())
        .unwrap_or_else(|| "JetBrainsMono Nerd Font".into())
        .into()
}
