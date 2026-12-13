//! The password an archive is locked with, asked for when taking it apart finds it wants one.

use super::*;

/// The question over the view for an archive's password, answered with Enter or Esc.
pub(super) struct PasswordPrompt {
    archive: PathBuf,
    /// The archives picked with it that weren't reached yet, taken apart after it.
    rest: Vec<PathBuf>,
    /// A password was given, and didn't open it.
    wrong: bool,
    pub(super) input: Entity<TextInput>,
    _events: Subscription,
}

fn name(path: &Path) -> String {
    path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
}

impl Browser {
    pub(super) fn ask_password(&mut self, archive: PathBuf, rest: Vec<PathBuf>, wrong: bool, cx: &mut Context<Self>) {
        let input = cx.new(|cx| TextInput::new("Password", cx).secret());
        let events = cx.subscribe(&input, |this, _, event: &InputEvent, cx| match event {
            InputEvent::Submit => this.answer_password(true, cx),
            InputEvent::Cancel => this.answer_password(false, cx),
            InputEvent::Changed => {}
        });
        self.password = Some(PasswordPrompt { archive, rest, wrong, input, _events: events });
        // The field takes the keys once it's drawn.
        self.refocus_list = true;
        cx.notify();
    }

    /// Takes the archive apart again with what was typed, or leaves it.
    fn answer_password(&mut self, open: bool, cx: &mut Context<Self>) {
        let Some(prompt) = self.password.take() else { return };
        self.refocus_list = true;
        if open {
            let passphrase = prompt.input.read(cx).text().to_string();
            let archives = std::iter::once(prompt.archive).chain(prompt.rest).collect();
            let asker = cx.entity_id();
            self.ops.update(cx, |ops, cx| ops.extract(archives, Some(passphrase), asker, cx));
        } else {
            self.flash(format!("Didn't extract {}", name(&prompt.archive)), cx);
        }
        cx.notify();
    }

    pub(super) fn render_password(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let prompt = self.password.as_ref()?;
        let theme = cx.global::<Theme>().clone();
        let detail = match prompt.wrong {
            true => "That password didn't open it. Try again.",
            false => "Type its password to extract it.",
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
                .id("password")
                .absolute()
                .inset_0()
                .occlude()
                .flex()
                .items_center()
                .justify_center()
                .bg(theme.bg.opacity(0.6))
                // A click beside the card keeps it, with what was typed, rather than close it
                // and let the second click of a double click open what was under it.
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, _, cx| {
                        this.refocus_list = true;
                        cx.notify();
                    }),
                )
                .child(
                    div()
                        .id("password-card")
                        .w(px(380.))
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
                            div()
                                .font_weight(gpui::FontWeight::BOLD)
                                .child(format!("“{}” is locked", name(&prompt.archive))),
                        )
                        .child(div().text_color(if prompt.wrong { theme.error } else { theme.muted }).child(detail))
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
                                .child(prompt.input.clone()),
                        )
                        .child(
                            div()
                                .mt_3()
                                .flex()
                                .justify_end()
                                .gap_2()
                                .child(
                                    button("password-cancel", theme.fg)
                                        .on_click(cx.listener(|this, _, _, cx| this.answer_password(false, cx)))
                                        .child("Cancel  Esc"),
                                )
                                .child(
                                    button("password-extract", theme.fg)
                                        .on_click(cx.listener(|this, _, _, cx| this.answer_password(true, cx)))
                                        .child("Extract  Enter"),
                                ),
                        ),
                )
                .into_any_element(),
        )
    }
}
