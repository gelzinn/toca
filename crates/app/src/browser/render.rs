//! The view as a whole: the toolbar, the list or what stands in for it, the status bar, and
//! the keys and actions on it.

use super::*;

impl Browser {
    /// The open menu, over everything. The window draws it itself while the settings page is
    /// in place of this view, for the sidebar's menus.
    pub fn render_menu(&self) -> Option<AnyElement> {
        let menu = self.menu.as_ref()?;
        let anchored = anchored()
            .anchor(menu.corner)
            .position(menu.position)
            .snap_to_window_with_margin(px(8.))
            .child(menu.view.clone());
        Some(deferred(anchored).with_priority(1).into_any_element())
    }
}

impl Render for Browser {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.global::<Theme>().clone();
        if std::mem::take(&mut self.refocus_list) {
            self.restore_focus(window, cx);
        }
        if layout::saved(cx).sort != self.sorted_with && !self.loading {
            self.resort(cx);
        }
        if layout::saved(cx).hidden != self.show_hidden {
            self.apply_hidden(cx);
        }
        let view = self.view(cx);
        let zoom = layout::saved(cx).zoom as usize;
        let columns = match view {
            View::Grid if self.computer.is_some() => computer::tiles_per_row(self.list_width.get()),
            View::Grid => ((self.list_width.get() - 8.) / GRID_TILE[zoom]).floor().max(1.) as usize,
            _ => 1,
        };
        if columns != self.columns {
            self.columns = columns;
            if let Some(ix) = self.selected {
                self.scroll.scroll_to_item(ix / columns, ScrollStrategy::Nearest);
            }
        }
        let placeholder = |text: String, color| {
            div()
                .flex_1()
                .flex()
                .items_center()
                .justify_center()
                .text_center()
                .text_color(color)
                .child(text)
                .into_any_element()
        };
        let body = if let Some(computer) = &self.computer {
            self.render_computer(computer, cx)
        } else if let Some(search) = self.results() {
            if search.hits.is_empty() {
                let left_out = if self.show_hidden {
                    ""
                } else {
                    "\nHidden files and those git ignores are left out: Ctrl+H includes them"
                };
                let text = match search.running {
                    true => "Searching…".to_string(),
                    false => format!("Nothing matches{left_out}"),
                };
                placeholder(text, theme.muted)
            } else {
                let list = uniform_list(
                    "results",
                    search.hits.len(),
                    cx.processor(|this, range: Range<usize>, window, cx| this.render_rows(range, window, cx)),
                );
                self.list_space(list, cx)
            }
        } else if let Some(error) = &self.error {
            div()
                .flex_1()
                .flex()
                .items_center()
                .justify_center()
                .text_color(theme.error)
                .child(error.clone())
                .into_any_element()
        } else if self.visible.is_empty() && !self.loading {
            div()
                .flex_1()
                .flex()
                .items_center()
                .justify_center()
                .text_color(theme.muted)
                .child("This folder is empty")
                .into_any_element()
        } else {
            let count = self.visible.len();
            let list = match view {
                View::Details => uniform_list(
                    "entries",
                    count,
                    cx.processor(|this, range: Range<usize>, window, cx| this.render_rows(range, window, cx)),
                ),
                View::List => uniform_list(
                    "entries-list",
                    count,
                    cx.processor(|this, range: Range<usize>, window, cx| this.render_list_rows(range, window, cx)),
                ),
                View::Grid => uniform_list(
                    "entries-grid",
                    count.div_ceil(columns),
                    cx.processor(|this, range: Range<usize>, window, cx| this.render_grid_rows(range, window, cx)),
                ),
            };
            self.list_space(list, cx)
        };

