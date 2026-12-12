//! The address bar: the path as buttons, and the field that types or copies a path.

use super::*;

/// The address bar while it's typed into: the folder's path, all selected, ready to copy or to
/// replace with another.
pub(super) struct LocationEdit {
    pub(super) input: Entity<TextInput>,
    _subscriptions: [gpui::Subscription; 2],
}

impl Browser {
    /// Turns the address bar into a field holding the folder's path, all of it selected.
    pub(super) fn edit_location(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.location_edit.is_some() {
            return;
        }
        // Typing a path takes the bar back from a search.
        self.close_search(cx);
        let text = if self.computer.is_some() { String::new() } else { self.dir.display().to_string() };
        let input = cx.new(|cx| {
            let mut input = TextInput::new("Type a folder's path", cx);
            let len = text.len();
            input.set_text(text, 0..len, cx);
            input
        });
        let handle = input.read(cx).focus_handle(cx);
        let events = cx.subscribe_in(&input, window, |this, _, event: &InputEvent, window, cx| match event {
            InputEvent::Submit => this.go_to_typed(window, cx),
            InputEvent::Cancel => this.end_location_edit(window, cx),
            InputEvent::Changed => {}
        });
        // Leaving the field puts the path back as it was, as address bars do.
        let blur = cx.on_blur(&handle, window, |this, window, cx| this.end_location_edit(window, cx));
        handle.focus(window, cx);
        self.location_edit = Some(LocationEdit { input, _subscriptions: [events, blur] });
        cx.notify();
    }

