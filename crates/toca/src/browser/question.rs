//! Deleting for good, which can't be taken back, so it's asked about first: Delete in the trash,
//! or Shift+Delete anywhere else. Shift+Delete in the trash is the answer already.

use super::*;

actions!(question, [QuestionYes, QuestionNo]);

/// A question over the view, waiting for Enter or Esc, or a click on one of its buttons.
pub(super) struct Question {
    paths: Vec<PathBuf>,
    focus: FocusHandle,
}

impl Browser {
    /// Delete, or Shift+Delete with `forever`, on what's selected.
    pub(super) fn delete_selected(&mut self, forever: bool, window: &mut Window, cx: &mut Context<Self>) {
        let paths = self.selected_paths();
        if paths.is_empty() || !self.may_change_files(cx) {
            return;
        }
        let in_trash = paths.iter().any(|p| trash::is_in_trash(p));
        match (in_trash, forever) {
            (false, false) => self.trash(paths, cx),
            (true, true) => self.ops.update(cx, |ops, cx| ops.delete_forever(paths, cx)),
            _ => self.ask_delete_forever(paths, window, cx),
        }
    }

    pub(super) fn ask_delete_forever(&mut self, paths: Vec<PathBuf>, window: &mut Window, cx: &mut Context<Self>) {
        let focus = cx.focus_handle();
        focus.focus(window, cx);
        self.question = Some(Question { paths, focus });
        cx.notify();
    }

    fn answer(&mut self, yes: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(question) = self.question.take() else { return };
        if yes {
            self.ops.update(cx, |ops, cx| ops.delete_forever(question.paths, cx));
        }
        self.restore_focus(window, cx);
        cx.notify();
    }

    pub(super) fn render_question(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let question = self.question.as_ref()?;
        let theme = cx.global::<Theme>().clone();
        let what = match question.paths.as_slice() {
            [one] => format!("“{}”", one.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()),
            several => format!("{} items", several.len()),
        };
        let from_trash = question.paths.iter().any(|p| trash::is_in_trash(p));
        let detail = match (from_trash, question.paths.len()) {
            (true, 1) => "It leaves the trash for good, and can't be restored.",
            (true, _) => "They leave the trash for good, and can't be restored.",
            (false, 1) => "It skips the trash, and can't be restored.",
            (false, _) => "They skip the trash, and can't be restored.",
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
                .key_context("Question Overlay")
                .track_focus(&question.focus)
                .on_action(cx.listener(|this, _: &QuestionYes, window, cx| this.answer(true, window, cx)))
                .on_action(cx.listener(|this, _: &QuestionNo, window, cx| this.answer(false, window, cx)))
                .id("question")
                .absolute()
                .inset_0()
                .flex()
                .items_center()
                .justify_center()
                .bg(theme.bg.opacity(0.6))
                .on_click(cx.listener(|this, _, window, cx| this.answer(false, window, cx)))
                .child(
                    div()
                        .id("question-card")
                        .on_click(|_, _, cx| cx.stop_propagation())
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
                        .child(div().font_weight(gpui::FontWeight::BOLD).child(format!("Delete {what} forever?")))
                        .child(div().text_color(theme.muted).child(detail))
                        .child(
                            div()
                                .mt_3()
                                .flex()
                                .justify_end()
                                .gap_2()
                                .child(
                                    button("question-no", theme.fg)
                                        .on_click(cx.listener(|this, _, window, cx| this.answer(false, window, cx)))
                                        .child("Cancel  Esc"),
                                )
                                .child(
                                    button("question-yes", theme.error)
                                        .on_click(cx.listener(|this, _, window, cx| this.answer(true, window, cx)))
                                        .child("Delete  Enter"),
                                ),
                        ),
                )
                .into_any_element(),
        )
    }
}

pub fn bind_keys(cx: &mut App) {
    let context = Some("Question");
    cx.bind_keys([
        KeyBinding::new("enter", QuestionYes, context),
        KeyBinding::new("escape", QuestionNo, context),
    ]);
}
