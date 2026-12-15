//! The passphrase of an encrypted drive (LUKS, BitLocker), asked for when it's mounted.

use gpui::{
    AnyElement, AppContext, Context, Entity, Hsla, InteractiveElement, IntoElement, MouseButton, ParentElement,
    StatefulInteractiveElement, Styled, Subscription, div, prelude::FluentBuilder, px,
};
use toca_core::drives::{self, UnlockError, Unmounted};

use super::Workspace;
use crate::{
    text_input::{InputEvent, TextInput},
    theme::Theme,
};

/// The question over the window for a drive's passphrase, answered with Enter or Esc.
pub(super) struct UnlockPrompt {
    drive: Unmounted,
    /// Open the drive in the tab in front once it's mounted.
    open: bool,
    /// A passphrase was given, and didn't unlock it.
    wrong: bool,
    /// udisks is trying the passphrase given.
    trying: bool,
    pub(super) input: Entity<TextInput>,
    _events: Subscription,
}

impl Workspace {
    pub(super) fn ask_passphrase(&mut self, drive: Unmounted, open: bool, wrong: bool, cx: &mut Context<Self>) {
        let input = cx.new(|cx| TextInput::new("Passphrase or recovery key", cx).secret());
        let events = cx.subscribe(&input, |this, _, event: &InputEvent, cx| match event {
            InputEvent::Submit => this.answer_passphrase(true, cx),
            InputEvent::Cancel => this.answer_passphrase(false, cx),
            InputEvent::Changed => {}
        });
        self.unlock = Some(UnlockPrompt { drive, open, wrong, trying: false, input, _events: events });
        self.focus_unlock = true;
        cx.notify();
    }

    /// Unlocks the drive with what was typed and mounts it, or leaves it.
    fn answer_passphrase(&mut self, unlock: bool, cx: &mut Context<Self>) {
        let Some(prompt) = self.unlock.as_mut() else { return };
        if prompt.trying {
            return;
        }
        if !unlock {
            self.unlock = None;
            self.focus_active = true;
            cx.notify();
            return;
        }
        let passphrase = prompt.input.read(cx).text().to_string();
        if passphrase.is_empty() {
            return;
        }
        prompt.trying = true;
        let device = prompt.drive.device.clone();
        let trying = cx.background_spawn(async move { drives::unlock(&device, &passphrase) });
        cx.spawn(async move |this, cx| {
            let result = trying.await;
            this.update(cx, |this, cx| {
                let Some(prompt) = this.unlock.take() else { return };
                let (drive, open) = (prompt.drive, prompt.open);
                match result {
                    Ok(unlocked) => {
                        this.focus_active = true;
                        let inside = Unmounted { device: unlocked, locked: false, ..drive };
                        this.mount(inside, open, cx);
                    }
                    Err(UnlockError::WrongPassphrase) => this.ask_passphrase(drive, open, true, cx),
                    Err(UnlockError::Failed(why)) => {
                        this.focus_active = true;
                        this.flash(format!("Couldn't unlock {}: {why}", drive.label), cx);
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    pub(super) fn render_unlock(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let prompt = self.unlock.as_ref()?;
        let theme = cx.global::<Theme>().clone();
        let detail = match (prompt.trying, prompt.wrong) {
            (true, _) => "Unlocking…",
            (false, true) => "That didn't unlock it. Try again.",
            (false, false) => "It's encrypted. Type its passphrase, or its BitLocker recovery key, to unlock it.",
        };
        let button = |id: &'static str, color: Hsla| {
            div()
                .id(id)
                .h(px(30.))
                .px_4()
                .flex()
                .items_center()
                .rounded(theme.small_radius())
                .border_1()
                .border_color(theme.border)
                .text_color(color)
                .cursor_pointer()
                .hover(|s| s.bg(theme.hover))
        };
        Some(
            div()
                .id("unlock")
                .absolute()
                .inset_0()
                .occlude()
                .flex()
                .items_center()
                .justify_center()
                .bg(theme.bg.opacity(0.6))
                // A click beside the card keeps it, with what was typed, rather than close it
                // and let the second click of a double click land on what was under it.
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, _, cx| {
                        this.focus_unlock = true;
                        cx.notify();
                    }),
                )
                .child(
                    div()
                        .id("unlock-card")
                        .w(px(400.))
                        .p_5()
                        .flex()
                        .flex_col()
                        .gap_2()
                        .bg(theme.surface)
                        .text_color(theme.fg)
                        .border_1()
                        .border_color(theme.border)
                        .rounded(theme.radius.max(px(4.)))
                        .shadow_lg()
                        .child(
                            div().font_weight(gpui::FontWeight::BOLD).child(format!("Unlock “{}”", prompt.drive.label)),
                        )
                        .child(
                            div()
                                .text_color(if prompt.wrong && !prompt.trying { theme.error } else { theme.muted })
                                .child(detail),
                        )
                        .child(
                            div()
                                .mt_1()
                                .h(px(30.))
                                .px_2()
                                .flex()
                                .items_center()
                                .rounded(theme.small_radius())
                                .border_1()
                                .border_color(theme.accent)
                                .bg(theme.bg)
                                .when(prompt.trying, |field| field.opacity(0.5))
                                .child(prompt.input.clone()),
                        )
                        .child(
                            div()
                                .mt_3()
                                .flex()
                                .justify_end()
                                .gap_2()
                                .child(
                                    button("unlock-cancel", theme.fg)
                                        .on_click(cx.listener(|this, _, _, cx| this.answer_passphrase(false, cx)))
                                        .child("Cancel  Esc"),
                                )
                                .child(
                                    button("unlock-go", theme.fg)
                                        .on_click(cx.listener(|this, _, _, cx| this.answer_passphrase(true, cx)))
                                        .child("Unlock  Enter"),
                                ),
                        ),
                )
                .into_any_element(),
        )
    }
}
