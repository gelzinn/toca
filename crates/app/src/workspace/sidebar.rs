//! The sidebar: the user's places, bookmarks and drives, and the preferences at its foot.

use std::path::Path;

use gpui::{
    AnyElement, Context, Div, DragMoveEvent, ExternalDragPayload, FileDragPaths, Focusable, MouseButton,
    MouseDownEvent, Pixels, div, prelude::*, px,
};
use toca_core::{
    cloud,
    drives::Unmounted,
    places::{self, Place, PlaceKind},
    sidebar::List,
};

use super::Workspace;
use crate::{
    browser::{DragChip, FileDrag},
    cloud_mounts, drag_icon, icons, layout,
    theme::Theme,
};

/// A place dragged to another spot in its section, with the icon its chip shows.
struct PlaceDrag {
    section: Section,
    place: Place,
    index: usize,
    glyph: &'static str,
}

impl PlaceDrag {
    /// What the place dragged out of the window offers the app it's let go over: its folder,
    /// as a folder's row in the list does. Not the trash, whose folder holds what was thrown
    /// away under other names, nor the whole file system, nor an account that isn't mounted,
    /// whose folder is empty.
    fn handed_out(&self) -> Option<ExternalDragPayload> {
        let place = &self.place;
        let offered = match place.kind {
            PlaceKind::Trash | PlaceKind::Root => false,
            PlaceKind::Cloud => cloud::mounted_at(&place.path).is_some(),
            _ => place.path.is_dir(),
        };
        offered.then(|| ExternalDragPayload::Files(FileDragPaths::new([(place.path.clone(), true)])))
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Section {
    Places,
    Bookmarks,
    Drives,
}

impl Section {
    fn title(self) -> &'static str {
        match self {
            Section::Places => "Places",
            Section::Bookmarks => "Bookmarks",
            Section::Drives => "Drives",
        }
    }
}

impl Workspace {
    /// Puts the place dragged where `target` is, which moves over to make room: the order of
    /// Places is the window's, that of Bookmarks GTK's, and that of the drives kept apart.
    fn move_place(&mut self, drag: &PlaceDrag, target: &Place, cx: &mut Context<Self>) {
        let (dragged, target_path) = (&drag.place.path, &target.path);
        let moved = match drag.section {
            Section::Places => {
                layout::change(cx, |saved| saved.places.move_to(drag.place.kind, target.kind));
                Ok(())
            }
            Section::Bookmarks => places::move_bookmark(dragged, target_path).map(drop),
            Section::Drives => places::move_drive(&self.places.drives, dragged, target_path),
        };
        if let Err(error) = moved {
            let message = format!("Couldn't move {}: {error}", drag.place.label);
            self.active_browser().update(cx, |browser, cx| browser.flash(message, cx));
        }
        self.reload_places(cx);
    }

    /// The sidebar's icons share a column as wide as the widest of them, so each is centred in
    /// the same place.
    fn icon_column(&self, theme: &Theme) -> Pixels {
        let places = self.places.folders.iter().chain(&self.places.bookmarks).chain(&self.places.drives);
        let widest = theme.ink.widest(places.map(icons::place_of).chain([icons::COMPUTER]));
        px(16.).max(theme.text_size * widest)
    }

    /// Above the drives, the way into the Computer view, which lists them with how full each
    /// one is.
    fn render_computer_row(&self, active: bool, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.global::<Theme>().clone();
        let icon_column = self.icon_column(&theme);
        div()
            .id("computer")
            .h(px(28.))
            .mx_1p5()
            .px_2()
            .gap_2()
            .flex()
            .items_center()
            .rounded(theme.small_radius())
            .cursor_pointer()
            .when(active, |row| row.bg(theme.selection))
            .when(!active, |row| row.hover(|row| row.bg(theme.hover)))
            .on_click(cx.listener(|this, _, window, cx| {
                this.close_settings(cx);
                let browser = this.active_browser().clone();
                browser.update(cx, |browser, cx| browser.show_computer(cx));
                browser.read(cx).focus_handle(cx).focus(window, cx);
            }))
            .child(
                div()
                    .w(icon_column)
                    .flex()
                    .flex_shrink_0()
                    .justify_center()
                    .text_color(if active { theme.accent } else { theme.muted })
                    .child(icons::glyph(icons::COMPUTER, theme.text_size, &theme)),
            )
            .child("Computer")
    }

