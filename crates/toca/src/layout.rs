//! The window's layout: the panes beside the list, how the list shows a folder, and the order
//! it's in. It belongs to the window rather than to a tab, so switching tabs leaves it as it is,
//! and all of it but whether the preview is open is remembered between runs.

use gpui::{App, Global};
use toca_core::layout::{self, Layout};

pub struct WindowLayout {
    pub saved: Layout,
    /// Closed when toca starts: the list has the room until the preview is asked for.
    pub preview: bool,
}

impl Global for WindowLayout {}

pub fn init(cx: &mut App) {
    cx.set_global(WindowLayout { saved: layout::load(), preview: false });
}

pub fn get(cx: &App) -> &WindowLayout {
    cx.global::<WindowLayout>()
}

pub fn saved(cx: &App) -> Layout {
    get(cx).saved
}

pub fn toggle_preview(cx: &mut App) {
    let window = cx.global_mut::<WindowLayout>();
    window.preview = !window.preview;
}

/// Changes what's remembered, and writes it down.
pub fn change(cx: &mut App, change: impl FnOnce(&mut Layout)) {
    change(&mut cx.global_mut::<WindowLayout>().saved);
    save(cx);
}

pub fn save(cx: &App) {
    if let Err(error) = layout::save(saved(cx)) {
        eprintln!("toca: couldn't keep the window's layout: {error}");
    }
}
