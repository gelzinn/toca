//! Changing files: the trash, renaming, the clipboard, new folders, and handing files to other programs.

use super::*;

/// An entry's name being edited in its row.
pub(super) struct Renaming {
    pub(super) path: PathBuf,
    pub(super) input: Entity<TextInput>,
    _subscriptions: [gpui::Subscription; 2],
}

impl Browser {
    /// Shows a short message in the status bar for a few seconds. Every tab shares it, like
    /// the outcome of a copy, so the latest message is the one shown.
    pub fn flash(&mut self, text: impl Into<SharedString>, cx: &mut Context<Self>) {
        let text = text.into();
        self.ops.update(cx, |ops, cx| ops.tell(text, cx));
    }

    pub(super) fn on_ops_event(&mut self, event: &OpsEvent, cx: &mut Context<Self>) {
        if let OpsEvent::Locked { asker, archive, rest, wrong } = event {
            if *asker == cx.entity_id() {
                self.ask_password(archive.clone(), rest.clone(), *wrong, cx);
            }
            return;
        }
        if self.computer.is_some() {
            return;
        }
        match event {
            OpsEvent::Moved(moves) => {
                let followed = moves.iter().find_map(|(from, to)| {
                    self.dir.strip_prefix(from).ok().map(|inside| to.join(inside).components().collect::<PathBuf>())
                });
                if let Some(dir) = followed {
                    self.load(dir, Focus::First, cx);
                }
            }
            OpsEvent::Placed(paths) if self.results().is_none() => {
                if let Some(name) =
                    paths.iter().find(|p| p.parent() == Some(self.dir.as_path())).and_then(|p| p.file_name())
                {
                    self.load(self.dir.clone(), Focus::Name(name.to_string_lossy().into_owned()), cx);
                }
            }
            OpsEvent::Placed(_) | OpsEvent::Changed | OpsEvent::Locked { .. } => {
                if self.search.is_some() {
                    self.run_search(cx);
                }
            }
        }
    }

    /// Where pasting and new folders go: the folder on screen, unless it's showing search
    /// results or drives.
    pub(super) fn paste_target(&mut self, cx: &mut Context<Self>) -> Option<PathBuf> {
        if self.computer.is_some() || self.results().is_some() {
            self.flash("Open a folder first", cx);
            return None;
        }
        if !self.can_change(&self.dir.clone(), cx) {
            return None;
        }
        Some(self.dir.clone())
    }

    /// Files in a trash stay as they are: each has a note beside it saying where it came from,
    /// and renaming it, or adding files next to it, would leave the note pointing at nothing.
    pub(super) fn can_change(&mut self, path: &Path, cx: &mut Context<Self>) -> bool {
        let allowed = !trash::is_in_trash(path);
        if !allowed {
            self.flash("Files in the trash can't be changed", cx);
        }
        allowed
    }

    pub(super) fn trash(&mut self, paths: Vec<PathBuf>, cx: &mut Context<Self>) {
        if !self.may_change_files(cx) {
            return;
        }
        self.ops.update(cx, |ops, cx| ops.trash(paths, cx));
    }

    pub(super) fn put_on_clipboard(&mut self, mode: Mode, paths: Vec<PathBuf>, cx: &mut Context<Self>) {
        if mode == Mode::Move && (!self.may_change_files(cx) || paths.iter().any(|p| !self.can_change(p, cx))) {
            return;
        }
        self.ops.update(cx, |ops, cx| ops.put_on_clipboard(mode, paths, cx));
    }

    /// Moves or copies `paths` into `dest`, as files dropped on a folder are.
    pub(super) fn transfer(&mut self, mode: Mode, paths: Vec<PathBuf>, dest: PathBuf, cx: &mut Context<Self>) {
        if !self.may_change_files(cx) {
            return;
        }
        self.ops.update(cx, |ops, cx| ops.transfer(mode, paths, dest, cx));
    }

    pub(super) fn paste_into(&mut self, dest: PathBuf, cx: &mut Context<Self>) {
        if !self.may_change_files(cx) {
            return;
        }
        self.ops.update(cx, |ops, cx| ops.paste(dest, cx));
    }

    pub(super) fn undo(&mut self, cx: &mut Context<Self>) {
        if !self.may_change_files(cx) {
            return;
        }
        self.ops.update(cx, |ops, cx| ops.undo(cx));
    }

