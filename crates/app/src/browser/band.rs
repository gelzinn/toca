//! Dragging over the list with the mouse draws a box, and what it touches is selected; with Ctrl
//! held, it adds to what was selected before. Past the top or the bottom of the list, the list
//! scrolls, faster the further the pointer is.

use std::time::Duration;

use gpui::{DragMoveEvent, Empty, Point, point};

use super::*;

/// What the list drags while a box is drawn: there's nothing to drop anywhere.
pub(super) struct BandDrag;

/// What follows the pointer while the box is drawn: the box itself is drawn in the list.
pub(super) struct Unseen;

impl Render for Unseen {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        Empty
    }
}

/// How far the pointer moves before a press becomes a box or a drag rather than a click.
pub(super) const START: f32 = 6.;
/// The list's own padding on the left, where the first column of tiles starts.
const PAD: f32 = 4.;

/// A box being drawn, its corners in the list's content, which scrolls under it.
pub(super) struct Band {
    from: Point<Pixels>,
    to: Point<Pixels>,
    /// Where the pointer is in the window, for the list to keep scrolling while it's held still.
    pointer: Point<Pixels>,
    /// Where in the window the button went down.
    pressed: Point<Pixels>,
    /// Whether a drag started from the press: of the box, or of the entry pressed on.
    strayed: bool,
    /// What stays selected whatever the box touches: what was, with Ctrl.
    kept: Vec<PathBuf>,
    /// Whether the list selects several, so a box can be drawn at all.
    many: bool,
    pub(super) drawing: bool,
    scrolling: Option<Task<()>>,
}

impl Browser {
    /// The list as it scrolls: where the window point `at` is in its content.
    fn in_content(&self, at: Point<Pixels>) -> Point<Pixels> {
        let scroll = self.scroll.0.borrow();
        let (bounds, offset) = (scroll.base_handle.bounds(), scroll.base_handle.offset());
        point(at.x - bounds.left() - px(PAD), at.y - bounds.top() - offset.y)
    }

    /// The mouse pressed on the list: a box may start here.
    pub(super) fn press_band(&mut self, event: &MouseDownEvent) {
        self.crumb_press = None;
        let from = self.in_content(event.position);
        let many = self.picks_many();
        self.band = Some(Band {
            from,
            to: from,
            pointer: event.position,
            pressed: event.position,
            strayed: false,
            kept: if many && event.modifiers.control { self.selected_paths() } else { Vec::new() },
            many,
            drawing: false,
            scrolling: None,
        });
    }

    /// A drag started from the press, of the box or of an entry: the click the press would
    /// have been is left to the release.
    pub(super) fn drag_started(&mut self) {
        if let Some(band) = self.band.as_mut() {
            band.strayed = true;
        }
    }

    pub(super) fn drag_band(&mut self, event: &DragMoveEvent<BandDrag>, cx: &mut Context<Self>) {
        let to = self.in_content(event.event.position);
        let Some(band) = self.band.as_mut() else { return };
        band.pointer = event.event.position;
        band.to = to;
        if !band.many {
            return;
        }
        if !band.drawing {
            let moved = band.to - band.from;
            if f32::from(moved.x).hypot(f32::from(moved.y)) < START {
                return;
            }
            band.drawing = true;
        }
        self.apply_band(cx);
        self.keep_scrolling(cx);
    }

    /// The button let go: the box goes, and what it selected stays selected. A drag started
    /// from the list, by the box or by an entry, takes the click the press would have been, as
    /// one starts once the pointer moves two pixels: let go near where it went down, the press
    /// was that click, on the entry there or on the empty space.
    pub(super) fn release_band(&mut self, event: &MouseUpEvent, window: &mut Window, cx: &mut Context<Self>) {
        let Some(band) = self.band.take() else { return };
        if band.drawing {
            return cx.notify();
        }
        let moved = event.position - band.pressed;
        if !band.strayed || f32::from(moved.x).hypot(f32::from(moved.y)) > START {
            return;
        }
        match self.row_at(band.from) {
            Some(ix) => self.click_entry(ix, event.modifiers, event.click_count, window, cx),
            None => self.deselect(cx),
        }
    }

    /// Whether a box is being drawn, which the click ending it doesn't undo.
    pub(super) fn drawing_band(&self) -> bool {
        self.band.as_ref().is_some_and(|band| band.drawing)
    }

