//! The chip that follows the pointer while files are dragged, drawn again for the desktop to
//! move with the pointer once they're out of the window, where GPUI draws nothing: the same
//! icon and name, in the same colors and font, with a shadow like the one it has inside.

use std::sync::Arc;

use gpui::{App, Global, Hsla, LineLayout, Pixels, PlatformTextSystem, Point, RenderGlyphParams, Rgba, Window, font};
use gpui_platform_linux::{DragIcon, set_drag_icon};

use crate::theme::Theme;

/// The text system GPUI draws with, so the chip's letters come out as the window's do.
#[derive(Clone)]
pub struct Glyphs(pub Arc<dyn PlatformTextSystem>);

impl Global for Glyphs {}

/// The chip's room inside, around its icon and name, and between them, as in the window.
const PAD_X: f32 = 8.;
const PAD_Y: f32 = 4.;
const GAP: f32 = 8.;
const BORDER: f32 = 1.;
/// GPUI's line height, for text that doesn't name one.
const LINE: f32 = 1.618034;
/// The room around the chip for its shadow.
const MARGIN: f32 = 8.;
/// How wide a name is drawn, past which its end is cut off.
const WIDEST_NAME: f32 = 320.;
/// Where the chip sits from the pointer, as in the window.
const FROM_POINTER: (f32, f32) = (12., 8.);

/// Draws the chip of `glyph` and `label` for the drag about to leave the window, which takes
/// it from there.
pub fn hand_over(glyph: &str, label: &str, window: &Window, cx: &App) {
    set_drag_icon(draw(glyph, label, window.scale_factor(), cx));
}

fn draw(glyph: &str, label: &str, scale_factor: f32, cx: &App) -> Option<DragIcon> {
    let text = cx.try_global::<Glyphs>()?.0.as_ref();
    let theme = cx.global::<Theme>();
    let font_id = text.font_id(&font(theme.font.clone())).ok()?;
    let font_size = theme.text_size;
    let shape = |s: &str| text.layout_line(s, font_size, &[gpui::FontRun { len: s.len(), font_id }]);
    let icon = shape(glyph);
    let name = shape(&cut(label, &shape));

    // Drawn at a whole number of pixels to the logical one; a compositor at a fractional scale
    // makes it smaller.
    let scale = scale_factor.ceil().max(1.);
    let line = (f32::from(font_size) * LINE).round();
    let chip_w = (2. * (BORDER + PAD_X) + f32::from(icon.width) + GAP + f32::from(name.width)).ceil();
    let chip_h = 2. * (BORDER + PAD_Y) + line;
    let (width, height) = ((chip_w + 2. * MARGIN) * scale, (chip_h + 2. * MARGIN) * scale);
    let mut canvas = Canvas::new(width as usize, height as usize);

    let chip = Rect { x: MARGIN * scale, y: MARGIN * scale, w: chip_w * scale, h: chip_h * scale };
    let radius = f32::from(theme.small_radius()) * scale;
    canvas.shadow(&chip, radius, scale);
    canvas.fill(&chip, radius, theme.border);
    canvas.fill(&chip.inset(BORDER * scale), (radius - BORDER * scale).max(0.), theme.surface);

    let left = MARGIN + BORDER + PAD_X;
    let top = MARGIN + BORDER + PAD_Y;
    let baseline =
        |layout: &LineLayout| top + (line - f32::from(layout.ascent + layout.descent)) / 2. + f32::from(layout.ascent);
    // Icons are moved by how far off the middle of their box the font draws them, as in the
    // window.
    let nudge = f32::from(font_size) * theme.ink.get(glyph).offset;
    let name_left = left + f32::from(icon.width) + GAP;
    canvas.text(text, &icon, (left - nudge, baseline(&icon)), scale, theme.accent);
    canvas.text(text, &name, (name_left, baseline(&name)), scale, theme.fg);

    Some(DragIcon {
        width: width as u32,
        height: height as u32,
        pixels: canvas.into_bgra(),
        scale: scale as u32,
        offset: ((FROM_POINTER.0 - MARGIN) as i32, (FROM_POINTER.1 - MARGIN) as i32),
    })
}

/// `label` as drawn: whole when it fits, otherwise as much of its start as fits before "…".
fn cut(label: &str, shape: &impl Fn(&str) -> LineLayout) -> String {
    let fits = |s: &str| f32::from(shape(s).width) <= WIDEST_NAME;
    if fits(label) {
        return label.to_string();
    }
    let chars: Vec<char> = label.chars().collect();
    let with_end = |n: usize| chars[..n].iter().chain(['…'].iter()).collect::<String>();
    let (mut shortest, mut longest) = (0, chars.len());
    while shortest < longest {
        let n = (shortest + longest).div_ceil(2);
        if fits(&with_end(n)) { shortest = n } else { longest = n - 1 }
    }
    with_end(shortest)
}

/// A rectangle in the picture's pixels.
struct Rect {
    x: f32,
    y: f32,
    w: f32,
    h: f32,
}

impl Rect {
    fn inset(&self, by: f32) -> Rect {
        Rect { x: self.x + by, y: self.y + by, w: self.w - 2. * by, h: self.h - 2. * by }
    }

