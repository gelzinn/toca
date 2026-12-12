//! The folders kept in cloud accounts, for the window: toca's list of them and what their runs
//! did, followed as the timers write it, and keeping, sending or stopping one off the window's
//! thread.

use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    time::Duration,
};

use futures::StreamExt;
use gpui::{App, AppContext, Global, Task};

use crate::activity::{self, Activity};
use toca_core::{
    cloud::Remote,
    keep::{self, Kept, Report},
    store,
};

/// A run writes its report in a few goes; one look covers them.
const SETTLE: Duration = Duration::from_millis(200);

#[derive(Clone, Default)]
pub struct Keeping {
    pub kept: Vec<Kept>,
    pub reports: HashMap<String, Report>,
}

impl Global for Keeping {}

pub fn start(cx: &mut App) {
    cx.set_global(read());
    publish(cx);
    follow(store::config_dir().join("kept.json"), false, cx);
    follow(store::state_dir().join("kept"), true, cx);
}

fn read() -> Keeping {
    let kept = keep::load();
    let reports = kept.iter().map(|kept| (kept.id.clone(), keep::report(kept))).collect();
    Keeping { kept, reports }
}

/// Reads the list and the reports again whenever `path`, the list or the reports' folder,
/// changes.
fn follow(path: PathBuf, dir: bool, cx: &mut App) {
    let following = if dir { crate::file_watch::follow_dir(&path) } else { crate::file_watch::follow(&path) };
    let (watcher, mut changed) = match following {
        Ok(following) => following,
        Err(error) => return log::warn!("not following {}: {error}", path.display()),
    };
    cx.spawn(async move |cx| {
        let _watcher = watcher;
        while changed.next().await.is_some() {
            cx.background_executor().timer(SETTLE).await;
            while changed.try_recv().is_ok() {}
            let keeping = cx.background_spawn(async { read() }).await;
            cx.update(|cx| {
                cx.set_global(keeping);
                publish(cx);
            });
        }
    })
    .detach();
}

/// Tells the sidebar which kept folders are being sent, and how far each has got.
fn publish(cx: &mut App) {
    let keeping = cx.global::<Keeping>();
    let sending = (keeping.kept.iter())
        .filter_map(|kept| {
            let report = keeping.reports.get(&kept.id).filter(|report| report.sending.is_some())?;
            let (done, total, eta) = report.progress.unwrap_or((0, 0, None));
            let label = format!("Sending {} to {}", name(kept), kept.service);
            Some((format!("keep:{}", kept.id), Activity { done, total, eta, ..Activity::new(label) }))
        })
        .collect();
    activity::set_all("keep:", sending, cx);
}

/// The kept folder `folder` is, or is in.
pub fn holding(folder: &Path, cx: &App) -> Option<Kept> {
    let keeping = cx.try_global::<Keeping>()?;
    keeping.kept.iter().find(|kept| folder.starts_with(&kept.folder)).cloned()
}

/// The kept folder `folder` is, and what its runs did, if it's one.
pub fn of(folder: &Path, cx: &App) -> Option<(Kept, Report)> {
    let keeping = cx.try_global::<Keeping>()?;
    let kept = keeping.kept.iter().find(|kept| kept.folder == folder)?;
    Some((kept.clone(), keeping.reports.get(&kept.id).cloned().unwrap_or_default()))
}

/// Keeps `folder` in `remote`: what to say when it's done.
pub fn keep(folder: PathBuf, remote: Remote, all: Vec<Remote>, cx: &mut App) -> Task<String> {
    cx.background_spawn(async move {
        let name = folder.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
        match keep::keep(&folder, &remote, &all) {
            Ok(kept) => format!(
                "Keeping {name} in {} as {}: sending it now, then every {} minutes",
                kept.service,
                kept.path,
                keep::EVERY_MINUTES
            ),
            Err(why) => why,
        }
    })
}

/// Sends `kept` now: what to say.
pub fn send_now(kept: Kept, cx: &mut App) -> Task<String> {
    cx.background_spawn(async move {
        match keep::send_now(&kept) {
            Ok(()) => format!("Sending {} to {}", name(&kept), kept.service),
            Err(why) => format!("Couldn't send it now: {why}"),
        }
    })
}

/// Stops keeping `kept`: what to say.
pub fn stop(kept: Kept, cx: &mut App) -> Task<String> {
    cx.background_spawn(async move {
        match keep::stop(&kept) {
            Ok(()) => format!("Stopped keeping {} in {}; the copy there stays", name(&kept), kept.service),
            Err(why) => format!("Couldn't stop keeping it: {why}"),
        }
    })
}

pub fn name(kept: &Kept) -> String {
    kept.folder.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default()
}

/// How the last runs went, in a few words: "sending…", "sent Today 14:05", or why it failed.
pub fn state(report: &Report) -> (String, bool) {
    let now = toca_core::fmt::now();
    if report.sending.is_some() {
        return ("sending…".into(), false);
    }
    match (&report.failed, report.sent) {
        (Some((_, why)), _) => (format!("couldn't send it: {why}"), true),
        (None, Some(sent)) => (format!("last sent {}", toca_core::fmt::modified(sent, &now)), false),
        (None, None) => ("not sent yet".into(), false),
    }
}