    /// Selects what the box touches, with what's kept, and puts the cursor on the row under the
    /// pointer, without scrolling to it.
    fn apply_band(&mut self, cx: &mut Context<Self>) {
        let Some(band) = self.band.as_ref() else { return };
        let Some(height) = self.line_height() else { return };
        let (from, to) = (band.from, band.to);
        let (left, right) = (f32::from(from.x.min(to.x)), f32::from(from.x.max(to.x)));
        let (top, bottom) = (f32::from(from.y.min(to.y)).max(0.), f32::from(from.y.max(to.y)).max(0.));
        let columns = self.columns.max(1);
        let count = self.row_count();
        let tile = ((self.list_width.get() - 2. * PAD) / columns as f32).floor().max(1.);
        // A row of tiles is taller than its tiles by the space under them.
        let tile_height = if columns > 1 { height - 4. } else { height };
        let mut touched = Vec::new();
        for line in (top / height) as usize..=(bottom / height) as usize {
            let line_top = line as f32 * height;
            if bottom < line_top || top > line_top + tile_height {
                continue;
            }
            for column in 0..columns {
                let ix = line * columns + column;
                if ix >= count {
                    break;
                }
                let tile_left = column as f32 * tile;
                if columns > 1 && (right < tile_left || left > tile_left + tile) {
                    continue;
                }
                touched.push(ix);
            }
        }
        let mut chosen = band.kept.clone();
        for &ix in &touched {
            if let Some(entry) = self.row_entry(ix).filter(|e| self.choosable(e))
                && !chosen.contains(&entry.path)
            {
                chosen.push(entry.path.clone());
            }
        }
        let start = self.row_at(from);
        let under = self.row_at(to).filter(|ix| touched.contains(ix)).or(touched.last().copied());
        if chosen.is_empty() {
            self.deselect(cx);
            return;
        }
        self.chosen = chosen;
        if let Some(entry) = start.and_then(|ix| self.row_entry(ix)) {
            self.anchor = Some(entry.path.clone());
        }
        if let Some(ix) = under {
            self.put_cursor(ix, cx);
        }
        cx.notify();
    }

    /// How tall each line of the list is, a row or a row of tiles: the list keeps the height of
    /// all of them together.
    fn line_height(&self) -> Option<f32> {
        let lines = self.row_count().div_ceil(self.columns.max(1));
        let contents = self.scroll.0.borrow().last_item_size?.contents;
        (lines > 0).then(|| f32::from(contents.height) / lines as f32).filter(|h| *h > 0.)
    }

    /// The row whose space is at `at` in the content, if one is.
    fn row_at(&self, at: Point<Pixels>) -> Option<usize> {
        let height = self.line_height()?;
        let (x, y) = (f32::from(at.x), f32::from(at.y));
        if y < 0. {
            return None;
        }
        let columns = self.columns.max(1);
        let column = if columns > 1 {
            let tile = ((self.list_width.get() - 2. * PAD) / columns as f32).floor().max(1.);
            (x.max(0.) / tile) as usize
        } else {
            0
        };
        let ix = (y / height) as usize * columns + column.min(columns - 1);
        (ix < self.row_count()).then_some(ix)
    }

    /// Past the top or the bottom of the list, it scrolls on its own while the box is drawn, a
    /// step every frame, longer the further out the pointer is.
    fn keep_scrolling(&mut self, cx: &mut Context<Self>) {
        let Some(band) = self.band.as_mut() else { return };
        if band.scrolling.is_some() {
            return;
        }
        band.scrolling = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_millis(16)).await;
                let going = this
                    .update(cx, |this, cx| {
                        let Some(band) = this.band.as_ref().filter(|band| band.drawing) else { return false };
                        let pointer = band.pointer;
                        let handle = this.scroll.0.borrow().base_handle.clone();
                        let bounds = handle.bounds();
                        let past = if pointer.y < bounds.top() {
                            f32::from(pointer.y - bounds.top())
                        } else if pointer.y > bounds.bottom() {
                            f32::from(pointer.y - bounds.bottom())
                        } else {
                            0.
                        };
                        if past == 0. {
                            if let Some(band) = this.band.as_mut() {
                                band.scrolling = None;
                            }
                            return false;
                        }
                        let step = (past.abs() / 3.).clamp(2., 40.) * past.signum();
                        let offset = handle.offset();
                        let lowest = -f32::from(handle.max_offset().y);
                        let y = (f32::from(offset.y) - step).clamp(lowest, 0.);
                        handle.set_offset(point(offset.x, px(y)));
                        let to = this.in_content(pointer);
                        if let Some(band) = this.band.as_mut() {
                            band.to = to;
                        }
                        this.apply_band(cx);
                        true
                    })
                    .unwrap_or(false);
                if !going {
                    break;
                }
            }
        }));
    }

    /// The box over the list, where it's drawn in the list's own space.
    pub(super) fn render_band(&self, theme: &Theme) -> Option<Div> {
        let band = self.band.as_ref().filter(|band| band.drawing)?;
        let offset = self.scroll.0.borrow().base_handle.offset();
        let (from, to) = (band.from, band.to);
        let left = from.x.min(to.x) + px(PAD);
        let top = from.y.min(to.y) + offset.y;
        Some(
            div()
                .absolute()
                .left(left)
                .top(top)
                .w((from.x - to.x).abs())
                .h((from.y - to.y).abs())
                .bg(theme.accent.opacity(0.12))
                .border_1()
                .border_color(theme.accent.opacity(0.6))
                .rounded(theme.small_radius()),
        )
    }
}
