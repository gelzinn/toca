//! The Computer view: every drive, with how full it is, as tiles, a list or a table.

use toca_core::sidebar::{List, Sidebar};

use super::{menus::MenuBuilder, *};

/// A tile's width in the Grid view, the gap between tiles, and the space around them.
const TILE: f32 = 320.;
const TILE_GAP: f32 = 12.;
const PAD: f32 = 16.;

/// How many tiles a row of the Grid view holds in a list `width` wide, for the arrows to move
/// between rows.
pub(super) fn tiles_per_row(width: f32) -> usize {
    ((width - 2. * PAD + TILE_GAP) / (TILE + TILE_GAP)).floor().max(1.) as usize
}

/// What's said about a drive, worked out once for whichever view shows it.
struct About {
    fraction: f32,
    /// Its bar's color: nearly full is worth noticing from across the room, as on Windows.
    bar: Hsla,
    /// How full it is, or what's wrong with it, in red, when something is.
    usage: String,
    usage_color: Hsla,
    trouble: bool,
    /// Its label, when the name isn't it already, and its filesystem.
    details: String,
}

impl About {
    fn of(drive: &Drive, computer: &Computer, theme: &Theme, cx: &App) -> Self {
        let fraction = drive.space.map_or(0., |s| s.fraction());
        let mut details = vec![drives::describe_fs(&drive.fs_type)];
        if let Some(label) = drive.label.as_ref().filter(|l| **l != drive.name) {
            details.insert(0, label.clone());
        }
        let trouble = drive
            .is_cloud()
            .then(|| cloud_mounts::trouble(&drive.mount, cx))
            .flatten()
            .or_else(|| computer.silent.contains(&drive.mount).then_some("it isn't answering"));
        let usage = match (trouble, drive.space) {
            (Some(trouble), _) => sentence(trouble),
            (None, Some(space)) => format!("{} free of {}", fmt::size(space.free), fmt::size(space.total)),
            (None, None) if computer.asking.contains(&drive.mount) => String::new(),
            (None, None) => "Size unknown".to_string(),
        };
        Self {
            fraction,
            bar: if fraction >= 0.9 { theme.error } else { theme.accent },
            usage,
            usage_color: if trouble.is_some() { theme.error } else { theme.muted },
            trouble: trouble.is_some(),
            details: details.join(" · "),
        }
    }

    fn meter(&self, theme: &Theme) -> Div {
        div()
            .h(px(6.))
            .w_full()
            .rounded_full()
            .bg(theme.border)
            .child(div().h_full().w(relative(self.fraction)).rounded_full().bg(self.bar))
    }
}

impl Browser {
    pub(super) fn render_computer(&self, computer: &Computer, cx: &mut Context<Self>) -> gpui::AnyElement {
        let theme = cx.global::<Theme>().clone();
        if computer.drives.is_empty() {
            let text = if computer.loading { "" } else { "No drives are mounted" };
            return div()
                .flex_1()
                .flex()
                .items_center()
                .justify_center()
                .text_color(theme.muted)
                .child(text)
                .into_any_element();
        }
        let view = self.view(cx);
        let drives = computer.drives.iter().enumerate().map(|(ix, drive)| {
            let selected = computer.selected == Some(ix);
            let about = About::of(drive, computer, &theme, cx);
            let item = div()
                .id(("drive", ix))
                .relative()
                .cursor_pointer()
                .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                    cx.stop_propagation();
                    this.focus.focus(window, cx);
                    this.select(ix, cx);
                    if event.modifiers().control {
                        this.open_selected_in_new_tab(cx);
                    } else if event.click_count() >= 2 {
                        this.open_selected(cx);
                    }
                }))
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                        cx.stop_propagation();
                        this.focus.focus(window, cx);
                        this.select(ix, cx);
                        this.open_drive_menu(ix, event.position, window, cx);
                    }),
                )
                // Where the keyboard opens the drive's menu.
                .when(selected, |item| item.child(self.anchors.mark("drive")));
            let glyph = |side: f32| {
                let service = (drive.fs_type == "fuse.rclone").then(|| icons::kind_named(&drive.name)).flatten();
                let glyph = match service {
                    Some(kind) => icons::service_mark(kind, px(side), &theme),
                    None => icons::glyph(icons::drive(drive), px(side), &theme),
                };
                div()
                    .flex_shrink_0()
                    .flex()
                    .justify_center()
                    .text_color(if selected { theme.accent } else { theme.muted })
                    .child(if about.trouble { icons::flagged(glyph, px(side), &theme) } else { glyph })
            };
            match view {
                View::Grid => drive_tile(item, drive, &about, selected, glyph(30.).w(px(36.)), &theme),
                View::List => drive_line(item, drive, &about, selected, glyph(24.).w(px(32.)), &theme),
                View::Details => drive_row(item, drive, &about, selected, glyph(16.).w(px(20.)), &theme),
            }
        });
        let drives: Vec<_> = drives.collect();
        let space = div()
            .id("drives")
            .relative()
            .flex_1()
            .overflow_y_scroll()
            .child(self.anchors.mark("drives"))
            .flex()
            .flex_col()
            .on_click(cx.listener(|this, _, _, cx| this.deselect(cx)));
        match view {
            View::Grid => space
                .p(px(PAD))
                .gap_2()
                .child(div().text_size(px(12.)).text_color(theme.muted).child("Drives"))
                .child(div().flex().flex_wrap().gap(px(TILE_GAP)).children(drives)),
            View::List => space.p_1().children(drives),
            View::Details => space.child(drive_headings(&theme)).child(div().px_1().children(drives)),
        }
        .into_any_element()
    }
}

