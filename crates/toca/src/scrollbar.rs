//! A scrollbar over the right edge of a list, the way the web and Zed draw one: out of sight
//! until the list moves or the pointer comes to the edge, then a thumb to drag, or a track to
//! click, to reach any point of the list at once.

use std::{
    cell::RefCell,
    rc::Rc,
    time::{Duration, Instant},
};

use gpui::{
    App, BorderStyle, Bounds, CursorStyle, DispatchPhase, EntityId, Hitbox, HitboxBehavior, Hsla, IntoElement,
    MouseButton, MouseDownEvent, MouseExitEvent, MouseMoveEvent, MouseUpEvent, Pixels, ScrollHandle, Styled, Window,
    canvas, point, px, quad, size, transparent_black,
};

/// How long the thumb stays once the list stops moving, and how long it then takes to fade.
const SHOWN: Duration = Duration::from_millis(1200);
const FADE: Duration = Duration::from_millis(250);
/// The strip along the edge that answers the pointer, wider than the thumb so it's easy to take.
const STRIP: f32 = 14.;
/// The thumb at rest, and under the pointer or held.
const THIN: f32 = 6.;
const WIDE: f32 = 9.;
/// From the thumb to the edge, and to the ends of the track.
const MARGIN: f32 = 3.;
/// However long the list, the thumb stays this tall to be easy to take.
const SHORTEST: f32 = 28.;

#[derive(Default)]
struct State {
    /// Where the list was last frame and how far it could go, to tell a scroll, which moves it
    /// with the same length, from a new listing, which changes the length.
    seen: Option<(Pixels, Pixels)>,
    moved: Option<Instant>,
    /// Where on the thumb the pointer took hold, while it's dragged.
    grab: Option<Pixels>,
    hovered: bool,
    /// The pointer left the window, where its last position still reads as over the edge.
    outside: bool,
    /// When the redraw asked for comes, to ask for one at a time while the list keeps moving.
    wake: Option<Instant>,
}

/// What a scrollbar keeps between frames. Clones share it.
#[derive(Clone, Default)]
pub struct Scrollbar(Rc<RefCell<State>>);

#[derive(Clone, Copy)]
struct Geometry {
    track: Bounds<Pixels>,
    thumb: Bounds<Pixels>,
    /// How far the thumb's top can travel, and the list with it.
    travel: Pixels,
    max: Pixels,
}

impl Scrollbar {
    /// The scrollbar for the list `handle` scrolls. It goes last in a `relative` container
    /// around the list, so it's drawn over the list and reads where the list is once laid out:
    /// a scroll from the keyboard or a search shows as well as one from the wheel.
    pub fn render(&self, handle: &ScrollHandle, color: Hsla) -> impl IntoElement {
        let (state, list) = (self.0.clone(), handle.clone());
        let (painting, scrolled) = (self.0.clone(), handle.clone());
        canvas(
            move |bounds, window, _| {
                let geometry = geometry(bounds, &list);
                let mut state = state.borrow_mut();
                let now = (list.offset().y, list.max_offset().y);
                if state.seen.is_some_and(|(offset, max)| max == now.1 && offset != now.0) {
                    state.moved = Some(Instant::now());
                }
                state.seen = Some(now);
                state.hovered = !state.outside && bounds.contains(&window.mouse_position());
                let Some(geometry) = geometry else {
                    state.grab = None;
                    return None;
                };
                let shown =
                    state.grab.is_some() || state.hovered || state.moved.is_some_and(|at| at.elapsed() < SHOWN + FADE);
                // Shown, it takes the pointer from the rows beneath, but the wheel still scrolls.
                let behavior = if shown { HitboxBehavior::BlockMouseExceptScroll } else { HitboxBehavior::Normal };
                Some((geometry, window.insert_hitbox(bounds, behavior)))
            },
            move |bounds, prepared, window, cx| {
                if let Some((geometry, hitbox)) = prepared {
                    paint(&painting, &scrolled, bounds, geometry, hitbox, color, window, cx);
                }
            },
        )
        .absolute()
        .top_0()
        .right_0()
        .bottom_0()
        .w(px(STRIP))
    }
}

/// Where the thumb is: as long against the track as the part of the list in sight is against
/// the whole list, and as far down it as the list is scrolled. `None` when the list fits.
fn geometry(bounds: Bounds<Pixels>, list: &ScrollHandle) -> Option<Geometry> {
    let max = list.max_offset().y;
    let seen = list.bounds().size.height;
    if max < px(1.) || seen <= px(0.) {
        return None;
    }
    let track = Bounds::new(
        point(bounds.origin.x, bounds.origin.y + px(MARGIN)),
        size(bounds.size.width, (bounds.size.height - px(2. * MARGIN)).max(px(0.))),
    );
    let length = (track.size.height * (seen / (seen + max))).max(px(SHORTEST)).min(track.size.height);
    let travel = track.size.height - length;
    let progress = (-list.offset().y / max).clamp(0., 1.);
    let thumb = Bounds::new(point(track.origin.x, track.origin.y + travel * progress), size(track.size.width, length));
    Some(Geometry { track, thumb, travel, max })
}

