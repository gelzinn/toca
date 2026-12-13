//! Files dragged by their row, their tile or their preview onto a folder, in the list or the
//! address bar, to move them there, onto the sidebar's Bookmarks, or out of the window into
//! another app. Dragged from the list's empty space, the mouse draws a box that selects
//! instead.

use gpui::{ExternalDragPayload, FileDragPaths};

use super::*;
use crate::drag_icon;

/// What a drag from the list carries: the entry it started on, and with it the rest of the
/// selection when the entry is part of it, which is read where it's dropped; and the icon and
/// name its chip shows.
pub struct FileDrag {
    path: PathBuf,
    with_selection: bool,
    glyph: &'static str,
    label: SharedString,
}

/// What follows the pointer: the entry's name, or how many there are.
pub struct DragChip {
    glyph: &'static str,
    label: SharedString,
    /// Where the pointer was in what's dragged when the drag started. The chip is drawn where
    /// that started, so it's moved by this to sit by the pointer, wherever on a wide row the
    /// drag began.
    pointer: Point<Pixels>,
}

impl DragChip {
    pub fn new(glyph: &'static str, label: impl Into<SharedString>, pointer: Point<Pixels>) -> Self {
        Self { glyph, label: label.into(), pointer }
    }
}

impl Render for DragChip {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.global::<Theme>();
        let chip = div()
            .px_2()
            .py_1()
            .flex()
            .items_center()
            .gap_2()
            .bg(theme.surface)
            .border_1()
            .border_color(theme.border)
            .rounded(theme.small_radius())
            .shadow_md()
            .text_size(theme.text_size)
            .text_color(theme.fg)
            .font_family(theme.font.clone())
            .child(div().text_color(theme.accent).child(icons::glyph(self.glyph, theme.text_size, theme)))
            .child(self.label.clone());
        div().pl(self.pointer.x + px(12.)).pt(self.pointer.y + px(8.)).flex().child(chip)
    }
}

impl Browser {
    /// Makes `item`, the row or tile of entry `ix`, start a drag of what it stands for, and a
    /// folder's take files dropped on it.
    pub(super) fn draggable(
        &self,
        item: Stateful<Div>,
        ix: usize,
        entry: &Entry,
        theme: &Theme,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        let with_selection = self.chosen.len() > 1 && self.is_selected(ix);
        let (glyph, label): (_, SharedString) = if with_selection {
            (icons::FILE, format!("{} items", self.chosen.len()).into())
        } else {
            (icons::entry(entry, theme).0, entry.name.clone().into())
        };
        let drag = FileDrag { path: entry.path.clone(), with_selection, glyph, label };
        let started = cx.entity().downgrade();
        let item = item
            .on_drag(drag, move |drag, pointer, _, cx| {
                started.update(cx, |this, _| this.drag_started()).ok();
                cx.new(|_| DragChip::new(drag.glyph, drag.label.clone(), pointer))
            })
            .external_drag_payload(self.handed_out(cx));
        if entry.is_dir() { self.drop_target(item, entry.path.clone(), theme, cx) } else { item }
    }

    /// Makes `picture`, the preview's of `entry`, drag the file as its row does: onto a folder,
    /// or out of the window into another app.
    pub(super) fn draggable_preview(
        &self,
        picture: Stateful<Div>,
        entry: &Entry,
        glyph: &'static str,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        let drag =
            FileDrag { path: entry.path.clone(), with_selection: false, glyph, label: entry.name.clone().into() };
        picture
            .on_drag(drag, |drag, pointer, _, cx| cx.new(|_| DragChip::new(drag.glyph, drag.label.clone(), pointer)))
            .external_drag_payload(self.handed_out(cx))
    }