impl Browser {
    /// The menu for the drive at `ix`: opening it, its path, whether the sidebar lists it, and
    /// unmounting it, all but the drive the system runs from.
    pub(super) fn open_drive_menu(
        &mut self,
        ix: usize,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(drive) = self.computer.as_ref().and_then(|computer| computer.drives.get(ix)).cloned() else {
            return;
        };
        let mut menu = MenuBuilder::default();
        menu.entry("Open", Some("Enter"), |this, _, cx| this.open_selected(cx));
        menu.entry("Open in New Tab", Some("Ctrl+Enter"), |this, _, cx| this.open_selected_in_new_tab(cx));
        menu.separator();
        let dir = drive.mount.clone();
        menu.entry("Open Terminal Here", None, move |this, _, cx| this.open_terminal(dir.clone(), cx));
        let path = drive.mount.display().to_string();
        menu.entry("Copy Path", None, move |this, _, cx| this.copy_text(path.clone(), "Copied the path", cx));
        menu.separator();
        let key = drive.mount.clone().into_os_string();
        let shown = !Sidebar::load().hides(List::Drives, &key);
        menu.check("Show in Sidebar", shown, None, move |this, _, cx| this.hide_in_sidebar(List::Drives, &key, cx));
        if drive.is_cloud() {
            Self::cloud_trash_entries(&mut menu, &drive.mount, cx);
        }
        if !drive.system {
            menu.separator();
            let (point, name) = (drive.mount, drive.name);
            menu.entry("Unmount", None, move |_, _, cx| cx.emit(BrowserEvent::Unmount(point.clone(), name.clone())));
        }
        self.show_menu(menu, position, Anchor::TopLeft, window, cx);
    }

    /// The menu on the Computer view's empty space: how it shows the drives.
    pub(super) fn open_drives_view_menu(
        &mut self,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut menu = MenuBuilder::default();
        let current = self.chosen_view(cx);
        menu.heading("View");
        for (view, label, keys) in
            [(View::List, "List", "Ctrl+1"), (View::Details, "Details", "Ctrl+2"), (View::Grid, "Tiles", "Ctrl+3")]
        {
            menu.check(label, current == view, Some(keys), move |this, _, cx| this.set_view(view, cx));
        }
        self.show_menu(menu, position, Anchor::TopLeft, window, cx);
    }

    /// The menu from the keyboard in the Computer view: under the selected drive, or at the top
    /// of the view when none is.
    pub(super) fn open_computer_menu_from_keys(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let selected = self.computer.as_ref().and_then(|computer| computer.selected);
        let under = |bounds: gpui::Bounds<Pixels>| gpui::point(bounds.left() + px(48.), bounds.bottom());
        match (selected, self.anchors.get("drive")) {
            (Some(ix), Some(bounds)) => self.open_drive_menu(ix, under(bounds), window, cx),
            _ => {
                let Some(space) = self.anchors.get("drives") else { return };
                self.open_drives_view_menu(gpui::point(space.left() + px(48.), space.top() + px(8.)), window, cx);
            }
        }
    }
}

/// `words` as a sentence on its own: with a capital.
fn sentence(words: &str) -> String {
    let mut chars = words.chars();
    chars.next().map(|first| first.to_uppercase().chain(chars).collect()).unwrap_or_default()
}

/// A tile of the Grid view: the icon, then the name over the bar and the space left.
fn drive_tile(
    item: Stateful<Div>,
    drive: &Drive,
    about: &About,
    selected: bool,
    icon: Div,
    theme: &Theme,
) -> Stateful<Div> {
    item.w(px(TILE))
        .p_3()
        .gap_3()
        .flex()
        .items_center()
        .rounded(theme.radius.max(px(4.)))
        .border_1()
        .when(selected, |tile| tile.bg(theme.selection).border_color(theme.selection))
        .when(!selected, |tile| tile.bg(theme.surface).border_color(theme.border).hover(|tile| tile.bg(theme.hover)))
        .child(icon)
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap_1p5()
                .child(
                    div()
                        .flex()
                        .items_baseline()
                        .justify_between()
                        .gap_2()
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .child(drive.name.clone()),
                        )
                        .child(
                            div()
                                .flex_shrink_0()
                                .text_size(px(11.))
                                .text_color(theme.muted)
                                .child(about.details.clone()),
                        ),
                )
                .child(about.meter(theme))
                .child(div().truncate().text_size(px(12.)).text_color(about.usage_color).child(about.usage.clone())),
        )
}

