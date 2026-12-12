//! The settings, as a page in place of the tabs: a click on the gear at the foot of the sidebar
//! or Ctrl+, opens it, and Esc, the arrow back or a place in the sidebar leave it.

use std::{cell::RefCell, ffi::OsString, rc::Rc};

use gpui::{
    App, Bounds, Context, EventEmitter, FocusHandle, Focusable, KeyBinding, Pixels, ScrollHandle, SharedString, Window,
    actions, canvas, div, point, prelude::*, px,
};
use toca_core::{
    address, drives,
    drives::Unmounted,
    fmt,
    places::{self, Place, PlaceKind, Places},
    settings::Settings,
    sidebar::{self, List, Sidebar},
};

use crate::{icons, layout, prefs, theme::Theme};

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

/// What the sidebar can list, as the window has it, for the page to switch each on or off.
#[derive(Clone, Default)]
pub struct SidebarLists {
    pub places: Places,
    pub unmounted: Vec<Unmounted>,
}

/// What a row turns on or off.
#[derive(Clone)]
enum Row {
    Setting(fn(&mut Settings)),
    Unmounted,
    Place(PlaceKind),
    Hidden(List, OsString),
}

struct Line {
    row: Row,
    icon: Option<&'static str>,
    title: SharedString,
    about: SharedString,
    on: bool,
}

/// A heading, a line under it, and its cards of rows, each with a label of its own above it
/// when it needs one.
struct Group {
    title: &'static str,
    note: Option<&'static str>,
    cards: Vec<(Option<&'static str>, Vec<Line>)>,
}

pub struct SettingsPage {
    focus: FocusHandle,
    /// The row the keyboard is on, counted through every card.
    cursor: usize,
    scroll: ScrollHandle,
    lists: SidebarLists,
    /// Where each row was drawn, to scroll the one the keyboard moves to into view.
    rows: Rc<RefCell<Vec<Bounds<Pixels>>>>,
}

impl SettingsPage {
    pub fn new(lists: SidebarLists, cx: &mut Context<Self>) -> Self {
        Self { focus: cx.focus_handle(), cursor: 0, scroll: ScrollHandle::new(), lists, rows: Rc::default() }
    }

    /// The sidebar's lists changed: drives came or went, or a bookmark was added.
    pub fn show_lists(&mut self, lists: SidebarLists, cx: &mut Context<Self>) {
        self.lists = lists;
        cx.notify();
    }

    fn groups(&self, cx: &App) -> Vec<Group> {
        let settings = prefs::get(cx);
        let general = GENERAL
            .iter()
            .map(|switch| Line {
                row: Row::Setting(switch.flip),
                icon: None,
                title: switch.title.into(),
                about: switch.about.into(),
                on: (switch.on)(&settings),
            })
            .collect();
        let shown = &self.lists.places.sidebar;
        let places = layout::saved(cx)
            .places
            .order(&self.lists.places.folders)
            .into_iter()
            .map(|(place, on)| Line {
                row: Row::Place(place.kind),
                icon: Some(icons::place(place.kind)),
                about: homely(&place),
                title: place.label.into(),
                on,
            })
            .collect();
        let hideable = |list: List, place: &Place| Line {
            row: Row::Hidden(list, place.path.clone().into_os_string()),
            icon: Some(icons::place(place.kind)),
            title: place.label.clone().into(),
            about: homely(place),
            on: !shown.hides(list, place.path.as_os_str()),
        };
        let bookmarks = self.lists.places.bookmarks.iter().map(|place| hideable(List::Bookmarks, place)).collect();
        let drives = self.lists.places.drives.iter().map(|place| hideable(List::Drives, place)).collect();
        let not_mounted = self
            .lists
            .unmounted
            .iter()
            .map(|drive| Line {
                row: Row::Hidden(List::Drives, drive.key.clone()),
                icon: Some(icons::place(PlaceKind::Drive)),
                title: drive.label.clone().into(),
                about: format!("{} · {}", drives::describe_fs(&drive.fs_type), fmt::size(drive.size)).into(),
                on: !shown.hides(List::Drives, &drive.key),
            })
            .collect();
        let unmounted = vec![Line {
            row: Row::Unmounted,
            icon: None,
            title: "Show unmounted drives".into(),
            about: "List the drives that aren't mounted under Drives, dimmed: a click mounts one and opens it. \
                    Drives inside the computer may ask for your password first."
                .into(),
            on: shown.unmounted,
        }];
        let groups = [
            Group { title: "GENERAL", note: None, cards: vec![(None, general)] },
            Group {
                title: "PLACES",
                note: Some("The folders at the top of the sidebar."),
                cards: vec![(None, places)],
            },
            Group {
                title: "BOOKMARKS",
                note: Some("A bookmark hidden here stays in the bookmarks other programs list."),
                cards: vec![(None, bookmarks)],
            },
            Group {
                title: "DRIVES",
                note: Some("A drive hidden here still shows in the Computer view."),
                cards: vec![(None, unmounted), (None, drives), (Some("Not mounted"), not_mounted)],
            },
        ];
        groups
            .into_iter()
            .map(|group| Group {
                cards: group.cards.into_iter().filter(|(_, card)| !card.is_empty()).collect(),
                ..group
            })
            .filter(|group| !group.cards.is_empty())
            .collect()
    }