    /// Makes `target` take files dragged from the list into `dir`, outlined while they're over
    /// it: they move there, or with Ctrl held as they're let go, a copy of them goes. Not in a
    /// file chooser, which doesn't change files.
    pub(super) fn drop_target(
        &self,
        target: Stateful<Div>,
        dir: PathBuf,
        theme: &Theme,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        if self.picking.is_some() {
            return target;
        }
        let (this, into) = (cx.entity().downgrade(), dir.clone());
        let (fill, edge) = (theme.selection, theme.accent);
        target
            .can_drop(move |drag, _, cx| {
                let Some(drag) = drag.downcast_ref::<FileDrag>() else { return false };
                this.upgrade().is_some_and(|browser| browser.read(cx).takes(drag, &into))
            })
            .drag_over::<FileDrag>(move |style, _, _, _| style.bg(fill).border_color(edge))
            .on_drop(cx.listener(move |this, drag: &FileDrag, window, cx| {
                // The drop takes the button's release, so the list doesn't hear of it.
                this.band = None;
                this.crumb_press = None;
                let paths = this.dragged(drag);
                let mode = if window.modifiers().control { Mode::Copy } else { Mode::Move };
                this.transfer(mode, paths, dir.clone(), cx);
            }))
    }

    /// Makes `crumb`, the address bar's step for `path`, drag its folder as a row does. GPUI
    /// drops the click once a drag starts, so a drag let go where it began, the pointer having
    /// only trembled, is still the click that goes there.
    pub(super) fn draggable_crumb(&self, crumb: Stateful<Div>, path: PathBuf, cx: &Context<Self>) -> Stateful<Div> {
        let label: SharedString = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default().into();
        let (pressed, started) = (path.clone(), cx.entity().downgrade());
        crumb
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, event: &MouseDownEvent, _, _| {
                    this.crumb_press = Some((pressed.clone(), event.position, false));
                }),
            )
            .on_drag(
                FileDrag { path: path.clone(), with_selection: false, glyph: icons::FOLDER, label },
                move |drag, pointer, _, cx| {
                    started
                        .update(cx, |this, _| {
                            if let Some((_, _, dragged)) = this.crumb_press.as_mut() {
                                *dragged = true;
                            }
                        })
                        .ok();
                    cx.new(|_| DragChip::new(drag.glyph, drag.label.clone(), pointer))
                },
            )
            .external_drag_payload(self.handed_out(cx))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(move |this, event: &MouseUpEvent, _, cx| {
                    let Some((from, at, dragged)) = this.crumb_press.take() else { return };
                    let moved = event.position - at;
                    if dragged && from == path && f32::from(moved.x).hypot(f32::from(moved.y)) <= band::START {
                        this.navigate(path.clone(), cx);
                    }
                }),
            )
    }

    /// Whether what `drag` carries can go into `dir`: not into itself or a folder inside it,
    /// nor where it already is, nor out of or into the trash.
    fn takes(&self, drag: &FileDrag, dir: &Path) -> bool {
        let paths = self.dragged(drag);
        !paths.is_empty()
            && !trash::is_in_trash(dir)
            && paths.iter().all(|path| !dir.starts_with(path) && !trash::is_in_trash(path))
            && !paths.iter().all(|path| path.parent() == Some(dir))
    }

    /// What `drag`, from this tab's list, carries.
    pub fn dragged(&self, drag: &FileDrag) -> Vec<PathBuf> {
        if drag.with_selection { self.chosen.clone() } else { vec![drag.path.clone()] }
    }

    /// What a drag carried out of the window offers the app it's let go over: the files, as a
    /// list of their paths, which a browser uploads, an editor opens, another file manager
    /// copies. The files stay where they are; the app they go to does what it does with them.
    /// The button is let go over that app, so the list forgets the press it began with here.
    /// Its chip goes along beside the pointer.
    fn handed_out(
        &self,
        cx: &Context<Self>,
    ) -> impl Fn(&FileDrag, &mut Window, &mut App) -> Option<ExternalDragPayload> + 'static {
        let browser = cx.entity().downgrade();
        move |drag, window, cx| {
            let paths = browser
                .update(cx, |this, _| {
                    this.band = None;
                    this.crumb_press = None;
                    this.dragged(drag)
                })
                .ok()?;
            let files = paths.into_iter().map(|path| {
                let dir = path.is_dir();
                (path, dir)
            });
            drag_icon::hand_over(drag.glyph, &drag.label, window, cx);
            Some(ExternalDragPayload::Files(FileDragPaths::new(files)))
        }
    }
}