/// A line of the List view: the icon, the name with its label and filesystem under it, and on
/// the right the bar with the space left.
fn drive_line(
    item: Stateful<Div>,
    drive: &Drive,
    about: &About,
    selected: bool,
    icon: Div,
    theme: &Theme,
) -> Stateful<Div> {
    item.w_full()
        .h(px(LIST_HEIGHT[1]))
        .px_2()
        .gap_3()
        .flex()
        .items_center()
        .rounded(theme.small_radius())
        .when(selected, |line| line.bg(theme.selection))
        .when(!selected, |line| line.hover(|line| line.bg(theme.hover)))
        .child(icon)
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .child(div().truncate().child(drive.name.clone()))
                .child(div().truncate().text_size(px(12.)).text_color(theme.muted).child(about.details.clone())),
        )
        .child(
            div()
                .w(px(220.))
                .flex_shrink_0()
                .flex()
                .flex_col()
                .gap_1()
                .child(about.meter(theme))
                .child(div().truncate().text_size(px(12.)).text_color(about.usage_color).child(about.usage.clone())),
        )
}

/// The Details view's columns beside the name, with their widths; the place it's mounted takes
/// what's left after the name.
const DETAILS: [(&str, f32); 6] =
    [("Label", 130.), ("Format", 70.), ("Usage", 150.), ("Used", 84.), ("Free", 84.), ("Size", 84.)];

/// A column's cell: the sizes line up on the right.
fn detail_cell(ix: usize) -> Div {
    let (_, width) = DETAILS[ix];
    let cell = div().w(px(width)).flex_shrink_0().pl_4();
    if ix >= 3 { cell.flex().justify_end() } else { cell }
}

fn drive_headings(theme: &Theme) -> Div {
    div()
        .h(px(26.))
        .mx_1()
        .px_2()
        .flex_shrink_0()
        .gap_2()
        .flex()
        .items_center()
        .text_color(theme.muted)
        .text_size(px(12.))
        .child(div().w(px(20.)).flex_shrink_0())
        .child(div().flex_1().min_w(px(table::NAME_MIN)).child("Name"))
        .children((0..DETAILS.len()).map(|ix| detail_cell(ix).child(DETAILS[ix].0)))
        .child(div().flex_1().min_w_0().pl_4().child("Mounted At"))
}

/// A row of the Details view: a column for each thing known about the drive.
fn drive_row(
    item: Stateful<Div>,
    drive: &Drive,
    about: &About,
    selected: bool,
    icon: Div,
    theme: &Theme,
) -> Stateful<Div> {
    let size = |bytes: Option<u64>| bytes.map(fmt::size).unwrap_or_default();
    let used = div().flex().items_center().gap_2().w_full().child(div().flex_1().child(about.meter(theme))).when_some(
        drive.space,
        |used, _| {
            used.child(
                div()
                    .w(px(34.))
                    .flex()
                    .justify_end()
                    .text_color(theme.muted)
                    .child(format!("{:.0}%", about.fraction * 100.)),
            )
        },
    );
    let label = drive.label.clone().filter(|label| *label != drive.name).unwrap_or_default();
    item.w_full()
        .h(px(ROW_HEIGHT))
        .px_2()
        .gap_2()
        .flex()
        .items_center()
        .rounded(theme.small_radius())
        .when(selected, |row| row.bg(theme.selection))
        .when(!selected, |row| row.hover(|row| row.bg(theme.hover)))
        .child(icon)
        .child(div().flex_1().min_w(px(table::NAME_MIN)).truncate().child(drive.name.clone()))
        .child(detail_cell(0).text_color(theme.muted).child(div().truncate().child(label)))
        .child(detail_cell(1).text_color(theme.muted).child(drives::describe_fs(&drive.fs_type)))
        .map(|row| match about.trouble {
            // What's wrong takes the space columns: it says more than they would.
            true => {
                // The columns it takes, and the gaps between them.
                let columns = &DETAILS[2..];
                let width: f32 = columns.iter().map(|(_, width)| width).sum::<f32>() + 8. * (columns.len() - 1) as f32;
                row.child(
                    div()
                        .w(px(width))
                        .flex_shrink_0()
                        .pl_4()
                        .truncate()
                        .text_color(about.usage_color)
                        .child(about.usage.clone()),
                )
            }
            false => row
                .child(detail_cell(2).child(used))
                .child(detail_cell(3).text_color(theme.muted).child(size(drive.space.map(|s| s.used))))
                .child(detail_cell(4).text_color(theme.muted).child(size(drive.space.map(|s| s.free))))
                .child(detail_cell(5).text_color(theme.muted).child(size(drive.space.map(|s| s.total)))),
        })
        .child(
            div().flex_1().min_w_0().pl_4().truncate().text_color(theme.muted).child(drive.mount.display().to_string()),
        )
}