    fn render_section(
        &self,
        section: Section,
        items: &[Place],
        current: Option<&Path>,
        first: Option<AnyElement>,
        cx: &mut Context<Self>,
    ) -> Div {
        let theme = cx.global::<Theme>().clone();
        let icon_column = self.icon_column(&theme);
        let title = section.title();
        // Folders dragged from the list go in Bookmarks, which shows even with none to take
        // them. A section whose every place is switched off isn't put in the sidebar at all.
        let takes_drops = section == Section::Bookmarks;
        // A right click on a heading lists what its section can show, to hide or bring back.
        let heading =
            div().id(title).px_3().pt_3().pb_1().text_size(px(11.)).text_color(theme.muted).child(title).on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                    let at = event.position;
                    cx.stop_propagation();
                    match section {
                        Section::Places => {
                            let folders = layout::saved(cx).places.order(&this.places.folders);
                            this.active_browser()
                                .update(cx, |browser, cx| browser.open_places_menu(folders, at, window, cx));
                        }
                        Section::Bookmarks => {
                            let bookmarks = this.with_shown(List::Bookmarks, &this.places.bookmarks);
                            this.active_browser()
                                .update(cx, |browser, cx| browser.open_bookmarks_menu(bookmarks, at, window, cx));
                        }
                        Section::Drives => {
                            let drives = this.with_shown(List::Drives, &this.places.drives);
                            let unmounted = this
                                .drives
                                .unmounted
                                .iter()
                                .map(|drive| (drive.clone(), !this.places.sidebar.hides(List::Drives, &drive.key)))
                                .collect();
                            let listing = this.places.sidebar.unmounted;
                            this.active_browser().update(cx, |browser, cx| {
                                browser.open_drives_menu(drives, unmounted, listing, at, window, cx)
                            });
                        }
                    }
                }),
            );
        div()
            .flex()
            .flex_col()
            .gap_0p5()
            .when(!items.is_empty() || first.is_some() || takes_drops, |column| column.child(heading))
            .when(takes_drops, |section| {
                section
                    .drag_over::<FileDrag>(|style, _, _, cx| style.bg(cx.global::<Theme>().hover))
                    .on_drop(cx.listener(|this, drag: &FileDrag, _, cx| {
                        this.bookmark_spot = None;
                        this.active_browser().update(cx, |browser, cx| {
                            let paths = browser.dragged(drag);
                            browser.bookmark(paths, cx)
                        });
                    }))
                    .when(items.is_empty(), |section| {
                        section.child(
                            div().px_3().pb_1().text_size(px(12.)).text_color(theme.muted).child("Drag folders here"),
                        )
                    })
            })
            .children(first)
            .children(items.iter().enumerate().map(|(i, place)| {
                let active = current == Some(place.path.as_path());
                let path = place.path.clone();
                let middle_path = place.path.clone();
                let menu_place = place.clone();
                let target = place.clone();
                let glyph = icons::place_of(place);
                let service = (place.kind == PlaceKind::Cloud).then(|| icons::kind_named(&place.label)).flatten();
                let icon = match service {
                    Some(kind) => icons::service_mark(kind, theme.text_size, &theme),
                    None => icons::glyph(glyph, theme.text_size, &theme),
                };
                // A cloud account in trouble, as one the service is holding back, is marked.
                let troubled = place.kind == PlaceKind::Cloud && cloud_mounts::trouble(&place.path, cx).is_some();
                let drag = PlaceDrag { section, place: place.clone(), index: i, glyph };
                let accent = theme.accent;
                let spot = self.bookmark_spot.filter(|(at, _)| *at == i).map(|(_, after)| after);
                let beside = place.path.clone();
                div()
                    .id((title, i))
                    .relative()
                    .h(px(28.))
                    .mx_1p5()
                    .px_2()
                    .gap_2()
                    .flex()
                    .items_center()
                    .rounded(theme.small_radius())
                    .cursor_pointer()
                    .when(active, |row| row.bg(theme.selection))
                    .when(!active, |row| row.hover(|row| row.bg(theme.hover)))
                    .on_click(cx.listener(move |this, event: &gpui::ClickEvent, window, cx| {
                        if event.modifiers().control {
                            this.open_tab(path.clone(), false, cx);
                        } else {
                            this.navigate_active(path.clone(), window, cx);
                        }
                    }))
                    .on_mouse_down(
                        MouseButton::Middle,
                        cx.listener(move |this, _, _, cx| this.open_tab(middle_path.clone(), false, cx)),
                    )
                    .on_drag(drag, |drag, pointer, _, cx| {
                        cx.new(|_| DragChip::new(drag.glyph, drag.place.label.clone(), pointer))
                    })
                    .external_drag_payload(|drag: &PlaceDrag, window, cx| {
                        let offered = drag.handed_out()?;
                        drag_icon::hand_over(drag.glyph, &drag.place.label, window, cx);
                        Some(offered)
                    })
                    // A line where the place dragged goes: above this one when it comes from
                    // below, under it when from above.
                    .drag_over::<PlaceDrag>(move |style, drag, _, _| match drag.section == section {
                        true if drag.index > i => style.border_t_2().border_color(accent),
                        true if drag.index < i => style.border_b_2().border_color(accent),
                        _ => style,
                    })
                    .on_drop(cx.listener(move |this, drag: &PlaceDrag, window, cx| {
                        if drag.section != section {
                            return;
                        }
                        // A press that moved a little started a drag, which takes the click
                        // it was: let go on the place it started from, it's that click.
                        if drag.index != i {
                            this.move_place(drag, &target, cx);
                        } else if window.modifiers().control {
                            this.open_tab(drag.place.path.clone(), false, cx);
                        } else {
                            this.navigate_active(drag.place.path.clone(), window, cx);
                        }
                    }))
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                            let (place, at) = (menu_place.clone(), event.position);
                            cx.stop_propagation();
                            this.active_browser()
                                .update(cx, |browser, cx| browser.open_place_menu(place, at, window, cx));
                        }),
                    )
                    // Folders dragged from the list go in Bookmarks where they're let go: above
                    // this bookmark over its upper half, under it over the lower one.
                    .when(section == Section::Bookmarks, |row| {
                        row.on_drag_move::<FileDrag>(cx.listener(
                            move |this, event: &DragMoveEvent<FileDrag>, _, cx| {
                                let pointer = event.event.position;
                                let spot = if event.bounds.contains(&pointer) {
                                    Some((i, pointer.y > event.bounds.center().y))
                                } else if this.bookmark_spot.is_some_and(|(at, _)| at == i) {
                                    None
                                } else {
                                    return;
                                };
                                if this.bookmark_spot != spot {
                                    this.bookmark_spot = spot;
                                    cx.notify();
                                }
                            },
                        ))
                        .on_drop(cx.listener(move |this, drag: &FileDrag, _, cx| {
                            let after = this.bookmark_spot.filter(|(at, _)| *at == i).is_some_and(|(_, after)| after);
                            this.bookmark_spot = None;
                            let beside = Some((beside.clone(), after));
                            this.active_browser().update(cx, |browser, cx| {
                                let paths = browser.dragged(drag);
                                browser.bookmark_at(paths, beside, cx)
                            });
                        }))
                        // The line is drawn over the row, so the rows don't move to make room.
                        .child(div().absolute().inset_0().drag_over::<FileDrag>(
                            move |style, _, _, _| match spot {
                                Some(true) => style.border_b_2().border_color(accent),
                                Some(false) => style.border_t_2().border_color(accent),
                                None => style,
                            },
                        ))
                    })
                    .child(
                        div()
                            .w(icon_column)
                            .flex()
                            .flex_shrink_0()
                            .justify_center()
                            .text_color(if active { theme.accent } else { theme.muted })
                            .child(match troubled {
                                true => icons::flagged(icon, theme.text_size, &theme),
                                false => icon,
                            }),
                    )
                    .child(div().min_w_0().truncate().child(place.label.clone()))
            }))
    }

    /// A drive that isn't mounted, dimmed: a click mounts it and opens it, asking an encrypted
    /// one's passphrase first.
    fn render_unmounted_row(&self, i: usize, drive: Unmounted, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.global::<Theme>().clone();
        let icon_column = self.icon_column(&theme);
        let menu_drive = drive.clone();
        let label = drive.label.clone();
        let icon = if drive.locked { icons::LOCKED } else { icons::place(PlaceKind::Drive) };
        div()
            .id(("unmounted", i))
            .h(px(28.))
            .mx_1p5()
            .px_2()
            .gap_2()
            .flex()
            .items_center()
            .rounded(theme.small_radius())
            .cursor_pointer()
            .text_color(theme.muted)
            .hover(|row| row.bg(theme.hover))
            .on_click(cx.listener(move |this, _, _, cx| this.mount(drive.clone(), true, cx)))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                    let (drive, at) = (menu_drive.clone(), event.position);
                    cx.stop_propagation();
                    this.active_browser().update(cx, |browser, cx| browser.open_unmounted_menu(drive, at, window, cx));
                }),
            )
            .child(div().w(icon_column).flex().flex_shrink_0().justify_center().opacity(0.6).child(icons::glyph(
                icon,
                theme.text_size,
                &theme,
            )))
            .child(div().min_w_0().truncate().child(label))
    }

    /// Each place in `list`, with whether the sidebar shows it.
    fn with_shown(&self, list: List, places: &[Place]) -> Vec<(Place, bool)> {
        places.iter().map(|place| (place.clone(), !self.places.sidebar.hides(list, place.path.as_os_str()))).collect()
    }

    /// The places in `list` the sidebar shows.
    fn shown(&self, list: List, places: &[Place]) -> Vec<Place> {
        self.with_shown(list, places).into_iter().filter_map(|(place, shown)| shown.then_some(place)).collect()
    }

    /// The whole sidebar, with `current` the open folder, if any place is it.
    pub(super) fn render_sidebar(&self, current: Option<&Path>, computer: bool, cx: &mut Context<Self>) -> Div {
        let theme = cx.global::<Theme>().clone();
        let places = div()
            .id("sidebar")
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .py_1()
            .overflow_y_scroll()
            .child({
                let arranged = layout::saved(cx).places.order(&self.places.folders);
                let shown: Vec<Place> =
                    arranged.into_iter().filter_map(|(place, shown)| shown.then_some(place)).collect();
                self.render_section(Section::Places, &shown, current, None, cx)
            })
            // With bookmarks but every one switched off, Bookmarks goes; with none at all, it
            // stays, to take folders dragged onto it.
            .when_some(
                {
                    let bookmarks = self.shown(List::Bookmarks, &self.places.bookmarks);
                    (!bookmarks.is_empty() || self.places.bookmarks.is_empty()).then_some(bookmarks)
                },
                |sidebar, bookmarks| {
                    sidebar.child(self.render_section(Section::Bookmarks, &bookmarks, current, None, cx))
                },
            )
            .child({
                let computer_row = self.render_computer_row(computer, cx).into_any_element();
                let drives = self.shown(List::Drives, &self.places.drives);
                // Settings always lists them; the sidebar, when asked to.
                let listing = self.places.sidebar.unmounted;
                let unmounted: Vec<Unmounted> = (self.drives.unmounted.iter())
                    .filter(|drive| listing && !self.places.sidebar.hides(List::Drives, &drive.key))
                    .cloned()
                    .collect();
                self.render_section(Section::Drives, &drives, current, Some(computer_row), cx).children(
                    unmounted
                        .into_iter()
                        .enumerate()
                        .map(|(i, drive)| self.render_unmounted_row(i, drive, cx).into_any_element())
                        .collect::<Vec<_>>(),
                )
            });
        // The preferences sit at the foot of the sidebar, level with the status bar beside it.
        let anchors = self.active_browser().read(cx).menu_anchors();
        let preferences = div()
            .id("preferences")
            .relative()
            .flex_shrink_0()
            .size(px(28.))
            .flex()
            .items_center()
            .justify_center()
            .rounded(theme.small_radius())
            .cursor_pointer()
            .text_color(if self.settings.is_some() { theme.accent } else { theme.muted })
            .when(self.settings.is_some(), |gear| gear.bg(theme.selection))
            .hover(|s| s.bg(theme.hover).text_color(theme.fg))
            .on_mouse_down(MouseButton::Left, cx.listener(|this, _, window, cx| this.press_gear(window, cx)))
            .on_mouse_up(MouseButton::Left, cx.listener(|this, _, window, cx| this.release_gear(true, window, cx)))
            .on_mouse_up_out(MouseButton::Left, cx.listener(|this, _, window, cx| this.release_gear(false, window, cx)))
            .child(icons::glyph(icons::SETTINGS, theme.text_size, &theme))
            .child(anchors.mark("preferences"));
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(theme.surface)
            .border_r_1()
            .border_color(theme.border)
            .child(places)
            .child(
                div()
                    .flex_shrink_0()
                    .px_1p5()
                    .pb_1p5()
                    .flex()
                    .items_center()
                    .gap_1()
                    .child(preferences)
                    .child(self.render_activities(cx)),
            )
    }
}
