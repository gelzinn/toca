//! The settings, as a page in place of the tabs: a click on the gear at the foot of the sidebar
//! or Ctrl+, opens it, and Esc, the arrow back or a place in the sidebar leave it.

use gpui::{
    App, Context, EventEmitter, FocusHandle, Focusable, KeyBinding, ScrollHandle, Window, actions, div, prelude::*, px,
};
use toca_core::settings::Settings;

use crate::{icons, prefs, theme::Theme};

actions!(settings_page, [CloseSettings, NextSetting, PrevSetting, ToggleSetting]);

pub struct Closed;

/// A setting that's on or off, with what it does in words.
struct Switch {
    title: &'static str,
    about: &'static str,
    on: fn(&Settings) -> bool,
    flip: fn(&mut Settings),
}

const GENERAL: [Switch; 2] = [
    Switch {
        title: "Folder sizes",
        about: "Count what each folder holds, through every folder inside, in the background. Each folder \
                shows the size it had last time at once. Slower on big folders and spinning disks.",
        on: |s| s.folder_sizes,
        flip: |s| s.folder_sizes = !s.folder_sizes,
    },
    Switch {
        title: "Git status",
        about: "In a git repository, mark files changed, new or ignored, and show the branch in the toolbar.",
        on: |s| s.git_status,
        flip: |s| s.git_status = !s.git_status,
    },
];

pub struct SettingsPage {
    focus: FocusHandle,
    /// The setting the keyboard is on.
    cursor: usize,
    scroll: ScrollHandle,
}

impl SettingsPage {
    pub fn new(cx: &mut Context<Self>) -> Self {
        Self { focus: cx.focus_handle(), cursor: 0, scroll: ScrollHandle::new() }
    }

    fn flip(&mut self, ix: usize, cx: &mut Context<Self>) {
        let Some(switch) = GENERAL.get(ix) else { return };
        self.cursor = ix;
        prefs::change(cx, switch.flip);
        cx.notify();
    }

    fn step(&mut self, by: isize, cx: &mut Context<Self>) {
        self.cursor = self.cursor.saturating_add_signed(by).min(GENERAL.len() - 1);
        cx.notify();
    }
}

impl EventEmitter<Closed> for SettingsPage {}

impl Focusable for SettingsPage {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

/// A switch drawn as a pill with its knob at the side it's set to.
fn toggle(on: bool, theme: &Theme) -> impl IntoElement {
    div()
        .w(px(34.))
        .h(px(20.))
        .flex_shrink_0()
        .px(px(3.))
        .flex()
        .items_center()
        .when(on, |pill| pill.justify_end())
        .rounded_full()
        .bg(if on { theme.accent } else { theme.border })
        .child(div().size(px(14.)).rounded_full().bg(if on { theme.on_accent } else { theme.muted }))
}

impl Render for SettingsPage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.global::<Theme>().clone();
        let settings = prefs::get(cx);
        let focused = self.focus.is_focused(window);
        let card_radius = theme.radius.max(px(4.));
        let inner = (card_radius - px(1.)).max(px(0.));
        let rows = GENERAL.iter().enumerate().map(|(ix, switch)| {
            let on = (switch.on)(&settings);
            div()
                .id(("setting", ix))
                .px_4()
                .py_3()
                .flex()
                .items_center()
                .gap_6()
                .cursor_pointer()
                .when(ix > 0, |row| row.border_t_1().border_color(theme.border))
                // A row's color stops at the card's rounded corners: GPUI clips children to a
                // square, so the first and last rows round their own outer corners.
                .when(ix == 0, |row| row.rounded_t(inner))
                .when(ix + 1 == GENERAL.len(), |row| row.rounded_b(inner))
                .hover(|row| row.bg(theme.hover))
                .when(focused && ix == self.cursor, |row| row.bg(theme.selection))
                .on_click(cx.listener(move |this, _, _, cx| this.flip(ix, cx)))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap_0p5()
                        .child(switch.title)
                        .child(div().text_size(px(12.)).text_color(theme.muted).child(switch.about)),
                )
                .child(toggle(on, &theme))
        });
        let section = |title: &'static str| {
            // In line with the rows' text: their padding, past the card's border.
            div()
                .mb_2()
                .pl(px(17.))
                .text_size(px(12.))
                .text_color(theme.muted)
                .font_weight(gpui::FontWeight::BOLD)
                .child(title)
        };
        div()
            .key_context("Settings Overlay")
            .track_focus(&self.focus)
            .on_action(cx.listener(|_, _: &CloseSettings, _, cx| cx.emit(Closed)))
            .on_action(cx.listener(|this, _: &NextSetting, _, cx| this.step(1, cx)))
            .on_action(cx.listener(|this, _: &PrevSetting, _, cx| this.step(-1, cx)))
            .on_action(cx.listener(|this, _: &ToggleSetting, _, cx| this.flip(this.cursor, cx)))
            .size_full()
            .flex()
            .flex_col()
            .bg(theme.bg)
            .child(
                div()
                    // The same height, padding and back button as a folder's toolbar, so going
                    // back is where it always is.
                    .h(px(44.))
                    .flex_shrink_0()
                    .px_2()
                    .flex()
                    .items_center()
                    .gap_1()
                    .child(
                        div()
                            .id("settings-back")
                            .size(px(28.))
                            .flex()
                            .flex_shrink_0()
                            .items_center()
                            .justify_center()
                            .rounded(theme.small_radius())
                            .text_color(theme.fg)
                            .cursor_pointer()
                            .hover(|s| s.bg(theme.hover))
                            .on_click(cx.listener(|_, _, _, cx| cx.emit(Closed)))
                            .child(icons::BACK),
                    )
                    .child(div().ml_2().font_weight(gpui::FontWeight::BOLD).child("Settings"))
                    .child(div().flex_1())
                    .child(div().text_size(px(12.)).text_color(theme.muted).child("Esc to go back")),
            )
            .child(
                div().id("settings-scroll").flex_1().min_h_0().overflow_y_scroll().track_scroll(&self.scroll).child(
                    div().w_full().flex().justify_center().child(
                        div().w_full().max_w(px(720.)).px_6().py_6().flex().flex_col().child(section("GENERAL")).child(
                            div()
                                .flex()
                                .flex_col()
                                .bg(theme.surface)
                                .border_1()
                                .border_color(theme.border)
                                .rounded(card_radius)
                                .children(rows),
                        ),
                    ),
                ),
            )
    }
}

pub fn bind_keys(cx: &mut App) {
    let context = Some("Settings");
    cx.bind_keys([
        KeyBinding::new("escape", CloseSettings, context),
        KeyBinding::new("ctrl-,", CloseSettings, context),
        KeyBinding::new("down", NextSetting, context),
        KeyBinding::new("up", PrevSetting, context),
        KeyBinding::new("space", ToggleSetting, context),
        KeyBinding::new("enter", ToggleSetting, context),
    ]);
}
