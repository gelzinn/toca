//! The panes beside the list: the places on the left and the preview on the right. Their widths
//! and whether the preview is open belong to the window rather than to a tab, so switching tabs
//! leaves them as they are.

use gpui::{App, Global};
use toca_core::panels::{self, Widths};

pub struct Panels {
    pub widths: Widths,
    /// Closed when toca starts: the list has the room until the preview is asked for.
    pub preview: bool,
}

impl Global for Panels {}

pub fn init(cx: &mut App) {
    cx.set_global(Panels { widths: panels::load(), preview: false });
}

pub fn get(cx: &App) -> &Panels {
    cx.global::<Panels>()
}

pub fn toggle_preview(cx: &mut App) {
    let panels = cx.global_mut::<Panels>();
    panels.preview = !panels.preview;
}

pub fn save(cx: &App) {
    if let Err(error) = panels::save(get(cx).widths) {
        eprintln!("toca: couldn't keep the panes' widths: {error}");
    }
}