    /// How far the middle of pixel (`px`, `py`) is outside the rectangle with corners rounded
    /// by `radius`: negative inside.
    fn distance(&self, px: f32, py: f32, radius: f32) -> f32 {
        let (cx, cy) = (self.x + self.w / 2., self.y + self.h / 2.);
        let qx = (px + 0.5 - cx).abs() - (self.w / 2. - radius);
        let qy = (py + 0.5 - cy).abs() - (self.h / 2. - radius);
        qx.max(0.).hypot(qy.max(0.)) + qx.max(qy).min(0.) - radius
    }
}

/// Premultiplied red, green, blue and alpha, from 0 to 1, row after row.
struct Canvas {
    width: usize,
    height: usize,
    pixels: Vec<[f32; 4]>,
}

impl Canvas {
    fn new(width: usize, height: usize) -> Self {
        Self { width, height, pixels: vec![[0.; 4]; width * height] }
    }

    /// Lays `color`, straight, over pixel (`x`, `y`) as much as `cover` says.
    fn over(&mut self, x: usize, y: usize, color: [f32; 4], cover: f32) {
        let alpha = color[3] * cover;
        if alpha <= 0. {
            return;
        }
        let pixel = &mut self.pixels[y * self.width + x];
        for (channel, value) in pixel.iter_mut().zip([color[0] * alpha, color[1] * alpha, color[2] * alpha, alpha]) {
            *channel = value + *channel * (1. - alpha);
        }
    }

    fn fill(&mut self, rect: &Rect, radius: f32, color: Hsla) {
        let color = rgba(color);
        for y in 0..self.height {
            for x in 0..self.width {
                let cover = (0.5 - rect.distance(x as f32, y as f32, radius)).clamp(0., 1.);
                self.over(x, y, color, cover);
            }
        }
    }

    /// A soft shadow a little below `rect`, fading out over the margin.
    fn shadow(&mut self, rect: &Rect, radius: f32, scale: f32) {
        let below = Rect { y: rect.y + 2. * scale, ..*rect };
        let reach = (MARGIN - 2.) * scale;
        for y in 0..self.height {
            for x in 0..self.width {
                let fade = (1. - below.distance(x as f32, y as f32, radius) / reach).clamp(0., 1.);
                self.over(x, y, [0., 0., 0., 0.18], fade * fade);
            }
        }
    }

    /// Draws the glyphs of `layout` in `color`, its baseline starting at `origin`, in logical
    /// pixels.
    fn text(
        &mut self,
        text: &dyn PlatformTextSystem,
        layout: &LineLayout,
        origin: (f32, f32),
        scale: f32,
        color: Hsla,
    ) {
        let color = rgba(color);
        for run in &layout.runs {
            for glyph in run.glyphs.iter() {
                let params = RenderGlyphParams {
                    font_id: run.font_id,
                    glyph_id: glyph.id,
                    font_size: layout.font_size,
                    subpixel_variant: Point::default(),
                    scale_factor: scale,
                    is_emoji: glyph.is_emoji,
                    subpixel_rendering: false,
                    dilation: 0,
                };
                let Ok(bounds) = text.glyph_raster_bounds(&params) else { continue };
                if bounds.size.width.0 <= 0 || bounds.size.height.0 <= 0 {
                    continue;
                }
                let Ok((size, bytes)) = text.rasterize_glyph(&params, bounds) else { continue };
                let at = |start: f32, offset: Pixels| ((start + f32::from(offset)) * scale).floor() as i32;
                let left = at(origin.0, glyph.position.x) + bounds.origin.x.0;
                let top = at(origin.1, glyph.position.y) + bounds.origin.y.0;
                let (w, h) = (size.width.0 as usize, size.height.0 as usize);
                let colored = bytes.len() == w * h * 4;
                for row in 0..h {
                    for col in 0..w {
                        let (x, y) = (left + col as i32, top + row as i32);
                        if x < 0 || y < 0 || x as usize >= self.width || y as usize >= self.height {
                            continue;
                        }
                        let (x, y) = (x as usize, y as usize);
                        if colored {
                            let [b, g, r, a] = bytes[(row * w + col) * 4..][..4] else { continue };
                            let unit = |v: u8| f32::from(v) / 255.;
                            self.over(x, y, [unit(r), unit(g), unit(b), unit(a)], 1.);
                        } else {
                            self.over(x, y, color, f32::from(bytes[row * w + col]) / 255.);
                        }
                    }
                }
            }
        }
    }

    /// The picture in `wl_shm`'s ARGB8888: blue, green, red, alpha, premultiplied.
    fn into_bgra(self) -> Vec<u8> {
        let byte = |v: f32| (v.clamp(0., 1.) * 255.).round() as u8;
        self.pixels.iter().flat_map(|[r, g, b, a]| [byte(*b), byte(*g), byte(*r), byte(*a)]).collect()
    }
}

fn rgba(color: Hsla) -> [f32; 4] {
    let Rgba { r, g, b, a } = color.into();
    [r, g, b, a]
}
