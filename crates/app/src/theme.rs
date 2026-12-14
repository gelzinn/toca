//! The window's colors, corners and type, taken from the desktop.

use std::{
    process::Command,
    sync::{Arc, Mutex},
    thread::JoinHandle,
};

use gpui::{App, AppContext as _, Global, Hsla, Pixels, SharedString, px, rgb};
use toca_core::theme::{Hue, Palette, Rgb, mix, readable_on};

use crate::ink::GlyphInk;

/// The font Omarchy installs and uses unless it's been changed, which a window is drawn in
/// until the one in use is known.
const DEFAULT_FONT: &str = "JetBrainsMono Nerd Font";

/// The desktop's look, from the thread `start_reading_look` starts.
static EARLY_LOOK: Mutex<Option<JoinHandle<Look>>> = Mutex::new(None);

/// What of the theme takes other programs to tell: Omarchy's font, with its icons measured,
/// and Hyprland's rounding.
struct Look {
    font: SharedString,
    ink: GlyphInk,
    rounding: f32,
}

impl Look {
    fn read() -> Self {
        let font = omarchy_font();
        let ink = GlyphInk::load(&font);
        Self { font, ink, rounding: hyprland_rounding() }
    }
}

/// Starts asking Omarchy for its font, measuring the font's icons and asking Hyprland for its
/// rounding on a thread of its own: together they take a few tens of milliseconds, which the
/// first window needn't wait for to show.
pub fn start_reading_look() {
    let thread = std::thread::Builder::new().name("look".into()).spawn(Look::read).ok();
    if let Ok(mut early) = EARLY_LOOK.lock() {
        *early = thread;
    }
}

/// The look the thread `start_reading_look` started has read, or the desktop's now.
fn early_look() -> Look {
    let early = EARLY_LOOK.lock().ok().and_then(|mut early| early.take());
    early.and_then(|thread| thread.join().ok()).unwrap_or_else(Look::read)
}

/// Puts the desktop's font and rounding in the theme once they're read, then calls `then`.
/// Until then the window is drawn in the theme's colours alone: it shows only its background
/// before they're read, the GPU taking longer to get ready.
pub fn apply_look_when_read(cx: &mut App, then: impl FnOnce(&mut App) + 'static) {
    let reading = cx.background_spawn(async { early_look() });
    cx.spawn(async move |cx| {
        let look = reading.await;
        cx.update(|cx| {
            cx.global::<Theme>().clone().with_look(look).install(cx);
            cx.refresh_windows();
            then(cx);
        });
    })
    .detach();
}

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
    /// Whether the font, its icons and the rounding are the desktop's, rather than the
    /// defaults a window opens with before they're read.
    pub has_look: bool,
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
            has_look: false,
            palette,
        }
    }

    /// The desktop as it is now: the Omarchy palette, Hyprland's rounding and Omarchy's font.
    pub fn from_desktop() -> Self {
        Self::colors_from_desktop().with_look(early_look())
    }

    /// The Omarchy palette, with Omarchy's default font and square corners until
    /// `apply_look_when_read` puts the desktop's in.
    pub fn colors_from_desktop() -> Self {
        Self::new(toca_core::theme::load(), 0., DEFAULT_FONT.into())
    }

    fn with_look(self, look: Look) -> Self {
        Self { radius: px(look.rounding), font: look.font, ink: Arc::new(look.ink), has_look: true, ..self }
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
        .unwrap_or_else(|| DEFAULT_FONT.into())
        .into()
}