/// Scrolls the list so the thumb's top is at `top`.
fn scroll_to(list: &ScrollHandle, geometry: Geometry, top: Pixels) {
    let progress =
        if geometry.travel > px(0.) { ((top - geometry.track.origin.y) / geometry.travel).clamp(0., 1.) } else { 0. };
    list.set_offset(point(list.offset().x, -(geometry.max * progress)));
}

#[allow(clippy::too_many_arguments)]
fn paint(
    state: &Rc<RefCell<State>>,
    list: &ScrollHandle,
    bounds: Bounds<Pixels>,
    geometry: Geometry,
    hitbox: Hitbox,
    color: Hsla,
    window: &mut Window,
    cx: &mut App,
) {
    let view = window.current_view();
    let (opacity, held, dragged) = {
        let mut state = state.borrow_mut();
        let held = state.grab.is_some() || state.hovered;
        let opacity = if held { 1. } else { visibility(&mut state, view, window, cx) };
        (opacity, held, state.grab.is_some())
    };
    if opacity > 0. {
        let tint = |alpha: f32| Hsla { a: color.a * alpha * opacity, ..color };
        if held {
            window.paint_quad(quad(
                geometry.track,
                px(WIDE / 2.),
                tint(0.08),
                px(0.),
                transparent_black(),
                BorderStyle::default(),
            ));
        }
        let width = if held { WIDE } else { THIN };
        let thumb = Bounds::new(
            point(bounds.origin.x + bounds.size.width - px(MARGIN + width), geometry.thumb.origin.y),
            size(px(width), geometry.thumb.size.height),
        );
        let alpha = if dragged {
            0.85
        } else if held {
            0.7
        } else {
            0.5
        };
        window.paint_quad(quad(
            thumb,
            px(width / 2.),
            tint(alpha),
            px(0.),
            transparent_black(),
            BorderStyle::default(),
        ));
        window.set_cursor_style(CursorStyle::Arrow, &hitbox);
    }

    window.on_mouse_event({
        let (state, list, hitbox) = (state.clone(), list.clone(), hitbox.clone());
        move |event: &MouseDownEvent, phase, window, cx| {
            if phase != DispatchPhase::Bubble || event.button != MouseButton::Left || !hitbox.is_hovered(window) {
                return;
            }
            // Taken anywhere on the thumb, it keeps that hold; a click on the track brings the
            // thumb's middle there, ready to drag on.
            let thumb = geometry.thumb;
            let y = event.position.y;
            let grab = if y >= thumb.top() && y <= thumb.bottom() { y - thumb.top() } else { thumb.size.height / 2. };
            state.borrow_mut().grab = Some(grab);
            scroll_to(&list, geometry, y - grab);
            cx.stop_propagation();
            cx.notify(view);
        }
    });
    window.on_mouse_event({
        let (state, list) = (state.clone(), list.clone());
        move |event: &MouseMoveEvent, phase, _, cx| {
            if phase != DispatchPhase::Bubble {
                return;
            }
            let mut held = state.borrow_mut();
            held.outside = false;
            if let Some(grab) = held.grab {
                if event.pressed_button != Some(MouseButton::Left) {
                    // Let go outside the window, where the release never came.
                    held.grab = None;
                } else {
                    drop(held);
                    scroll_to(&list, geometry, event.position.y - grab);
                    cx.stop_propagation();
                }
                cx.notify(view);
                return;
            }
            // Coming to the edge shows the scrollbar, and leaving lets it fade.
            if bounds.contains(&event.position) != held.hovered {
                cx.notify(view);
            }
        }
    });
    window.on_mouse_event({
        let state = state.clone();
        move |_: &MouseExitEvent, phase, _, cx| {
            if phase == DispatchPhase::Bubble {
                state.borrow_mut().outside = true;
                cx.notify(view);
            }
        }
    });
    window.on_mouse_event({
        let state = state.clone();
        move |event: &MouseUpEvent, phase, _, cx| {
            if phase == DispatchPhase::Bubble
                && event.button == MouseButton::Left
                && state.borrow_mut().grab.take().is_some()
            {
                cx.stop_propagation();
                cx.notify(view);
            }
        }
    });
}

/// How visible the thumb is after the list last moved: whole for a while, then fading. Asks
/// for the redraws that fade it: one when the fade is due, then a frame at a time.
fn visibility(state: &mut State, view: EntityId, window: &mut Window, cx: &mut App) -> f32 {
    let Some(moved) = state.moved else { return 0. };
    let now = Instant::now();
    let fade = moved + SHOWN;
    if now < fade {
        // A redraw comes when the fade is due; if the list moved again meanwhile, that one
        // asks for the next.
        if state.wake.is_none_or(|wake| wake <= now) {
            state.wake = Some(fade);
            let wait = fade - now;
            window
                .spawn(cx, async move |cx| {
                    cx.background_executor().timer(wait).await;
                    cx.update(|_, cx| cx.notify(view)).ok();
                })
                .detach();
        }
        return 1.;
    }
    let faded = (now - fade).as_secs_f32() / FADE.as_secs_f32();
    if faded >= 1. {
        state.moved = None;
        return 0.;
    }
    window.request_animation_frame();
    1. - faded
}
