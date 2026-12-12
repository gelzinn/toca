//! What's going on in the background, wherever it runs, for the stack at the foot of the
//! sidebar: copies and moves, downloads, folders kept in cloud accounts being sent, deletions.
//! Each publishes how far it's got here and takes itself off once it's done.

use std::{
    collections::VecDeque,
    rc::Rc,
    time::{Duration, Instant},
};

use gpui::{App, BorrowAppContext, Global};
use toca_core::fmt;

/// How far back the rate a time left is worked out from goes: recent enough to follow a copy
/// that speeds up or slows down, long enough not to jump with each file.
const WINDOW: Duration = Duration::from_secs(20);

/// A time left worked out from the rate is shown only once there's this much to go on.
const SETTLED: Duration = Duration::from_secs(5);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Unit {
    Bytes,
    Items,
}

/// One thing going on, as its owner says.
#[derive(Clone)]
pub struct Activity {
    pub label: String,
    /// How much is done, and of how much: a total of 0 when that isn't known.
    pub done: u64,
    pub total: u64,
    pub unit: Unit,
    /// What it's doing when that isn't the work counted, such as counting what's to go.
    pub stage: Option<String>,
    /// About how many seconds are left, when the work itself says, as rclone does.
    pub eta: Option<u64>,
    /// Stops it, for those that can be.
    pub stop: Option<Rc<dyn Fn(&mut App)>>,
}

impl Activity {
    pub fn new(label: impl Into<String>) -> Self {
        Self { label: label.into(), done: 0, total: 0, unit: Unit::Bytes, stage: None, eta: None, stop: None }
    }
}

struct Going {
    key: String,
    activity: Activity,
    started: Instant,
    /// What was done when, over the last [`WINDOW`], for the rate.
    seen: VecDeque<(Instant, u64)>,
}

impl Going {
    /// Seconds left, as the work says or from the rate over the last while.
    fn left(&self, now: Instant) -> Option<u64> {
        let activity = &self.activity;
        if activity.total == 0 || activity.stage.is_some() {
            return None;
        }
        if activity.eta.is_some() {
            return activity.eta;
        }
        let (&(first_at, first), &(last_at, last)) = (self.seen.front()?, self.seen.back()?);
        let span = last_at.duration_since(first_at).as_secs_f64();
        if now.duration_since(self.started) < SETTLED || span < 1. || last <= first {
            return None;
        }
        let rate = (last - first) as f64 / span;
        Some((activity.total.saturating_sub(activity.done) as f64 / rate).ceil() as u64)
    }
}

/// What the sidebar draws of one thing going on.
#[derive(Clone)]
pub struct Shown {
    pub key: String,
    /// What it is, and what it's doing when that isn't the work counted.
    pub label: String,
    /// How far it's got, when that's known.
    pub part: Option<f32>,
    /// The time left, "3 min", or how far it's got until that's known, "42%", or how much has
    /// come when there's no knowing of how much.
    pub detail: Option<String>,
    pub stop: Option<Rc<dyn Fn(&mut App)>>,
}

#[derive(Default)]
pub struct Activities {
    going: Vec<Going>,
}

impl Global for Activities {}

pub fn init(cx: &mut App) {
    cx.set_global(Activities::default());
}

/// Says how far `key` has got, putting it on the stack the first time.
pub fn set(key: &str, activity: Activity, cx: &mut App) {
    let now = Instant::now();
    cx.update_global::<Activities, _>(|activities, _| {
        let at = match activities.going.iter().position(|going| going.key == key) {
            Some(at) => at,
            None => {
                activities.going.push(Going {
                    key: key.to_string(),
                    activity: activity.clone(),
                    started: now,
                    seen: VecDeque::new(),
                });
                activities.going.len() - 1
            }
        };
        let going = &mut activities.going[at];
        // A new stage or a new total starts the rate over.
        if going.activity.total != activity.total || going.activity.stage != activity.stage {
            going.seen.clear();
        }
        if going.seen.back().is_none_or(|&(_, done)| done != activity.done) {
            going.seen.push_back((now, activity.done));
        }
        while going.seen.len() > 2 && going.seen.front().is_some_and(|&(at, _)| now.duration_since(at) > WINDOW) {
            going.seen.pop_front();
        }
        going.activity = activity;
    });
}

/// Takes `key` off the stack: it's done.
pub fn end(key: &str, cx: &mut App) {
    if cx.global::<Activities>().going.iter().any(|going| going.key == key) {
        cx.update_global::<Activities, _>(|activities, _| activities.going.retain(|going| going.key != key));
    }
}

/// Makes the stack's entries whose keys start with `prefix` the ones in `now`, for an owner that
/// knows all of its own at once, as the kept folders' reports do.
pub fn set_all(prefix: &str, now: Vec<(String, Activity)>, cx: &mut App) {
    let gone: Vec<String> = (cx.global::<Activities>().going.iter())
        .filter(|going| going.key.starts_with(prefix) && !now.iter().any(|(key, _)| *key == going.key))
        .map(|going| going.key.clone())
        .collect();
    for key in gone {
        end(&key, cx);
    }
    for (key, activity) in now {
        set(&key, activity, cx);
    }
}

/// What's going on, the latest started first.
pub fn shown(cx: &App) -> Vec<Shown> {
    let now = Instant::now();
    let mut going: Vec<&Going> = cx.global::<Activities>().going.iter().collect();
    going.sort_by_key(|going| std::cmp::Reverse(going.started));
    going
        .into_iter()
        .map(|going| {
            let activity = &going.activity;
            let part = (activity.total > 0).then(|| (activity.done as f64 / activity.total as f64).min(1.) as f32);
            // The row filling up says how far; the words say how long, once that's known.
            let detail = match part {
                Some(part) => Some(match going.left(now) {
                    Some(left) => fmt::span(left),
                    None => format!("{:.0}%", part * 100.),
                }),
                None => match activity.unit {
                    Unit::Bytes if activity.done > 0 && activity.stage.is_none() => Some(fmt::size(activity.done)),
                    _ => None,
                },
            };
            let label = match &activity.stage {
                Some(stage) => format!("{}: {stage}", activity.label),
                None => activity.label.clone(),
            };
            Shown { key: going.key.clone(), label, part, detail, stop: activity.stop.clone() }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn works_out_the_time_left_from_the_rate() {
        let started = Instant::now() - Duration::from_secs(10);
        let mut going = Going {
            key: "copy".into(),
            activity: Activity { done: 40, total: 100, ..Activity::new("Copying") },
            started,
            seen: VecDeque::from([(started, 0), (started + Duration::from_secs(4), 40)]),
        };
        assert_eq!(going.left(started + Duration::from_secs(10)), Some(6), "10 a second, 60 to go");
        going.activity.eta = Some(99);
        assert_eq!(going.left(started + Duration::from_secs(10)), Some(99), "what the work says goes first");
        going.activity.eta = None;
        assert_eq!(going.left(started + Duration::from_secs(2)), None, "too soon to tell");
        going.activity.stage = Some("counting".into());
        assert_eq!(going.left(started + Duration::from_secs(10)), None);
    }
}
