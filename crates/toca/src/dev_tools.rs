//! The programs a developer opens folders in, found once at startup.

use gpui::{App, Global};
use toca_core::launch::{self, Editor};

pub struct DevTools {
    /// Window editors on this machine, the preferred one first.
    pub editors: Vec<Editor>,
    /// The editor picked in Omarchy's settings, when it isn't one of `editors` already (nvim
    /// usually, which Omarchy opens in a terminal).
    pub omarchy_editor: Option<String>,
}

impl Global for DevTools {}

pub fn init(cx: &mut App) {
    let editors = launch::editors();
    let omarchy_editor = launch::omarchy_editor().filter(|name| {
        !editors.iter().any(|e| e.program.file_name().is_some_and(|f| f.to_string_lossy() == *name))
    });
    cx.set_global(DevTools { editors, omarchy_editor });
}
