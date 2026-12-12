//! The stack at the foot of the sidebar, beside the gear: what's going on in the background,
//! each a card saying how far it's got. The latest is in front; the pointer over the stack
//! spreads the cards out, one above the other, to show them all.

use std::time::Duration;

use gpui::{
    Animation, AnimationExt, AnyElement, Context, ElementId, SharedString, div, ease_in_out, ease_out_quint,
    prelude::*, px, relative,
};

use super::Workspace;
use crate::{
    activity::{self, Shown},
    icons,
    theme::Theme,
};

/// A card's height, the row's beside the gear, and the room between cards spread out.
const CARD: f32 = 28.;
const GAP: f32 = 4.;
/// How much of each card behind shows above the one in front, and how far in from its sides.
const PEEK: f32 = 3.;
const INSET: f32 = 5.;
/// The cards behind the front one that show while the stack is closed.
const BEHIND: usize = 2;
const SPREAD: Duration = Duration::from_millis(200);

/// Where a card is drawn, from the foot of the stack: how high, how far in from the sides, and
/// how much of it shows.
#[derive(Clone, Copy)]
struct Place {
    bottom: f32,
    inset: f32,
    opacity: f32,
}

impl Place {
    fn of(at: usize, open: bool) -> Self {
        if open {
            return Self { bottom: at as f32 * (CARD + GAP), inset: 0., opacity: 1. };
        }
        // Those further back than the few that show are tucked in behind the last of them.
        let shown = at.min(BEHIND) as f32;
        let opacity = if at > BEHIND { 0. } else { 1. - 0.3 * shown };
        Self { bottom: shown * PEEK, inset: shown * INSET, opacity }
    }

    fn toward(self, to: Place, delta: f32) -> Place {
        let mix = |from: f32, to: f32| from + (to - from) * delta;
        Place {
            bottom: mix(self.bottom, to.bottom),
            inset: mix(self.inset, to.inset),
            opacity: mix(self.opacity, to.opacity),
        }
    }
}

impl Workspace {
    /// The stack of what's going on, filling the row beside the gear; nothing when nothing is.
    pub(super) fn render_activities(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.global::<Theme>().clone();
        let shown = activity::shown(cx);
        let area = div().flex_1().min_w_0().h(px(CARD)).relative();
        if shown.is_empty() {
            return area.into_any_element();
        }
        let open = self.activities_open;
        let count = shown.len();
        // The stack takes the pointer over all of it, spread out too, so going up to a card
        // further up doesn't close it.
        let height =
            if open { count as f32 * (CARD + GAP) - GAP } else { CARD + PEEK * (count.min(BEHIND + 1) - 1) as f32 };
        let cards: Vec<AnyElement> =
            shown.into_iter().enumerate().rev().map(|(at, item)| card(at, item, open, &theme)).collect();
        area.child(
            div()
                .id("activities")
                .absolute()
                .left_0()
                .right_0()
                .bottom_0()
                .h(px(height))
                .occlude()
                .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                    if this.activities_open != *hovered {
                        this.activities_open = *hovered;
                        cx.notify();
                    }
                }))
                .children(cards),
        )
        .into_any_element()
    }
}

/// One thing going on: what it is, how far it's got, and a way to stop it, spread out, for
/// those that can be stopped.
fn card(at: usize, item: Shown, open: bool, theme: &Theme) -> AnyElement {
    let (from, to) = (Place::of(at, !open), Place::of(at, open));
    let key = SharedString::from(item.key.clone());
    let stop = item.stop.clone().filter(|_| open);
    let label =
        div().min_w_0().truncate().text_size(px(11.)).line_height(px(13.)).text_color(theme.fg).child(item.label);
    let fill = match item.part {
        Some(part) => div().h_full().w(relative(part)).bg(theme.accent).into_any_element(),
        // Nothing to count it by: a short bar runs along, as the status bar's does.
        None => {
            let run = Animation::new(Duration::from_millis(1100)).repeat().with_easing(ease_in_out);
            div()
                .absolute()
                .top_0()
                .h_full()
                .w(relative(0.3))
                .bg(theme.accent)
                .with_animation(ElementId::Name(format!("sweep-{key}").into()), run, |bar, done| {
                    bar.left(relative(-0.3 + 1.3 * done))
                })
                .into_any_element()
        }
    };
    let track = div().relative().flex_1().h(px(2.)).rounded_full().bg(theme.border).overflow_hidden().child(fill);
    let progress = div()
        .flex()
        .items_center()
        .gap_1p5()
        .h(px(11.))
        .child(track)
        .children(item.detail.map(|detail| {
            div().flex_shrink_0().text_size(px(10.)).line_height(px(11.)).text_color(theme.muted).child(detail)
        }))
        .children(stop.map(|stop| {
            let (muted, fg, hover) = (theme.muted, theme.fg, theme.hover);
            div()
                .id(ElementId::Name(format!("stop-{key}").into()))
                .flex_shrink_0()
                .size(px(12.))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(3.))
                .text_color(muted)
                .cursor_pointer()
                .hover(move |style| style.bg(hover).text_color(fg))
                .on_click(move |_, _, cx| stop(cx))
                .child(icons::glyph(icons::CLOSE, px(8.), theme))
        }));
    let spread = Animation::new(SPREAD).with_easing(ease_out_quint());
    div()
        .id(ElementId::Name(format!("activity-{key}").into()))
        .absolute()
        .h(px(CARD))
        .px_2()
        .flex()
        .flex_col()
        .justify_center()
        .gap(px(2.))
        .rounded(theme.small_radius())
        .border_1()
        .border_color(theme.border)
        .bg(theme.bg)
        .child(label)
        .child(progress)
        .with_animation(ElementId::Name(format!("place-{key}-{open}").into()), spread, move |card, delta| {
            let place = from.toward(to, delta);
            card.bottom(px(place.bottom)).left(px(place.inset)).right(px(place.inset)).opacity(place.opacity)
        })
        .into_any_element()
}