    pub(super) fn new_folder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(dir) = self.paste_target(cx) else { return };
        match self.ops.update(cx, |ops, cx| ops.new_folder(&dir, cx)) {
            Ok(path) => {
                let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                self.load(dir, Focus::Name(name), cx);
                self.start_rename(path, window, cx);
            }
            Err(error) => self.flash(format!("Couldn't make a folder: {error}"), cx),
        }
    }

    /// Edits the entry's name in its row, with the part before the extension selected so
    /// typing replaces only that.
    pub(super) fn start_rename(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        if !self.can_change(&path, cx) {
            return;
        }
        let Some(name) = path.file_name().map(|n| n.to_string_lossy().into_owned()) else { return };
        let stem = if path.is_dir() { name.len() } else { ops::split_extension(&name).0.len() };
        let input = cx.new(|cx| {
            let mut input = TextInput::new("", cx);
            input.set_text(name, 0..stem, cx);
            input
        });
        let handle = input.read(cx).focus_handle(cx);
        let events = cx.subscribe_in(&input, window, |this, _, event: &InputEvent, window, cx| match event {
            InputEvent::Submit => this.commit_rename(true, window, cx),
            InputEvent::Cancel => this.end_rename(window, cx),
            InputEvent::Changed => {}
        });
        // Clicking elsewhere keeps the new name, as in other file managers.
        let blur = cx.on_blur(&handle, window, |this, window, cx| this.commit_rename(false, window, cx));
        handle.focus(window, cx);
        self.renaming = Some(Renaming { path, input, _subscriptions: [events, blur] });
        cx.notify();
    }

    /// Renames to what was typed. A refused name keeps the field open after Enter, so it can
    /// be fixed; after a click elsewhere, the field closes and says why.
    pub(super) fn commit_rename(&mut self, keep_open_on_error: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(renaming) = &self.renaming else { return };
        let path = renaming.path.clone();
        let text = renaming.input.read(cx).text().to_string();
        match self.ops.update(cx, |ops, cx| ops.rename(&path, &text, cx)) {
            Ok(renamed) => {
                self.end_rename(window, cx);
                if self.search.is_some() {
                    self.run_search(cx);
                } else if renamed.parent() == Some(self.dir.as_path())
                    && let Some(name) = renamed.file_name()
                {
                    self.load(self.dir.clone(), Focus::Name(name.to_string_lossy().into_owned()), cx);
                }
            }
            Err(error) => {
                self.flash(error, cx);
                if !keep_open_on_error {
                    self.end_rename(window, cx);
                }
            }
        }
    }

    pub(super) fn end_rename(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.renaming.take().is_some() {
            self.restore_focus(window, cx);
            cx.notify();
        }
    }

    /// Whether `path` is an archive toca can take apart where it is: out of the trash, and off
    /// cloud accounts, where every file would come down and go back up through the mount.
    pub(super) fn extractable(&self, path: &Path) -> bool {
        let name = path.file_name().map(|name| name.to_string_lossy()).unwrap_or_default();
        archive::can_extract(&name)
            && archive::available()
            && !self.in_cloud
            && !trash::is_in_trash(path)
            && !path.is_dir()
    }

    /// Whether opening `path` takes it apart instead: an archive no program is set to open,
    /// looked for as opening it would, so a program set for it always wins. What's an archive
    /// goes by its name alone, so a .docx, a zip inside too, never comes apart.
    pub(super) fn extracts_on_open(&self, path: &Path) -> bool {
        self.extractable(path) && launch::program_for(&self.kinds_of(path)).is_none()
    }

    /// Takes what each archive holds out beside it.
    pub(super) fn extract(&mut self, archives: Vec<PathBuf>, cx: &mut Context<Self>) {
        if !self.may_change_files(cx) || archives.iter().any(|archive| !self.can_change(archive, cx)) {
            return;
        }
        let asker = cx.entity_id();
        self.ops.update(cx, |ops, cx| ops.extract(archives, None, asker, cx));
    }

    pub(super) fn report(&mut self, result: std::io::Result<()>, what: &str, cx: &mut Context<Self>) {
        if let Err(error) = result {
            self.flash(format!("Couldn't open {what}: {error}"), cx);
        }
    }

    /// The paths of those selected, a line each, or the folder's with none.
    pub(super) fn copy_paths(&mut self, cx: &mut Context<Self>) {
        let paths = self.selected_paths();
        let message = if paths.len() > 1 { "Copied the paths" } else { "Copied the path" };
        let text = match paths.is_empty() {
            true => self.dir.display().to_string(),
            false => paths.iter().map(|p| p.display().to_string()).collect::<Vec<_>>().join("\n"),
        };
        self.copy_text(text, message, cx);
    }

    pub(super) fn copy_text(&mut self, text: String, message: &'static str, cx: &mut Context<Self>) {
        cx.write_to_clipboard(ClipboardItem::new_string(text));
        self.flash(message, cx);
    }

    pub(super) fn open_terminal(&mut self, dir: PathBuf, cx: &mut Context<Self>) {
        self.report(launch::open_terminal(&dir), "the terminal", cx);
    }

    /// Opens the folder on screen in the preferred editor: the project, not the selected file.
    pub(super) fn open_in_editor(&mut self, cx: &mut Context<Self>) {
        let tools = cx.global::<DevTools>();
        let dir = self.dir.clone();
        if let Some(editor) = tools.editors.first().cloned() {
            self.report(launch::open_with(&editor.program, &dir), editor.name, cx);
        } else if tools.omarchy_editor.is_some() {
            self.report(launch::open_in_omarchy_editor(&dir), "the editor", cx);
        } else {
            self.flash("No editor found: install Cursor, Zed or VS Code", cx);
        }
    }
}
