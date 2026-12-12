//! Cloud accounts as drives: each account the sidebar shows is mounted through rclone once its
//! sign-in works, and stays mounted after toca closes, as the desktop's own online accounts do.
//! What's learned of the accounts on the way is kept, for the Settings page to open on and for
//! the sidebar and the Computer view to mark an account that's in trouble; while one is, it's
//! asked again every minute, so the mark goes once it's fine. rclone's config is followed: an
//! account signed in again with leave to change files, or only to see them, is mounted again
//! to match.

use std::{
    collections::{HashMap, HashSet},
    ffi::OsStr,
    path::{Path, PathBuf},
    time::Duration,
};

use futures::StreamExt;
use gpui::{App, AppContext, AsyncApp, Global, Task};
use toca_core::{
    cloud::{self, Rclone, Remote, Status},
    drives::{self, Measured, Space},
    sidebar::{List, Sidebar},
};

/// How long an account in trouble is left before it's asked again.
const RETRY: Duration = Duration::from_secs(60);

/// rclone writes its config in a few goes; one look covers them.
const SETTLE: Duration = Duration::from_millis(300);

/// What toca last learned of rclone and its accounts: the Settings page opens on it, rather than
/// on a blank that fills in and pushes the page down.
#[derive(Clone, Default)]
pub struct Known {
    /// None until rclone is asked; then rclone, or None when it isn't installed.
    pub rclone: Option<Option<Rclone>>,
    pub statuses: HashMap<String, Status>,
    /// Where accounts are mounted that didn't answer when last asked how full they are.
    silent: HashSet<PathBuf>,
    /// How full each mounted account last said it was, by where it's mounted.
    spaces: HashMap<PathBuf, Space>,
    /// The accounts whose service is being asked how they are.
    asking: HashSet<String>,
    /// Whether the accounts in trouble are to be asked again.
    retrying: bool,
    /// The accounts that couldn't be mounted again as their sign-in changed, and why: asked
    /// again with those in trouble.
    remounting: HashMap<String, &'static str>,
}

impl Global for Known {}

/// Asks rclone what it has, checks each account, and mounts, in the background, every one the
/// sidebar shows that isn't mounted yet and whose sign-in works: after a restart, nothing of
/// rclone's is left running.
pub fn start(cx: &mut App) {
    cx.set_global(Known::default());
    cx.spawn(async move |cx| {
        let found = cx.background_spawn(async { cloud::find() }).await;
        cx.update(|cx| cx.global_mut::<Known>().rclone = Some(found.clone()));
        let Some(rclone) = found else { return };
        if let Some(config) = rclone.config.clone() {
            cx.update(|cx| follow_config(config, cx));
        }
        remount_changed(rclone.remotes.clone(), cx).await;
        let sidebar = Sidebar::load();
        for remote in rclone.remotes.clone() {
            let mounted = rclone.mounted.get(&remote.name).cloned();
            let name = remote.name.clone();
            let status = cx.background_spawn(async move { cloud::check_account(&name, mounted.as_deref()) }).await;
            cx.update(|cx| learned(&remote.name, status, cx));
            let wanted = !sidebar.hides(List::Cloud, OsStr::new(&remote.name));
            if wanted && !rclone.mounted.contains_key(&remote.name) && matches!(status, Status::SignedIn { .. }) {
                let all = rclone.remotes.clone();
                cx.background_spawn(async move { report(&remote, cloud::mount(&remote, &all).map(drop)) }).detach();
            }
        }
    })
    .detach();
}

/// Why the account `name` couldn't be mounted again after its sign-in changed, while it
/// couldn't.
pub fn remount_trouble(name: &str, cx: &App) -> Option<&'static str> {
    cx.global::<Known>().remounting.get(name).copied()
}

/// Keeps what an account's check said, for the next time Settings opens and for its mark in
/// the sidebar.
pub fn learned(name: &str, status: Status, cx: &mut App) {
    if !cx.has_global::<Known>() {
        return;
    }
    let known = cx.global_mut::<Known>();
    if known.statuses.get(name) != Some(&status) {
        known.statuses.insert(name.to_string(), status);
    }
    if status.trouble().is_some() {
        retry_soon(cx);
    }
}