        div()
            .key_context("Browser")
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::on_key_down))
            // A click anywhere but the name field ends renaming, keeping the new name: most of
            // the view takes no focus, so the field wouldn't notice otherwise.
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| {
                    if this.renaming.is_some() {
                        this.commit_rename(false, window, cx);
                    }
                    if this.location_edit.is_some() {
                        this.end_location_edit(window, cx);
                    }
                }),
            )
            .on_action(cx.listener(|this, _: &SelectNext, _, cx| this.step(this.columns.max(1) as isize, cx)))
            .on_action(cx.listener(|this, _: &ExtendNext, _, cx| this.extend(this.columns.max(1) as isize, cx)))
            .on_action(cx.listener(|this, _: &ExtendPrev, _, cx| this.extend(-(this.columns.max(1) as isize), cx)))
            .on_action(cx.listener(|this, _: &SelectAll, _, cx| this.choose_all(cx)))
            .on_action(cx.listener(|this, _: &CursorNext, _, cx| this.move_cursor(this.columns.max(1) as isize, cx)))
            .on_action(cx.listener(|this, _: &CursorPrev, _, cx| this.move_cursor(-(this.columns.max(1) as isize), cx)))
            .on_action(cx.listener(|this, _: &CursorLeft, _, cx| {
                if this.columns > 1 {
                    this.move_cursor(-1, cx)
                }
            }))
            .on_action(cx.listener(|this, _: &CursorRight, _, cx| {
                if this.columns > 1 {
                    this.move_cursor(1, cx)
                }
            }))
            .on_action(cx.listener(|this, _: &ToggleSelected, _, cx| this.toggle_cursor(cx)))
            .on_action(cx.listener(|this, _: &InvertSelection, _, cx| this.invert_selection(cx)))
            .on_action(cx.listener(|this, _: &Bookmark, _, cx| this.bookmark_selected(cx)))
            .on_action(cx.listener(|this, _: &ExtendFirst, _, cx| this.extend_to(0, cx)))
            .on_action(cx.listener(|this, _: &ExtendLast, _, cx| this.extend_to(usize::MAX, cx)))
            .on_action(cx.listener(|this, _: &ExtendLeft, _, cx| {
                if this.columns > 1 {
                    this.extend(-1, cx)
                }
            }))
            .on_action(cx.listener(|this, _: &ExtendRight, _, cx| {
                if this.columns > 1 {
                    this.extend(1, cx)
                }
            }))
            .on_action(cx.listener(|this, _: &SelectPrev, _, cx| this.step(-(this.columns.max(1) as isize), cx)))
            // Sideways only means something between the tiles of the grid.
            .on_action(cx.listener(|this, _: &SelectLeft, _, cx| {
                if this.columns > 1 {
                    this.step(-1, cx)
                }
            }))
            .on_action(cx.listener(|this, _: &SelectRight, _, cx| {
                if this.columns > 1 {
                    this.step(1, cx)
                }
            }))
            .on_action(cx.listener(|this, _: &PageDown, _, cx| this.step(this.page(cx), cx)))
            .on_action(cx.listener(|this, _: &PageUp, _, cx| this.step(-this.page(cx), cx)))
            .on_action(cx.listener(|this, _: &ViewList, _, cx| this.set_view(View::List, cx)))
            .on_action(cx.listener(|this, _: &ViewDetails, _, cx| this.set_view(View::Details, cx)))
            .on_action(cx.listener(|this, _: &ViewGrid, _, cx| this.set_view(View::Grid, cx)))
            .on_action(cx.listener(|this, _: &ZoomIn, _, cx| this.zoom(1, cx)))
            .on_action(cx.listener(|this, _: &ZoomOut, _, cx| this.zoom(-1, cx)))
            .on_action(cx.listener(|this, _: &ZoomReset, _, cx| this.zoom(0, cx)))
            .on_action(cx.listener(|this, _: &SelectFirst, _, cx| this.select(0, cx)))
            .on_action(cx.listener(|this, _: &SelectLast, _, cx| this.select(usize::MAX, cx)))
            .on_action(cx.listener(|this, _: &Open, _, cx| this.open_selected(cx)))
            .on_action(cx.listener(|this, _: &OpenInNewTab, _, cx| {
                // The chooser has no tabs: there, Ctrl+Enter finishes it, which the window does.
                if this.picking.is_some() {
                    cx.propagate();
                } else {
                    this.open_selected_in_new_tab(cx);
                }
            }))
            .on_action(cx.listener(|this, _: &GoParent, _, cx| this.go_parent(cx)))
            .on_action(cx.listener(|this, _: &GoBack, _, cx| this.go_history(true, cx)))
            // With nowhere further to go, the window may have a settings page to open again.
            .on_action(cx.listener(|this, _: &GoForward, _, cx| match this.forward.is_empty() {
                true => cx.propagate(),
                false => this.go_history(false, cx),
            }))
            .on_action(cx.listener(|this, _: &GoHome, _, cx| this.navigate(places::home(), cx)))
            .on_action(cx.listener(
                |this, _: &Reload, _, cx| {
                    if this.computer.is_some() { this.load_drives(cx) } else { this.reload(cx) }
                },
            ))
            .on_action(cx.listener(|this, _: &ToggleHidden, _, cx| this.toggle_hidden(cx)))
            .on_action(cx.listener(|this, _: &OpenTerminal, _, cx| this.open_terminal(this.dir.clone(), cx)))
            .on_action(cx.listener(|this, _: &OpenInEditor, _, cx| this.open_in_editor(cx)))
            .on_action(cx.listener(|this, _: &OpenMenu, window, cx| this.open_menu_from_keys(window, cx)))
            .on_action(cx.listener(|this, _: &OpenFilterMenu, window, cx| {
                this.open_menu_by_key("filter", Self::open_filter_menu, window, cx)
            }))
            .on_action(cx.listener(|this, _: &OpenSortMenu, window, cx| {
                this.open_menu_by_key("sort", Self::open_sort_menu, window, cx)
            }))
            .on_action(cx.listener(|this, _: &OpenViewOptions, window, cx| {
                this.open_menu_by_key("options", Self::open_options_menu, window, cx)
            }))
            .on_action(cx.listener(|this, _: &ShowProperties, window, cx| this.show_properties(true, window, cx)))
            .on_action(cx.listener(|this, _: &MoveToTrash, window, cx| this.delete_selected(false, window, cx)))
            .on_action(cx.listener(|this, _: &DeleteForever, window, cx| this.delete_selected(true, window, cx)))
            .on_action(cx.listener(|this, _: &Rename, window, cx| {
                // A name is for one file: with several selected, there's no telling which.
                if let [path] = this.selected_paths().as_slice() {
                    this.start_rename(path.clone(), window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &CutFiles, _, cx| {
                let paths = this.selected_paths();
                this.put_on_clipboard(Mode::Move, paths, cx);
            }))
            .on_action(cx.listener(|this, _: &CopyFiles, _, cx| {
                let paths = this.selected_paths();
                this.put_on_clipboard(Mode::Copy, paths, cx);
            }))
            .on_action(cx.listener(|this, _: &PasteFiles, _, cx| {
                if let Some(dir) = this.paste_target(cx) {
                    this.paste_into(dir, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &Undo, _, cx| this.undo(cx)))
            .on_action(cx.listener(|this, _: &NewFolder, window, cx| this.new_folder(window, cx)))
            .on_action(cx.listener(|this, _: &EditLocation, window, cx| this.edit_location(window, cx)))
            .on_action(cx.listener(|this, _: &CopyPath, _, cx| this.copy_paths(cx)))
            .on_action(cx.listener(|this, _: &Find, window, cx| this.open_search(window, cx)))
            .on_action(cx.listener(|this, _: &CloseSearch, _, cx| {
                if this.search.is_some() {
                    this.close_search(cx);
                } else if this.picking.is_none() && !this.chosen.is_empty() {
                    this.deselect(cx);
                } else if this.picking.is_some() {
                    // Escape in the chooser closes it, which the window around the view does.
                    cx.propagate();
                } else {
                    this.stop_job(cx);
                }
            }))
            .on_action(cx.listener(|this, _: &Reveal, _, cx| this.reveal_selected(cx)))
            .on_action(cx.listener(|this, _: &TogglePreview, _, cx| this.toggle_preview(cx)))
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .child(self.render_toolbar(window, cx))
            .child(
                div().flex_1().min_h_0().flex().child(
                    div()
                        .relative()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .on_mouse_down(
                            MouseButton::Right,
                            cx.listener(|this, event: &MouseDownEvent, window, cx| {
                                this.deselect(cx);
                                if this.computer.is_none() {
                                    this.open_menu(event.position, false, window, cx);
                                } else {
                                    this.open_drives_view_menu(event.position, window, cx);
                                }
                            }),
                        )
                        .when(self.computer.is_none() && view != View::Grid, |this| {
                            let icon = match view {
                                View::List => LIST_ICON[zoom],
                                _ => 20.,
                            };
                            this.child(self.render_header(icon, cx))
                        })
                        .child(body)
                        .child({
                            // The grid fits as many tiles in a row as the list's width holds.
                            let (measured, this) = (self.list_width.clone(), cx.entity().downgrade());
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
                            .inset_0()
                        }),
                ),
            )
            .child(self.render_status(cx))
            .children(self.render_menu())
            .children(self.render_question(cx))
            .children(self.render_password(cx))
            .children(self.render_properties(cx))
    }
}
