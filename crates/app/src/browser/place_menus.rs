//! The sidebar's menus, which the list shows as it does its own.

use std::ffi::OsStr;

use toca_core::{
    drives::Unmounted,
    sidebar::{self, List},
};

use super::{menus::MenuBuilder, *};

impl Browser {
    /// The menu for a place in the sidebar: the place in a new tab, its path, and taking it out
    /// of the sidebar, as the section it's in allows.
    pub fn open_place_menu(
        &mut self,
        place: Place,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut menu = MenuBuilder::default();
        let path = place.path.clone();
        menu.entry("Open in New Tab", Some("Ctrl+Click"), move |_, _, cx| {
            cx.emit(BrowserEvent::OpenInNewTab(path.clone()))
        });
        let path = place.path.display().to_string();
        menu.entry("Copy Path", None, move |this, _, cx| this.copy_text(path.clone(), "Copied the path", cx));
        match place.kind {
            PlaceKind::Bookmark => {
                menu.separator();
                let path = place.path.clone();
                menu.entry("Remove from Bookmarks", None, move |this, _, cx| this.unbookmark(path.clone(), cx));
            }
            PlaceKind::Drive => {
                menu.separator();
                let (point, label) = (place.path.clone(), place.label.clone());
                menu.entry("Unmount", None, move |_, _, cx| {
                    cx.emit(BrowserEvent::Unmount(point.clone(), label.clone()))
                });
            }
            PlaceKind::Cloud => {
                Self::cloud_trash_entries(&mut menu, &place.path, cx);
                menu.separator();
                let (point, label) = (place.path.clone(), place.label.clone());
                menu.entry("Remove from Sidebar", None, move |_, _, cx| {
                    // Kept out of the sidebar, the account isn't mounted again when toca starts.
                    if let Some(name) = toca_core::cloud::mounted_at(&point)
                        && let Err(error) = sidebar::hide(List::Cloud, std::ffi::OsStr::new(&name))
                    {
                        log::warn!("couldn't change the sidebar: {error}");
                    }
                    cx.emit(BrowserEvent::Unmount(point.clone(), label.clone()))
                });
            }
            PlaceKind::Root => {}
            kind => {
                menu.separator();
                menu.entry("Hide from Places", None, move |_, _, cx| {
                    layout::change(cx, |saved| saved.places.toggle(kind))
                });
            }
        }
        self.show_menu(menu, position, Anchor::TopLeft, window, cx);
    }

    /// The menu on the Places heading: each folder it can list, checked when it does, so one
    /// hidden can be brought back.
    pub fn open_places_menu(
        &mut self,
        folders: Vec<(Place, bool)>,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut menu = MenuBuilder::default();
        menu.heading("Show in Places");
        for (place, shown) in folders {
            let kind = place.kind;
            menu.check(place.label, shown, None, move |_, _, cx| layout::change(cx, |saved| saved.places.toggle(kind)));
            menu.icon_last(icons::place(kind));
        }
        self.show_menu(menu, position, Anchor::TopLeft, window, cx);
    }

    /// The menu on the Bookmarks heading: each bookmark, checked when the sidebar lists it, so
    /// one can be left out of it and still be in the bookmarks other programs list; and the
    /// open folder, to bookmark.
    pub fn open_bookmarks_menu(
        &mut self,
        bookmarks: Vec<(Place, bool)>,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut menu = MenuBuilder::default();
        let open = (!self.showing_computer()).then(|| self.dir().to_path_buf());
        let bookmarked = open.as_ref().is_some_and(|dir| bookmarks.iter().any(|(place, _)| place.path == *dir));
        if !bookmarks.is_empty() {
            menu.heading("Show in Bookmarks");
        }
        for (place, shown) in bookmarks {
            let path = place.path.into_os_string();
            menu.check(place.label, shown, None, move |this, _, cx| this.hide_in_sidebar(List::Bookmarks, &path, cx));
            menu.icon_last(icons::place(place.kind));
        }
        if let Some(dir) = open.filter(|_| !bookmarked) {
            menu.separator();
            menu.entry("Bookmark This Folder", Some("Ctrl+D"), move |this, _, cx| this.bookmark(vec![dir.clone()], cx));
        }
        if !menu.is_empty() {
            self.show_menu(menu, position, Anchor::TopLeft, window, cx);
        }
    }

    /// The menu on the Drives heading: each drive, checked when the sidebar lists it, and
    /// whether it lists the drives that aren't mounted, to mount from there.
    pub fn open_drives_menu(
        &mut self,
        drives: Vec<(Place, bool)>,
        unmounted: Vec<(Unmounted, bool)>,
        listing_unmounted: bool,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut menu = MenuBuilder::default();
        menu.heading("Show in Drives");
        for (place, shown) in drives {
            let key = place.path.into_os_string();
            menu.check(place.label, shown, None, move |this, _, cx| this.hide_in_sidebar(List::Drives, &key, cx));
            menu.icon_last(icons::place(place.kind));
        }
        if !unmounted.is_empty() {
            menu.separator();
            menu.heading("Not Mounted");
        }
        for (drive, shown) in unmounted {
            let key = drive.key;
            menu.check(drive.label, shown, None, move |this, _, cx| this.hide_in_sidebar(List::Drives, &key, cx));
            menu.icon_last(icons::place(PlaceKind::Drive));
        }
        menu.separator();
        menu.check("Show Unmounted Drives", listing_unmounted, None, |this, _, cx| {
            if let Err(error) = sidebar::toggle_unmounted() {
                this.flash(format!("Couldn't change the sidebar: {error}"), cx);
            }
        });
        self.show_menu(menu, position, Anchor::TopLeft, window, cx);
    }

    /// The menu for a drive that isn't mounted.
    pub fn open_unmounted_menu(
        &mut self,
        drive: Unmounted,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut menu = MenuBuilder::default();
        let opened = drive.clone();
        menu.entry("Mount and Open", Some("Click"), move |_, _, cx| cx.emit(BrowserEvent::Mount(opened.clone(), true)));
        menu.entry("Mount", None, move |_, _, cx| cx.emit(BrowserEvent::Mount(drive.clone(), false)));
        self.show_menu(menu, position, Anchor::TopLeft, window, cx);
    }

    /// Hides a bookmark or a drive from the sidebar, or brings it back; the sidebars of every
    /// window follow the file.
    pub(super) fn hide_in_sidebar(&mut self, list: List, key: &OsStr, cx: &mut Context<Self>) {
        if let Err(error) = sidebar::toggle(list, key) {
            self.flash(format!("Couldn't change the sidebar: {error}"), cx);
        }
    }
}
