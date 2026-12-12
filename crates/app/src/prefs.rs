//! The preferences, shared by every window and tab: a change shows everywhere at once.

use gpui::{App, Global};
use toca_core::settings::{self, Settings};

pub struct Prefs(Settings);

impl Global for Prefs {}

pub fn init(cx: &mut App) {
    cx.set_global(Prefs(settings::load()));
}

pub fn get(cx: &App) -> Settings {
    cx.global::<Prefs>().0
}

/// Changes a preference and writes it down. Tabs observe the global, so each picks it up.
pub fn change(cx: &mut App, change: impl FnOnce(&mut Settings)) {
    change(&mut cx.global_mut::<Prefs>().0);
    if let Err(error) = settings::save(get(cx)) {
        eprintln!("toca: couldn't keep the preferences: {error}");
    }
}
