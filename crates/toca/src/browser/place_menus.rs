//! The sidebar's menus, which the list shows as it does its own.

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
}