    fn lines(&self, cx: &App) -> Vec<Line> {
        self.groups(cx).into_iter().flat_map(|group| group.cards).flat_map(|(_, card)| card).collect()
    }

    fn flip(&mut self, ix: usize, cx: &mut Context<Self>) {
        let Some(line) = self.lines(cx).into_iter().nth(ix) else { return };
        self.cursor = ix;
        let changed = match line.row {
            Row::Setting(flip) => {
                prefs::change(cx, flip);
                Ok(())
            }
            Row::Place(kind) => {
                layout::change(cx, |saved| saved.places.toggle(kind));
                Ok(())
            }
            Row::Unmounted => sidebar::toggle_unmounted(),
            Row::Hidden(list, key) => sidebar::toggle(list, &key),
        };
        match changed {
            // The sidebar follows the file a moment later; the switch moves now.
            Ok(()) => self.lists.places.sidebar = Sidebar::load(),
            Err(error) => log::warn!("couldn't change the sidebar: {error}"),
        }
        cx.notify();
    }

    fn step(&mut self, by: isize, cx: &mut Context<Self>) {
        let last = self.lines(cx).len().saturating_sub(1);
        self.cursor = self.cursor.saturating_add_signed(by).min(last);
        self.reveal(self.cursor);
        cx.notify();
    }

    /// Scrolls just enough for the row at `ix` to be in view, as it was last drawn.
    fn reveal(&self, ix: usize) {
        let Some(row) = self.rows.borrow().get(ix).copied() else { return };
        let view = self.scroll.bounds();
        let margin = px(24.);
        let mut offset = self.scroll.offset();
        if row.top() - margin < view.top() {
            offset.y += view.top() - (row.top() - margin);
        } else if row.bottom() + margin > view.bottom() {
            offset.y -= row.bottom() + margin - view.bottom();
        }
        let lowest = -self.scroll.max_offset().y;
        self.scroll.set_offset(point(offset.x, offset.y.clamp(lowest, px(0.))));
    }
}

/// Where a place is, as a path under home reads.
fn homely(place: &Place) -> SharedString {
    address::homely(&place.path, &places::home()).into()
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
        let focused = self.focus.is_focused(window);
        let card_radius = theme.radius.max(px(4.));
        let inner = (card_radius - px(1.)).max(px(0.));
        let groups = self.groups(cx);
        let count = groups.iter().flat_map(|group| &group.cards).map(|(_, card)| card.len()).sum();
        self.rows.borrow_mut().resize(count, Bounds::default());
        let mut ix = 0;
        let mut row = |line: Line, first: bool, last: bool, cx: &mut Context<Self>| {
            let at = ix;
            ix += 1;
            let rows = self.rows.clone();
            div()
                .id(("setting", at))
                .relative()
                .px_4()
                .when(line.icon.is_some(), |row| row.py_2())
                .when(line.icon.is_none(), |row| row.py_3())
                .flex()
                .items_center()
                .gap_3()
                .cursor_pointer()
                .when(!first, |row| row.border_t_1().border_color(theme.border))
                // A row's color stops at the card's rounded corners: GPUI clips children to a
                // square, so the first and last rows round their own outer corners.
                .when(first, |row| row.rounded_t(inner))
                .when(last, |row| row.rounded_b(inner))
                .hover(|row| row.bg(theme.hover))
                .when(focused && at == self.cursor, |row| row.bg(theme.selection))
                .on_click(cx.listener(move |this, _, _, cx| this.flip(at, cx)))
                .child(canvas(move |bounds, _, _| rows.borrow_mut()[at] = bounds, |_, _, _, _| {}).absolute().inset_0())
                .children(line.icon.map(|glyph| {
                    div()
                        .w(px(18.))
                        .flex()
                        .flex_shrink_0()
                        .justify_center()
                        .text_color(theme.muted)
                        .child(icons::glyph(glyph, theme.text_size, &theme))
                }))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .mr_3()
                        .flex()
                        .flex_col()
                        .gap_0p5()
                        .child(div().truncate().child(line.title))
                        .child(div().text_size(px(12.)).text_color(theme.muted).child(line.about)),
                )
                .child(toggle(line.on, &theme))
        };
        let mut column = div().w_full().max_w(px(720.)).px_6().py_6().flex().flex_col().gap_8();
        for group in groups {
            // The heading and its note line up with the rows' text: their padding, past the
            // card's border.
            let mut section = div().flex().flex_col().gap_3().child(
                div()
                    .pl(px(17.))
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(theme.muted)
                            .font_weight(gpui::FontWeight::BOLD)
                            .child(group.title),
                    )
                    .children(group.note.map(|note| div().text_size(px(12.)).text_color(theme.muted).child(note))),
            );
            for (label, card) in group.cards {
                if let Some(label) = label {
                    section = section.child(div().pl(px(17.)).text_size(px(12.)).text_color(theme.muted).child(label));
                }
                let last = card.len() - 1;
                let rows: Vec<_> =
                    card.into_iter().enumerate().map(|(i, line)| row(line, i == 0, i == last, cx)).collect();
                section = section.child(
                    div()
                        .flex()
                        .flex_col()
                        .bg(theme.surface)
                        .border_1()
                        .border_color(theme.border)
                        .rounded(card_radius)
                        .children(rows),
                );
            }
            column = column.child(section);
        }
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
                div()
                    .id("settings-scroll")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .track_scroll(&self.scroll)
                    .child(div().w_full().flex().justify_center().child(column)),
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
