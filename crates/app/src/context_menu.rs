//! A right-click menu: a short list of commands at the pointer, for the mouse or the keys.

use gpui::{
    App, Context, EventEmitter, FocusHandle, Focusable, KeyBinding, SharedString, Window, actions, div, prelude::*, px,
};

use crate::{icons, theme::Theme};

actions!(context_menu, [MenuNext, MenuPrev, MenuConfirm, MenuCancel]);

pub enum MenuEvent {
    /// The entry at this index was picked.
    Confirm(usize),
    Dismiss,
}

pub enum MenuItem {
    /// `checked` is set for a choice: a mark shows the one in effect. One that isn't `enabled`
    /// shows faded and can't be picked, for a choice that doesn't apply now.
    Entry {
        label: SharedString,
        hint: Option<SharedString>,
        checked: Option<bool>,
        enabled: bool,
        /// What it stands for, as the sidebar draws it, before the label.
        icon: Option<&'static str>,
    },
    /// A title over the entries after it.
    Heading(SharedString),
    Separator,
}

impl MenuItem {
    fn pickable(&self) -> bool {
        matches!(self, MenuItem::Entry { enabled: true, .. })
    }
}

pub struct ContextMenu {
    focus: FocusHandle,
    items: Vec<MenuItem>,
    selected: Option<usize>,
}

impl EventEmitter<MenuEvent> for ContextMenu {}

impl Focusable for ContextMenu {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl ContextMenu {
    pub fn new(items: Vec<MenuItem>, cx: &mut Context<Self>) -> Self {
        Self { focus: cx.focus_handle(), items, selected: None }
    }

    /// Moves the highlight to the next entry in `direction`, past separators, wrapping around.
    fn step(&mut self, direction: isize, cx: &mut Context<Self>) {
        let entries: Vec<usize> = (0..self.items.len()).filter(|&i| self.items[i].pickable()).collect();
        if entries.is_empty() {
            return;
        }
        let at = self.selected.and_then(|s| entries.iter().position(|&e| e == s));
        let next = match (at, direction > 0) {
            (None, true) => 0,
            (None, false) => entries.len() - 1,
            (Some(at), true) => (at + 1) % entries.len(),
            (Some(at), false) => (at + entries.len() - 1) % entries.len(),
        };
        self.selected = Some(entries[next]);
        cx.notify();
    }
}

impl Render for ContextMenu {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.global::<Theme>().clone();
        // Choices line their labels up after the column where the mark goes.
        let any_checks = self.items.iter().any(|item| matches!(item, MenuItem::Entry { checked: Some(_), .. }));
        // Icons line up in a column of their own, kept between separators only where an entry
        // has one: a group of plain entries doesn't make room for icons it hasn't got.
        let mut with_icons = vec![false; self.items.len()];
        let mut start = 0;
        for end in
            (0..=self.items.len()).filter(|&i| i == self.items.len() || matches!(self.items[i], MenuItem::Separator))
        {
            let any = self.items[start..end].iter().any(|item| matches!(item, MenuItem::Entry { icon: Some(_), .. }));
            with_icons[start..end].fill(any);
            start = end + 1;
        }
        let front =
            |ix: usize, checked: Option<bool>, icon: Option<&'static str>, label: &SharedString, mark: gpui::Hsla| {
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .when(any_checks, |row| {
                        row.child(div().w(px(12.)).flex_shrink_0().text_color(mark).child(if checked == Some(true) {
                            icons::CHECK
                        } else {
                            ""
                        }))
                    })
                    .when(with_icons[ix], |row| {
                        row.child(
                            div()
                                .w(px(16.))
                                .flex_shrink_0()
                                .flex()
                                .justify_center()
                                .text_color(theme.muted)
                                .children(icon.map(|icon| icons::glyph(icon, theme.text_size, &theme))),
                        )
                    })
                    .child(label.clone())
            };
        let rows = self.items.iter().enumerate().map(|(ix, item)| match item {
            MenuItem::Separator => div().my_1().h(px(1.)).bg(theme.border).into_any_element(),
            MenuItem::Heading(label) => div()
                .h(px(24.))
                .mx_1()
                .px_2()
                .flex()
                .items_end()
                .pb_0p5()
                .text_size(px(11.))
                .text_color(theme.muted)
                .child(label.clone())
                .into_any_element(),
            MenuItem::Entry { label, hint, checked, enabled: false, icon } => div()
                .h(px(28.))
                .mx_1()
                .px_2()
                .gap_6()
                .flex()
                .items_center()
                .justify_between()
                .text_color(theme.muted.opacity(0.6))
                .child(front(ix, *checked, *icon, label, theme.muted.opacity(0.6)))
                .children(hint.clone().map(|hint| div().text_size(px(11.)).child(hint)))
                .into_any_element(),
            MenuItem::Entry { label, hint, checked, enabled: true, icon } => {
                let selected = self.selected == Some(ix);
                div()
                    .id(ix)
                    .h(px(28.))
                    .mx_1()
                    .px_2()
                    .gap_6()
                    .flex()
                    .items_center()
                    .justify_between()
                    .rounded(theme.small_radius())
                    .cursor_pointer()
                    .when(selected, |row| row.bg(theme.selection))
                    .on_mouse_move(cx.listener(move |this, _, _, cx| {
                        if this.selected != Some(ix) {
                            this.selected = Some(ix);
                            cx.notify();
                        }
                    }))
                    .on_click(cx.listener(move |_, _, _, cx| cx.emit(MenuEvent::Confirm(ix))))
                    .child(front(ix, *checked, *icon, label, theme.accent))
                    .children(hint.clone().map(|hint| div().text_size(px(11.)).text_color(theme.muted).child(hint)))
                    .into_any_element()
            }
        });
        div()
            // Overlay: the list's and the window's own keys stay quiet while a menu is open.
            .key_context("ContextMenu Overlay")
            .track_focus(&self.focus)
            .on_action(cx.listener(|this, _: &MenuNext, _, cx| this.step(1, cx)))
            .on_action(cx.listener(|this, _: &MenuPrev, _, cx| this.step(-1, cx)))
            .on_action(cx.listener(|this, _: &MenuConfirm, _, cx| {
                if let Some(ix) = this.selected {
                    cx.emit(MenuEvent::Confirm(ix));
                }
            }))
            .on_action(cx.listener(|_, _: &MenuCancel, _, cx| cx.emit(MenuEvent::Dismiss)))
            .on_mouse_down_out(cx.listener(|_, _, _, cx| cx.emit(MenuEvent::Dismiss)))
            // Clicks on the menu stay on it, rather than also reaching the row underneath.
            .occlude()
            .min_w(px(230.))
            .py_1()
            .flex()
            .flex_col()
            .bg(theme.surface)
            .text_color(theme.fg)
            .text_size(theme.text_size)
            .font_family(theme.font.clone())
            .border_1()
            .border_color(theme.border)
            .rounded(theme.radius.max(px(4.)))
            .shadow_lg()
            .children(rows)
    }
}

pub fn bind_keys(cx: &mut App) {
    let context = Some("ContextMenu");
    cx.bind_keys([
        KeyBinding::new("down", MenuNext, context),
        KeyBinding::new("up", MenuPrev, context),
        KeyBinding::new("enter", MenuConfirm, context),
        KeyBinding::new("escape", MenuCancel, context),
    ]);
}