/// What's wrong with the cloud account toca mounted at `point`, when something is: what its
/// last check said, or that it doesn't answer.
pub fn trouble(point: &Path, cx: &App) -> Option<&'static str> {
    let known = cx.try_global::<Known>()?;
    let rclone = known.rclone.as_ref()?.as_ref()?;
    let remote = rclone.remotes.iter().find(|remote| cloud::mount_point(remote, &rclone.remotes) == point)?;
    let status = known.statuses.get(&remote.name).and_then(|status| status.trouble());
    status.or_else(|| known.silent.contains(point).then_some("it isn't answering"))
}

/// How full the cloud account mounted at `point` last said it was.
pub fn space(point: &Path, cx: &App) -> Option<Space> {
    cx.try_global::<Known>()?.spaces.get(point).copied()
}

/// Takes what asking the account mounted at `point` how full it is came to. An answer with the
/// space says it's fine; no answer, or one without the space, which rclone gives when the
/// service didn't answer it, has the service asked why.
pub fn measured(point: &Path, answer: Measured, cx: &mut App) {
    let Some(name) = account_at(point, cx) else { return };
    let answered = matches!(answer, Measured::Space(_));
    let known = cx.global_mut::<Known>();
    match answer {
        Measured::Space(space) => {
            known.silent.remove(point);
            known.spaces.insert(point.to_path_buf(), space);
        }
        _ => {
            known.silent.insert(point.to_path_buf());
        }
    }
    match answer {
        Measured::Space(space) if let Some(status) = Status::of_space(space) => learned(&name, status, cx),
        _ => ask_service(name, cx),
    }
    if !answered {
        retry_soon(cx);
    }
}

/// The account toca mounted at `point`.
fn account_at(point: &Path, cx: &App) -> Option<String> {
    let rclone = cx.try_global::<Known>()?.rclone.as_ref()?.as_ref()?;
    let remote = rclone.remotes.iter().find(|remote| cloud::mount_point(remote, &rclone.remotes) == point)?;
    Some(remote.name.clone())
}

/// Asks the service how the account `name` is, once at a time.
fn ask_service(name: String, cx: &mut App) {
    if !cx.global_mut::<Known>().asking.insert(name.clone()) {
        return;
    }
    cx.spawn(async move |cx| {
        let asked = name.clone();
        let status = cx.background_spawn(async move { cloud::check(&asked) }).await;
        cx.update(|cx| {
            cx.global_mut::<Known>().asking.remove(&name);
            learned(&name, status, cx);
        });
    })
    .detach();
}

/// Asks the accounts in trouble again in a minute, unless that's set to happen already.
fn retry_soon(cx: &mut App) {
    let known = cx.global_mut::<Known>();
    if known.retrying {
        return;
    }
    known.retrying = true;
    cx.spawn(async move |cx| {
        cx.background_executor().timer(RETRY).await;
        cx.update(|cx| {
            cx.global_mut::<Known>().retrying = false;
            retry(cx);
        });
    })
    .detach();
}

