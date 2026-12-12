//! The sidebar's menus, which the list shows as it does its own.

use std::ffi::OsStr;

use toca_core::sidebar::{self, List};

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
            PlaceKind::Drive | PlaceKind::Root => {}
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

    /// Hides a bookmark or a drive from the sidebar, or brings it back; the sidebars of every
    /// window follow the file.
    fn hide_in_sidebar(&mut self, list: List, key: &OsStr, cx: &mut Context<Self>) {
        if let Err(error) = sidebar::toggle(list, key) {
            self.flash(format!("Couldn't change the sidebar: {error}"), cx);
        }
    }
}
