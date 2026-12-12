//! Every shortcut on one sheet, on `?` or F1, as Omarchy's apps do.

use gpui::{App, Context, EventEmitter, FocusHandle, Focusable, KeyBinding, Window, actions, div, prelude::*, px};

use crate::theme::Theme;

actions!(shortcuts, [CloseShortcuts]);

pub struct Dismissed;

const GROUPS: &[(&str, &[(&str, &str)])] = &[
    (
        "Moving around",
        &[
            ("Enter", "Open"),
            ("Ctrl+Enter", "Open in a new tab"),
            ("Backspace  Alt+Up", "Go up a folder"),
            ("Alt+Left  Alt+Right", "Back and forward"),
            ("Alt+Home", "Home folder"),
            ("Letters", "Jump to a name"),
            ("Ctrl+L", "Type or copy the path"),
            ("/  Ctrl+F", "Find files below this folder"),
            ("Alt+Enter", "Show a result in its folder"),
        ],
    ),
    (
        "Files",
        &[
            ("Ctrl+Click  Shift+Click", "Select several"),
            ("Drag over the list", "Select with a box; Ctrl adds"),
            ("Shift+Arrows  Ctrl+A", "Select several, or all"),
            ("Ctrl+Arrows  Ctrl+Space", "Pick rows apart from each other"),
            ("Ctrl+Shift+I", "Invert the selection"),
            ("F2  Ctrl+R", "Rename"),
            ("Delete", "Move to the trash; in it, delete for good"),
            ("Shift+Delete", "Delete for good"),
            ("Ctrl+X  Ctrl+C  Ctrl+V", "Cut, copy, paste"),
            ("Ctrl+Z", "Undo"),
            ("Ctrl+Shift+N", "New folder"),
            ("Ctrl+D", "Bookmark the folder"),
            ("Ctrl+I", "Properties"),
            ("Esc", "Let go of the selection, or stop a copy"),
        ],
    ),
    (
        "View",
        &[
            ("Ctrl+1  Ctrl+2  Ctrl+3", "List, details, grid"),
            ("Ctrl+=  Ctrl+-  Ctrl+0", "Icon size"),
            ("Space  F3", "Show or hide the preview"),
            ("Ctrl+H", "Hidden and git-ignored files"),
            ("F5", "Reload"),
            ("Ctrl+Shift+F  S  O", "Filter, sort and view menus"),
            ("Ctrl+M  Shift+F10", "The right-click menu"),
        ],
    ),
    (
        "Tabs",
        &[("Ctrl+T", "New tab"), ("Ctrl+W", "Close tab"), ("Ctrl+Tab", "Next tab"), ("Ctrl+Shift+Tab", "Previous tab")],
    ),
    (
        "Developer",
        &[
            ("Ctrl+Alt+T", "Terminal here"),
            ("Ctrl+Alt+E", "Open the folder in an editor"),
            ("Ctrl+Shift+C", "Copy the paths"),
        ],
    ),
    ("toca", &[("Ctrl+,", "Settings"), ("?  F1", "This sheet"), ("Ctrl+Q", "Quit")]),
];

pub struct Shortcuts {
    focus: FocusHandle,
}

impl Shortcuts {
    pub fn new(cx: &mut Context<Self>) -> Self {
        Self { focus: cx.focus_handle() }
    }
}

impl EventEmitter<Dismissed> for Shortcuts {}

impl Focusable for Shortcuts {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for Shortcuts {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.global::<Theme>().clone();
        let group = |title: &str, rows: &[(&str, &str)]| {
            div()
                .flex()
                .flex_col()
                .gap_1()
                .child(div().mb_1().text_size(px(11.)).text_color(theme.muted).child(title.to_string()))
                .children(rows.iter().map(|(keys, what)| {
                    div()
                        .flex()
                        .gap_4()
                        .child(div().w(px(190.)).flex_shrink_0().text_color(theme.accent).child(keys.to_string()))
                        .child(div().child(what.to_string()))
                }))
        };
        let (left, right) = GROUPS.split_at(3);
        let column = |groups: &[(&str, &[(&str, &str)])]| {
            div().flex().flex_col().gap_5().children(groups.iter().map(|(title, rows)| group(title, rows)))
        };
        // The backdrop covers the window: a click on it, Esc, or `?` again closes the sheet.
        div()
            .key_context("Shortcuts Overlay")
            .track_focus(&self.focus)
            .on_action(cx.listener(|_, _: &CloseShortcuts, _, cx| cx.emit(Dismissed)))
            .id("shortcuts")
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .bg(theme.bg.opacity(0.75))
            .on_click(cx.listener(|_, _, _, cx| cx.emit(Dismissed)))
            .child(
                div()
                    .id("sheet")
                    .on_click(|_, _, cx| cx.stop_propagation())
                    .p_6()
                    .flex()
                    .gap_10()
                    .bg(theme.surface)
                    .text_color(theme.fg)
                    .text_size(px(13.))
                    .font_family(theme.font.clone())
                    .border_1()
                    .border_color(theme.border)
                    .rounded(theme.radius.max(px(4.)))
                    .shadow_lg()
                    .child(column(left))
                    .child(column(right)),
            )
    }
}

pub fn bind_keys(cx: &mut App) {
    let context = Some("Shortcuts");
    cx.bind_keys([
        KeyBinding::new("escape", CloseShortcuts, context),
        KeyBinding::new("?", CloseShortcuts, context),
        KeyBinding::new("shift-/", CloseShortcuts, context),
        KeyBinding::new("f1", CloseShortcuts, context),
        KeyBinding::new("enter", CloseShortcuts, context),
    ]);
}