/// Asks again each account in trouble: mounted, how full it is; not mounted, its service, and
/// once it's fine, an account the sidebar shows is mounted.
fn retry(cx: &mut App) {
    let known = cx.global::<Known>().clone();
    let Some(Some(rclone)) = known.rclone else { return };
    if !known.remounting.is_empty() {
        let remotes = rclone.remotes.clone();
        cx.spawn(async move |cx| remount_changed(remotes, cx).await).detach();
    }
    let in_trouble: Vec<Remote> = (rclone.remotes.iter())
        .filter(|remote| {
            let point = cloud::mount_point(remote, &rclone.remotes);
            known.silent.contains(&point) || known.statuses.get(&remote.name).is_some_and(|s| s.trouble().is_some())
        })
        .cloned()
        .collect();
    if in_trouble.is_empty() {
        return;
    }
    let sidebar = Sidebar::load();
    cx.spawn(async move |cx| {
        let mounted = cx.background_spawn(async { cloud::mounted() }).await;
        for remote in in_trouble {
            if let Some(point) = mounted.get(&remote.name).cloned() {
                let asked = point.clone();
                let answer = cx.background_spawn(async move { drives::measure(&asked, cloud::MOUNT_PATIENCE) }).await;
                cx.update(|cx| measured(&point, answer, cx));
                continue;
            }
            let name = remote.name.clone();
            let status = cx.background_spawn(async move { cloud::check(&name) }).await;
            cx.update(|cx| learned(&remote.name, status, cx));
            if matches!(status, Status::SignedIn { .. }) && !sidebar.hides(List::Cloud, OsStr::new(&remote.name)) {
                let all = rclone.remotes.clone();
                cx.background_spawn(async move { report(&remote, cloud::mount(&remote, &all).map(drop)) }).detach();
            }
        }
    })
    .detach();
}

/// Follows rclone's config, `file`, mounting again the accounts signed in again otherwise.
fn follow_config(file: PathBuf, cx: &mut App) {
    let (watcher, mut changed) = match crate::file_watch::follow(&file) {
        Ok(following) => following,
        Err(error) => return log::warn!("not following {}: {error}", file.display()),
    };
    cx.spawn(async move |cx| {
        let _watcher = watcher;
        while changed.next().await.is_some() {
            cx.background_executor().timer(SETTLE).await;
            while changed.try_recv().is_ok() {}
            cloud::forget_accounts();
            if let Some(remotes) = cx.background_spawn(async { cloud::remotes() }).await {
                cx.update(|cx| {
                    if let Some(Some(rclone)) = &mut cx.global_mut::<Known>().rclone {
                        rclone.remotes = remotes.clone();
                    }
                });
                remount_changed(remotes, cx).await;
            }
        }
    })
    .detach();
}

/// Mounts again, as their sign-in now allows, the accounts mounted to read only that may now
/// change files, or the other way round.
async fn remount_changed(remotes: Vec<Remote>, cx: &mut AsyncApp) {
    let all = remotes.clone();
    let changed = cx.background_spawn(async move { cloud::mounted_wrongly(&all) }).await;
    // An account taken out but not mounted again isn't mounted wrongly any more: it's still
    // to be mounted.
    let pending: Vec<(Remote, Option<PathBuf>)> = cx.update(|cx| {
        let remounting = &cx.global::<Known>().remounting;
        (remotes.iter())
            .filter(|remote| remounting.contains_key(&remote.name))
            .filter(|remote| changed.iter().all(|(wrong, _)| wrong.name != remote.name))
            .map(|remote| (remote.clone(), None))
            .collect()
    });
    let asked = changed.into_iter().map(|(remote, point)| (remote, Some(point))).chain(pending);
    for (remote, point) in asked {
        let all = remotes.clone();
        let account = remote.clone();
        let result = cx
            .background_spawn(async move {
                match point {
                    Some(point) => cloud::remount(&account, &all, &point).map(drop),
                    None => cloud::mount(&account, &all).map(drop),
                }
            })
            .await;
        report(&remote, result);
        cx.update(|cx| {
            let known = cx.global_mut::<Known>();
            match result {
                Ok(()) => known.remounting.remove(&remote.name),
                Err(why) => known.remounting.insert(remote.name.clone(), why),
            };
            if result.is_err() {
                retry_soon(cx);
            }
        });
    }
}

/// Mounts `remote` off the window's thread: why it didn't, when it didn't.
pub fn mount(remote: Remote, all: Vec<Remote>, cx: &mut App) -> Task<Result<(), &'static str>> {
    cx.background_spawn(async move {
        let mounted = cloud::mount(&remote, &all).map(drop);
        report(&remote, mounted);
        mounted
    })
}

fn report(remote: &Remote, result: Result<(), &'static str>) {
    if let Err(reason) = result {
        log::warn!("not mounting the account {}: {reason}", remote.name);
    }
}