    pub(super) fn end_location_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.location_edit.take().is_some() {
            self.restore_focus(window, cx);
            cx.notify();
        }
    }

    /// Goes where the address bar says: a folder opens, a file opens its folder with the file
    /// selected, and a path that isn't there keeps the field open to fix it.
    pub(super) fn go_to_typed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(edit) = &self.location_edit else { return };
        let typed = edit.input.read(cx).text().trim().to_string();
        if typed.is_empty() {
            return self.end_location_edit(window, cx);
        }
        let path = toca_core::address::resolve_typed(&typed, &self.dir, &places::home());
        match std::fs::metadata(&path) {
            Ok(meta) if meta.is_dir() => {
                self.end_location_edit(window, cx);
                self.navigate(path, cx);
            }
            Ok(_) => {
                let (Some(parent), Some(name)) = (path.parent(), path.file_name()) else { return };
                let (parent, focus) = (parent.to_path_buf(), Focus::Name(name.to_string_lossy().into_owned()));
                self.end_location_edit(window, cx);
                if Location::Folder(parent.clone()) == self.location() {
                    self.load(parent, focus, cx);
                } else {
                    self.visit(Location::Folder(parent), Some(focus), cx);
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                self.flash(format!("Nothing at {}", path.display()), cx)
            }
            Err(error) => self.flash(format!("Can't open {}: {}", path.display(), fmt::folder_error(&error)), cx),
        }
    }

    /// The path as buttons, with the parent-folder button before them. A path too long for the
    /// bar keeps its first step and its last ones, with "…" for those between: clicking it, like
    /// clicking the bar, shows the whole path to edit.
    pub(super) fn render_crumbs(&self, window: &mut Window, cx: &mut Context<Self>) -> Div {
        let theme = cx.global::<Theme>().clone();
        // The border, clear until files are dragged over the crumb, takes a pixel of padding.
        let crumb = |id: (&'static str, usize), label: String, current: bool| {
            div()
                .id(id)
                .flex_shrink_0()
                .px(px(5.))
                .py(px(1.))
                .rounded(theme.small_radius())
                .border_1()
                .border_color(gpui::transparent_black())
                .cursor_pointer()
                .when(current, |c| c.text_color(theme.fg).font_weight(gpui::FontWeight::SEMIBOLD))
                .when(!current, |c| c.text_color(theme.muted))
                .hover(|s| s.bg(theme.hover))
                .child(label)
        };
        let chevron = || div().flex_shrink_0().text_color(theme.muted).child(icons::CHEVRON);
        let up = self.computer.is_none();
        let parent = self.dir.parent().filter(|_| up).map(Path::to_path_buf);
        let up_button = div().id("up").border_1().border_color(gpui::transparent_black());
        let up_button = match parent {
            Some(parent) => self.drop_target(up_button, parent, &theme, cx),
            None => up_button,
        };
        let mut row = div().flex_1().min_w_0().flex().items_center().gap_0p5().overflow_hidden().child(
            up_button
                .size(px(24.))
                .flex()
                .flex_shrink_0()
                .items_center()
                .justify_center()
                .rounded(theme.small_radius())
                .text_color(if up { theme.muted } else { theme.muted.opacity(0.4) })
                .when(up, |b| {
                    b.cursor_pointer().hover(|s| s.bg(theme.hover).text_color(theme.fg)).on_click(cx.listener(
                        |this, _, _, cx| {
                            cx.stop_propagation();
                            this.go_parent(cx);
                        },
                    ))
                })
                // The arrow is drawn smaller in its box than the letters are: it's drawn larger
                // to stand level with the arrows beside the bar.
                .child(icons::glyph(icons::PARENT, theme.text_size * 1.3, &theme)),
        );
        let (measured, this) = (self.crumbs_width.clone(), cx.entity().downgrade());
        row = row.relative().child(
            canvas(
                move |bounds, _, cx| {
                    let width = f32::from(bounds.size.width);
                    if (measured.get() - width).abs() > 0.5 {
                        measured.set(width);
                        this.update(cx, |_, cx| cx.notify()).ok();
                    }
                },
                |_, _, _, _| {},
            )
            .absolute()
            .inset_0(),
        );
        if self.computer.is_some() {
            return row.child(crumb(("crumb", 0), "Computer".into(), true));
        }
        let home = places::home();
        let trail = toca_core::address::breadcrumbs(&self.dir, &home);
        // The font is monospaced, so the width a crumb takes is close to its length in
        // characters; what's left of the window for the bar decides how many fit.
        let char_width = f32::from(theme.text_size) * 0.6;
        let width_of = |label: &str| label.chars().count() as f32 * char_width + 12. + char_width + 4.;
        // Taken from the window: the sidebar, the back and forward buttons, the parent button,
        // the branch chip, and padding.
        let git = self.git.as_ref().map_or(0., |git| {
            let label = git.branch.as_deref().map_or(8, str::len) + 8;
            label as f32 * char_width + 40.
        });
        let panes = layout::get(cx);
        let preview = if panes.preview && self.computer.is_none() { panes.saved.preview } else { 0. };
        let estimate = f32::from(window.viewport_size().width) - panes.saved.sidebar - preview - 80. - 40. - 30. - git;
        // Once the row has been drawn its real width is known, less the parent-folder button.
        let measured = self.crumbs_width.get();
        let room = if measured > 0. { measured - 30. } else { estimate };
        let mut shown: Vec<usize> = (0..trail.len()).collect();
        let total = |shown: &[usize]| shown.iter().map(|&i| width_of(&trail[i].0)).sum::<f32>();
        let mut collapsed = false;
        while shown.len() > 2 && total(&shown) + if collapsed { width_of("…") } else { 0. } > room {
            shown.remove(1);
            collapsed = true;
        }
        for (n, &i) in shown.iter().enumerate() {
            if n > 0 {
                row = row.child(chevron());
            }
            if n == 1 && collapsed {
                // Clicking "…" falls through to the bar, which opens the path for editing.
                row = row.child(crumb(("ellipsis", 0), "…".into(), false)).child(chevron());
            }
            let (label, path) = trail[i].clone();
            let current = path == self.dir;
            let mut target = self.drop_target(crumb(("crumb", i), label, current), path.clone(), &theme, cx);
            // Home and the root stay where they are.
            if path.parent().is_some() && path != home {
                target = self.draggable_crumb(target, path.clone(), cx);
            }
            row = row.child(target.on_click(cx.listener(move |this, _, _, cx| {
                cx.stop_propagation();
                this.navigate(path.clone(), cx);
            })));
        }
        row
    }
}
