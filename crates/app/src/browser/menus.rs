//! The menus: the one for an entry or the folder, and those the toolbar and the preferences open.

use super::*;

/// A command in the open context menu: what it does to the view it was opened on.
pub(super) type MenuAction = Rc<dyn Fn(&mut Browser, &mut Window, &mut Context<Browser>)>;

/// Where the buttons that open menus were last drawn, by the name of their menu, for a key to
/// open a menu under its button as a click does.
#[derive(Clone, Default)]
pub struct MenuAnchors(Rc<RefCell<HashMap<&'static str, gpui::Bounds<Pixels>>>>);

impl MenuAnchors {
    /// Laid over the button for `trigger`'s menu, which is relative: notes where it's drawn.
    pub fn mark(&self, trigger: &'static str) -> impl IntoElement {
        let anchors = self.0.clone();
        canvas(move |bounds, _, _| anchors.borrow_mut().insert(trigger, bounds), |_, _, _, _| {}).absolute().inset_0()
    }

    pub(super) fn get(&self, trigger: &'static str) -> Option<gpui::Bounds<Pixels>> {
        self.0.borrow().get(trigger).copied()
    }
}

pub(super) struct Menu {
    pub(super) view: Entity<ContextMenu>,
    pub(super) position: Point<Pixels>,
    /// The corner of the menu at `position`: menus at the foot of the window open upwards.
    pub(super) corner: Anchor,
    /// One per item, `None` for separators.
    actions: Vec<Option<MenuAction>>,
    /// The button that opened the menu, if one did, which closes it again.
    trigger: Option<&'static str>,
    /// What had the keyboard before the menu, which gets it back: the settings page, when a
    /// place's menu opens over it.
    previous: Option<FocusHandle>,
    _events: gpui::Subscription,
}

#[derive(Default)]
pub(super) struct MenuBuilder {
    items: Vec<MenuItem>,
    actions: Vec<Option<MenuAction>>,
}

impl MenuBuilder {
    pub(super) fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    pub(super) fn entry(
        &mut self,
        label: impl Into<SharedString>,
        hint: Option<&'static str>,
        action: impl Fn(&mut Browser, &mut Window, &mut Context<Browser>) + 'static,
    ) {
        self.items.push(MenuItem::Entry {
            label: label.into(),
            hint: hint.map(Into::into),
            checked: None,
            enabled: true,
            icon: None,
        });
        self.actions.push(Some(Rc::new(action)));
    }

    /// A choice, marked when it's the one in effect.
    pub(super) fn check(
        &mut self,
        label: impl Into<SharedString>,
        checked: bool,
        hint: Option<&'static str>,
        action: impl Fn(&mut Browser, &mut Window, &mut Context<Browser>) + 'static,
    ) {
        self.items.push(MenuItem::Entry {
            label: label.into(),
            hint: hint.map(Into::into),
            checked: Some(checked),
            enabled: true,
            icon: None,
        });
        self.actions.push(Some(Rc::new(action)));
    }

    /// The entry added last shows `glyph` before its label.
    pub(super) fn icon_last(&mut self, glyph: &'static str) {
        if let Some(MenuItem::Entry { icon, .. }) = self.items.last_mut() {
            *icon = Some(glyph);
        }
    }

    /// The entry added last shows, faded, but can't be picked: it doesn't apply now.
    pub(super) fn disable_last(&mut self) {
        if let Some(MenuItem::Entry { enabled, .. }) = self.items.last_mut() {
            *enabled = false;
        }
    }

    pub(super) fn heading(&mut self, label: impl Into<SharedString>) {
        self.items.push(MenuItem::Heading(label.into()));
        self.actions.push(None);
    }

    /// The entries `add` puts in, as a block of their own between separators; nothing when it
    /// adds none.
    pub(super) fn block(&mut self, add: impl FnOnce(&mut Self)) {
        let before = self.items.len();
        add(self);
        if self.items.len() == before {
            return;
        }
        if before > 0 && matches!(self.items[before - 1], MenuItem::Entry { .. }) {
            self.items.insert(before, MenuItem::Separator);
            self.actions.insert(before, None);
        }
        self.separator();
    }

    pub(super) fn separator(&mut self) {
        if self.items.last().is_some_and(|i| matches!(i, MenuItem::Entry { .. })) {
            self.items.push(MenuItem::Separator);
            self.actions.push(None);
        }
    }
}

impl Browser {
    /// The menu from the keyboard (Ctrl+M, Shift+F10 or the Menu key): under the selected row, or at
    /// the top of the list when nothing is selected.
    pub(super) fn open_menu_from_keys(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.computer.is_some() {
            return self.open_computer_menu_from_keys(window, cx);
        }
        let (bounds, offset) = {
            let state = self.scroll.0.borrow();
            (state.base_handle.bounds(), state.base_handle.offset())
        };
        let row = self.selected_row();
        let columns = self.columns.max(1);
        let tile = f32::from(bounds.size.width) / columns as f32;
        let y = match row {
            Some(ix) => bounds.origin.y + offset.y + px(self.item_height(cx) * ((ix / columns) as f32 + 1.)),
            None => bounds.origin.y + px(8.),
        };
        let x = bounds.origin.x + px(48. + row.map_or(0., |ix| (ix % columns) as f32 * tile));
        let position = gpui::point(x, y.clamp(bounds.top(), bounds.bottom()));
        self.open_menu(position, row.is_some(), window, cx);
    }

    /// The menu for `dir`, from its crumb in the path bar: the folder's own when it's the one in
    /// view, and otherwise what its row in its parent would have, but for what would move or
    /// rename a folder the view is in.
    pub(super) fn open_folder_menu(
        &mut self,
        dir: PathBuf,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.picking.is_some() {
            return;
        }
        if dir == self.dir {
            return self.open_menu(position, false, window, cx);
        }
        let mut menu = MenuBuilder::default();
        let has_clipboard = self.ops.read(cx).has_clipboard();
        let tools = cx.global::<DevTools>();
        let (editors, omarchy_editor) = (tools.editors.clone(), tools.omarchy_editor.clone());
        let changeable = !trash::is_in_trash(&dir);
        let opened = dir.clone();
        menu.entry("Open", None, move |this, _, cx| this.navigate(opened.clone(), cx));
        let opened = dir.clone();
        menu.entry("Open in New Tab", None, move |_, _, cx| cx.emit(BrowserEvent::OpenInNewTab(opened.clone())));
        if changeable {
            Self::bookmark_entry(&mut menu, dir.clone());
            Self::keep_entries(&mut menu, dir.clone(), cx);
        }
        menu.separator();
        let opened = dir.clone();
        menu.entry("Open Terminal Here", None, move |this, _, cx| this.open_terminal(opened.clone(), cx));
        for editor in editors {
            let opened = dir.clone();
            menu.entry(format!("Open in {}", editor.name), None, move |this, _, cx| {
                this.report(launch::open_with(&editor.program, &opened), editor.name, cx)
            });
        }
        if let Some(name) = omarchy_editor {
            let opened = dir.clone();
            menu.entry(format!("Open in {name}"), None, move |this, _, cx| {
                this.report(launch::open_in_omarchy_editor(&opened), "the editor", cx)
            });
        }
        menu.separator();
        let copied = dir.clone();
        menu.entry("Copy", None, move |this, _, cx| this.put_on_clipboard(Mode::Copy, vec![copied.clone()], cx));
        if has_clipboard && changeable {
            let into = dir.clone();
            menu.entry("Paste Into Folder", None, move |this, _, cx| this.paste_into(into.clone(), cx));
        }
        menu.separator();
        let path = dir.display().to_string();
        menu.entry("Copy Path", None, move |this, _, cx| this.copy_text(path.clone(), "Copied the path", cx));
        if let Some(name) = dir.file_name().map(|name| name.to_string_lossy().into_owned()) {
            menu.entry("Copy Name", None, move |this, _, cx| this.copy_text(name.clone(), "Copied the name", cx));
        }
        menu.separator();
        menu.entry("Properties", None, move |this, window, cx| this.show_properties_of(vec![dir.clone()], window, cx));
        self.show_menu(menu, position, Anchor::TopLeft, window, cx);
    }

    /// The menu for the selected entry when `on_entry`, and for the folder itself otherwise.
    pub(super) fn open_menu(
        &mut self,
        position: Point<Pixels>,
        on_entry: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // The chooser picks files; what the menu does to them belongs to the file manager.
        if self.picking.is_some() {
            return;
        }
        let mut menu = MenuBuilder::default();
        let (has_clipboard, can_undo, copying) = {
            let ops = self.ops.read(cx);
            (ops.has_clipboard(), ops.can_undo(), ops.job.as_ref().map(|job| job.work))
        };
        let tools = cx.global::<DevTools>();
        let editors = tools.editors.clone();
        let omarchy_editor = tools.omarchy_editor.clone();
        let in_trash = trash::is_in_trash(&self.dir);
        if let Some(work) = copying {
            let label = match work {
                Work::Transfer(Mode::Move) => "Stop Moving",
                Work::Transfer(Mode::Copy) => "Stop Copying",
                Work::Extract => "Stop Extracting",
            };
            menu.entry(label, Some("Esc"), |this, _, cx| this.ops.update(cx, |ops, _| ops.stop()));
            menu.separator();
        }
        let several = self.selected_paths();
        if on_entry && several.len() > 1 {
            self.several_menu(&mut menu, several);
            return self.show_menu(menu, position, Anchor::TopLeft, window, cx);
        }
        let entry = if on_entry { self.selected_entry().cloned() } else { None };
        match entry {
            Some(entry) => {
                menu.entry("Open", Some("Enter"), |this, _, cx| this.open_selected(cx));
                if !entry.is_dir() && self.extractable(&entry.path) {
                    let archive = entry.path.clone();
                    menu.entry("Extract Here", None, move |this, _, cx| this.extract(vec![archive.clone()], cx));
                }
                if self.in_cloud && !entry.is_dir() {
                    if self.in_drive {
                        let path = entry.path.clone();
                        menu.entry("Open in Google Drive", None, move |this, _, cx| {
                            this.open_on_site(path.clone(), cx)
                        });
                    }
                    let downloaded = entry.clone();
                    menu.entry("Download", None, move |this, _, cx| this.download(downloaded.clone(), cx));
                }
                if entry.is_dir() {
                    menu.entry("Open in New Tab", Some("Ctrl+Enter"), |this, _, cx| this.open_selected_in_new_tab(cx));
                    if !trash::is_in_trash(&entry.path) {
                        Self::bookmark_entry(&mut menu, entry.path.clone());
                        Self::keep_entries(&mut menu, entry.path.clone(), cx);
                    }
                }
                if self.results().is_some() {
                    menu.entry("Show in Folder", Some("Alt+Enter"), |this, _, cx| this.reveal_selected(cx));
                }
                menu.separator();
                let dir = if entry.is_dir() {
                    entry.path.clone()
                } else {
                    entry.path.parent().unwrap_or(&self.dir).to_path_buf()
                };
                menu.entry("Open Terminal Here", None, move |this, _, cx| this.open_terminal(dir.clone(), cx));
                for editor in editors {
                    let path = entry.path.clone();
                    menu.entry(format!("Open in {}", editor.name), None, move |this, _, cx| {
                        this.report(launch::open_with(&editor.program, &path), editor.name, cx)
                    });
                }
                if let Some(name) = omarchy_editor {
                    let path = entry.path.clone();
                    menu.entry(format!("Open in {name}"), None, move |this, _, cx| {
                        this.report(launch::open_in_omarchy_editor(&path), "the editor", cx)
                    });
                }
                menu.separator();
                let changeable = !trash::is_in_trash(&entry.path);
                if changeable {
                    let path = entry.path.clone();
                    menu.entry("Cut", Some("Ctrl+X"), move |this, _, cx| {
                        this.put_on_clipboard(Mode::Move, vec![path.clone()], cx)
                    });
                }
                let path = entry.path.clone();
                menu.entry("Copy", Some("Ctrl+C"), move |this, _, cx| {
                    this.put_on_clipboard(Mode::Copy, vec![path.clone()], cx)
                });
                if entry.is_dir() && has_clipboard && changeable {
                    let dir = entry.path.clone();
                    menu.entry("Paste Into Folder", None, move |this, _, cx| this.paste_into(dir.clone(), cx));
                }
                menu.separator();
                if changeable {
                    let path = entry.path.clone();
                    menu.entry("Rename…", Some("Ctrl+R"), move |this, window, cx| {
                        this.start_rename(path.clone(), window, cx)
                    });
                    let path = entry.path.clone();
                    menu.entry("Move to Trash", Some("Delete"), move |this, _, cx| this.trash(vec![path.clone()], cx));
                } else {
                    let path = entry.path.clone();
                    menu.entry("Delete Forever…", Some("Delete"), move |this, window, cx| {
                        this.ask_delete_forever(vec![path.clone()], window, cx)
                    });
                }
                menu.separator();
                let path = entry.path.display().to_string();
                menu.entry("Copy Path", Some("Ctrl+Shift+C"), move |this, _, cx| {
                    this.copy_text(path.clone(), "Copied the path", cx)
                });
                let name = entry.name.clone();
                menu.entry("Copy Name", None, move |this, _, cx| this.copy_text(name.clone(), "Copied the name", cx));
                menu.separator();
                menu.entry("Properties", Some("Ctrl+I"), |this, window, cx| this.show_properties(true, window, cx));
            }
            None => {
                let dir = self.dir.clone();
                if !in_trash {
                    menu.entry("New Folder", Some("Ctrl+Shift+N"), |this, window, cx| this.new_folder(window, cx));
                    if has_clipboard {
                        let dir = dir.clone();
                        menu.entry("Paste", Some("Ctrl+V"), move |this, _, cx| this.paste_into(dir.clone(), cx));
                    }
                }
                if can_undo {
                    menu.entry("Undo", Some("Ctrl+Z"), |this, _, cx| this.undo(cx));
                }
                menu.separator();
                menu.entry("Open Terminal Here", Some("Ctrl+Alt+T"), {
                    let dir = dir.clone();
                    move |this, _, cx| this.open_terminal(dir.clone(), cx)
                });
                for (i, editor) in editors.into_iter().enumerate() {
                    let dir = dir.clone();
                    menu.entry(
                        format!("Open Folder in {}", editor.name),
                        (i == 0).then_some("Ctrl+Alt+E"),
                        move |this, _, cx| this.report(launch::open_with(&editor.program, &dir), editor.name, cx),
                    );
                }
                if let Some(name) = omarchy_editor {
                    let dir = dir.clone();
                    menu.entry(format!("Open Folder in {name}"), None, move |this, _, cx| {
                        this.report(launch::open_in_omarchy_editor(&dir), "the editor", cx)
                    });
                }
                menu.separator();
                if !in_trash {
                    Self::bookmark_entry(&mut menu, dir.clone());
                    Self::keep_entries(&mut menu, dir.clone(), cx);
                }
                let path = dir.display().to_string();
                menu.entry("Copy Folder Path", Some("Ctrl+Shift+C"), move |this, _, cx| {
                    this.copy_text(path.clone(), "Copied the folder's path", cx)
                });
                let hidden = if self.show_hidden { "Hide Hidden Files" } else { "Show Hidden Files" };
                menu.entry(hidden, Some("Ctrl+H"), |this, _, cx| this.toggle_hidden(cx));
                menu.entry("Reload", Some("F5"), |this, _, cx| this.reload(cx));
                if in_trash {
                    Self::every_cloud_trash(&mut menu, cx);
                }
                menu.separator();
                menu.entry("Properties", Some("Ctrl+I"), |this, window, cx| this.show_properties(false, window, cx));
            }
        }
        self.show_menu(menu, position, Anchor::TopLeft, window, cx);
    }

    /// The menu for several entries selected at once: what can be done to all of them.
    fn several_menu(&self, menu: &mut MenuBuilder, paths: Vec<PathBuf>) {
        menu.entry(format!("Open {} Items", paths.len()), Some("Enter"), |this, _, cx| this.open_selected(cx));
        if paths.iter().all(|path| self.extractable(path)) {
            let archives = paths.clone();
            menu.entry("Extract Here", None, move |this, _, cx| this.extract(archives.clone(), cx));
        }
        menu.separator();
        let changeable = !paths.iter().any(|p| trash::is_in_trash(p));
        if changeable {
            let paths = paths.clone();
            menu.entry("Cut", Some("Ctrl+X"), move |this, _, cx| this.put_on_clipboard(Mode::Move, paths.clone(), cx));
        }
        let copied = paths.clone();
        menu.entry("Copy", Some("Ctrl+C"), move |this, _, cx| this.put_on_clipboard(Mode::Copy, copied.clone(), cx));
        if changeable && paths.iter().all(|path| path.is_dir()) {
            let folders = paths.clone();
            menu.entry("Add to Bookmarks", Some("Ctrl+D"), move |this, _, cx| this.bookmark(folders.clone(), cx));
        }
        menu.separator();
        if changeable {
            let paths = paths.clone();
            menu.entry("Move to Trash", Some("Delete"), move |this, _, cx| this.trash(paths.clone(), cx));
        } else {
            let paths = paths.clone();
            menu.entry("Delete Forever…", Some("Delete"), move |this, window, cx| {
                this.ask_delete_forever(paths.clone(), window, cx)
            });
        }
        menu.separator();
        menu.entry("Copy Paths", Some("Ctrl+Shift+C"), |this, _, cx| this.copy_paths(cx));
        menu.separator();
        menu.entry("Properties", Some("Ctrl+I"), |this, window, cx| this.show_properties(true, window, cx));
    }

    pub(super) fn show_menu(
        &mut self,
        menu: MenuBuilder,
        position: Point<Pixels>,
        corner: Anchor,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let view = cx.new(|cx| ContextMenu::new(menu.items, cx));
        let previous = window.focused(cx);
        let events = cx.subscribe_in(&view, window, |this, _, event: &MenuEvent, window, cx| {
            let Some(menu) = this.menu.take() else { return };
            match menu.previous {
                Some(handle) => handle.focus(window, cx),
                None => this.restore_focus(window, cx),
            }
            if let MenuEvent::Confirm(ix) = event
                && let Some(Some(action)) = menu.actions.get(*ix)
            {
                action(this, window, cx);
            }
            cx.notify();
        });
        view.read(cx).focus_handle(cx).focus(window, cx);
        self.menu =
            Some(Menu { view, position, corner, actions: menu.actions, trigger: None, previous, _events: events });
        cx.notify();
    }

    /// A press on the button `trigger`: when its menu is open, the press closes it, as a press
    /// anywhere outside a menu does, and the click it ends must not open it again.
    /// A press on the button `trigger`: whether it closes the button's open menu.
    pub fn press_menu_button(&mut self, trigger: &'static str) -> bool {
        self.closing_menu = self.menu.as_ref().filter(|menu| menu.trigger == Some(trigger)).map(|_| trigger);
        self.closing_menu.is_some()
    }

    /// The settings menu, under the gear at the foot of the sidebar.
    pub fn open_preferences_by_key(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open_menu_by_key("preferences", Self::open_preferences_menu, window, cx)
    }

    /// A click on the button `trigger`: its menu opens, unless the press just closed it.
    pub fn click_menu_button(
        &mut self,
        trigger: &'static str,
        open: impl FnOnce(&mut Self, &mut Window, &mut Context<Self>),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.closing_menu.take() == Some(trigger) {
            return;
        }
        open(self, window, cx);
        if let Some(menu) = self.menu.as_mut() {
            menu.trigger = Some(trigger);
        }
    }

    /// Where the buttons that open menus are, for the sidebar's to note its own.
    pub fn menu_anchors(&self) -> MenuAnchors {
        self.anchors.clone()
    }

    /// A key for the menu of button `trigger`: it opens as a click in the button's middle
    /// would open it, or closes if it's open. The toolbar's buttons for folders aren't there
    /// in the Computer view.
    pub(super) fn open_menu_by_key(
        &mut self,
        trigger: &'static str,
        open: fn(&mut Self, Point<Pixels>, &mut Window, &mut Context<Self>),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.computer.is_some() && trigger != "preferences" {
            return;
        }
        let Some(bounds) = self.anchors.get(trigger) else { return };
        open(self, bounds.center(), window, cx);
        if let Some(menu) = self.menu.as_mut() {
            menu.trigger = Some(trigger);
        }
    }

    /// Menus open under the button that asked for them.
    pub(super) fn below(position: Point<Pixels>) -> Point<Pixels> {
        gpui::point(position.x - px(12.), position.y + px(18.))
    }

    pub(super) fn open_filter_menu(&mut self, position: Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        let mut menu = MenuBuilder::default();
        menu.heading("Show");
        for filter in Filter::ALL {
            menu.check(filter.label(), self.filter == filter, None, move |this, _, cx| this.set_filter(filter, cx));
            if filter == Filter::Folders {
                menu.separator();
                menu.heading("File Type");
            }
        }
        menu.separator();
        menu.heading("Include");
        menu.check("Hidden Files", self.show_hidden, Some("Ctrl+H"), |this, _, cx| this.toggle_hidden(cx));
        self.show_menu(menu, Self::below(position), Anchor::TopLeft, window, cx);
    }

    pub(super) fn open_sort_menu(&mut self, position: Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        let sort = layout::saved(cx).sort;
        let mut menu = MenuBuilder::default();
        menu.heading("Sort By");
        for key in SortKey::ALL {
            menu.check(key.label(), sort.key == key, None, move |this, _, cx| this.change_sort(cx, |s| s.key = key));
        }
        menu.separator();
        menu.heading("Order");
        menu.check("Ascending", !sort.descending, None, |this, _, cx| this.change_sort(cx, |s| s.descending = false));
        menu.check("Descending", sort.descending, None, |this, _, cx| this.change_sort(cx, |s| s.descending = true));
        self.show_menu(menu, Self::below(position), Anchor::TopLeft, window, cx);
    }

    /// How the list draws the entries. The icons' size is for the List and Grid views, the
    /// columns for the table and the List view: each shows faded where it doesn't apply.
    pub(super) fn open_options_menu(&mut self, position: Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        let saved = layout::saved(cx);
        let view = self.view(cx);
        let mut menu = MenuBuilder::default();
        menu.heading("Icon Size");
        for (zoom, label, hint) in [(0, "Small", "Ctrl+-"), (1, "Medium", "Ctrl+0"), (2, "Large", "Ctrl+=")] {
            menu.check(label, saved.zoom == zoom, Some(hint), move |_, _, cx| {
                layout::change(cx, |saved| saved.zoom = zoom);
                cx.notify();
            });
            if view == View::Details {
                menu.disable_last();
            }
        }
        menu.separator();
        menu.check("Thumbnails", saved.thumbnails, None, |_, _, cx| {
            layout::change(cx, |saved| saved.thumbnails = !saved.thumbnails);
            cx.notify();
        });
        menu.check("Hidden Files", saved.hidden, Some("Ctrl+H"), |this, _, cx| this.toggle_hidden(cx));
        menu.separator();
        menu.heading("Columns");
        for column in Column::ALL {
            menu.check(column.label(), saved.columns.shows(column), None, move |_, _, cx| {
                layout::change(cx, |saved| saved.columns.toggle(column));
                cx.notify();
            });
            if view == View::Grid {
                menu.disable_last();
            }
        }
        self.show_menu(menu, Self::below(position), Anchor::TopLeft, window, cx);
    }

    /// The preferences, from the button at the foot of the sidebar: the menu opens upwards
    /// from it.
    pub fn open_preferences_menu(&mut self, position: Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        let settings = prefs::get(cx);
        let mut menu = MenuBuilder::default();
        menu.check("Folder Sizes", settings.folder_sizes, Some("Slower"), |_, _, cx| {
            prefs::change(cx, |s| s.folder_sizes = !s.folder_sizes)
        });
        menu.check("Git Status", settings.git_status, None, |_, _, cx| {
            prefs::change(cx, |s| s.git_status = !s.git_status)
        });
        let above = gpui::point(position.x - px(12.), position.y - px(18.));
        self.show_menu(menu, above, Anchor::BottomLeft, window, cx);
    }
}
