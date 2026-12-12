//! Copying or moving from one cloud account to another. rclone takes it from one service to the
//! other itself: written through the destination's mount it would land in this computer's
//! cache, to be sent on later, while a move had already put the originals in the trash, and a
//! service refusing it then would go unseen.
//!
//! A move copies first, leaving the originals as they are until the copy is whole; then only
//! what's the same at the destination is deleted, into the service's own trash, and the folder
//! last, if nothing is left in it.

use std::{
    io,
    path::{Path, PathBuf},
    sync::{Mutex, PoisonError, atomic::AtomicBool},
    thread,
    time::Duration,
};

use crate::{
    cloud::{self, Said, Stats, rclone, said_back, watched},
    ops::{Mode, split_extension},
};

/// What a copy or move between accounts did.
#[derive(Clone, Debug)]
pub struct Carried {
    /// Where it is now, through the destination's mount.
    pub target: PathBuf,
    /// The accounts' names in the sidebar, from and to.
    pub from: String,
    pub to: String,
    /// What a move left in the first account, said for the status bar: files the destination
    /// doesn't take, or that weren't the same there.
    pub stayed: Option<String>,
}

/// Why a copy or move between accounts didn't finish, and what it left.
#[derive(Debug)]
pub struct Unfinished {
    pub error: io::Error,
    /// Where what did arrive is kept, with every original where it was: hours of sending
    /// aren't thrown away for one file that couldn't go.
    pub left: Option<PathBuf>,
    /// The account the unfinished copy was taken out of, after a stop or with nothing sent.
    pub removed_from: Option<String>,
}

impl From<io::Error> for Unfinished {
    fn from(error: io::Error) -> Self {
        Self { error, left: None, removed_from: None }
    }
}

/// How far a copy or move between accounts has got: done and total, in bytes while sending, and
/// what it's doing when that isn't sending.
pub type Heard<'a> = &'a mut dyn FnMut(u64, u64, Option<String>, Option<u64>);

/// One end: the account rclone calls `name`, mounted at `point`, and where in it, from its top.
struct End {
    name: String,
    point: PathBuf,
    inside: String,
}

impl End {
    fn of(path: &Path) -> Option<Self> {
        let (name, point) = cloud::holding(path)?;
        let remote = cloud::remote_of(path)?;
        let inside = remote.strip_prefix(&format!("{name}:"))?.to_string();
        Some(Self { name, point, inside })
    }

    /// rclone's name for `child` of this place, or for the place itself.
    fn remote(&self, child: Option<&str>) -> String {
        let path = match (self.inside.as_str(), child) {
            (inside, None) => inside.to_string(),
            ("", Some(child)) => child.to_string(),
            (inside, Some(child)) => format!("{inside}/{child}"),
        };
        format!("{}:{path}", self.name)
    }

    fn service(&self) -> String {
        self.point.file_name().map_or_else(|| self.name.clone(), |name| name.to_string_lossy().into_owned())
    }
}

/// Whether moving or copying `source` into the folder `dest` goes from one cloud account to
/// another.
pub fn between(source: &Path, dest: &Path) -> bool {
    match (cloud::holding(source), cloud::holding(dest)) {
        (Some((from, _)), Some((to, _))) => from != to,
        _ => false,
    }
}

/// How many bytes `source`, in a cloud account, holds: a folder is counted by the service, in
/// one listing, rather than walked through the mount.
pub fn size_of(source: &Path, cancel: &AtomicBool) -> io::Result<u64> {
    let metadata = std::fs::symlink_metadata(source)?;
    if !metadata.is_dir() {
        return Ok(metadata.len());
    }
    let remote = cloud::remote_of(source).ok_or_else(|| io::Error::other("it isn't in a cloud account"))?;
    size(&remote, cancel)
}

/// Copies or moves `source`, `bytes` big, into the folder `dest`, in another account, under a
/// name free there. `progress` hears how far it's got. Setting `cancel` stops it.
pub fn carry(
    mode: Mode,
    source: &Path,
    dest: &Path,
    bytes: u64,
    cancel: &AtomicBool,
    progress: Heard,
) -> Result<Carried, Unfinished> {
    let Some(from) = End::of(source) else {
        return Err(io::Error::other("it isn't in a cloud account").into());
    };
    if mode == Mode::Move && !cloud::keeps_deleted_from(&from.name) {
        let why = format!("{} doesn't keep what's deleted: copy it instead", from.service());
        return Err(io::Error::new(io::ErrorKind::Unsupported, why).into());
    }
    carry_between(mode, source, dest, bytes, cancel, progress)
}

fn carry_between(
    mode: Mode,
    source: &Path,
    dest: &Path,
    bytes: u64,
    cancel: &AtomicBool,
    progress: Heard,
) -> Result<Carried, Unfinished> {
    let (Some(from), Some(to)) = (End::of(source), End::of(dest)) else {
        return Err(io::Error::other("it isn't in a cloud account").into());
    };
    let (from_service, to_service) = (from.service(), to.service());
    let folder = std::fs::symlink_metadata(source)?.is_dir();
    let name = source.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
    progress(0, 0, Some(format!("looking in {to_service}")), None);
    if let Some(free) = free_space(&to.name)
        && bytes > free
    {
        let (needed, free) = (crate::fmt::size(bytes), crate::fmt::size(free));
        return Err(io::Error::other(format!("{to_service} has {free} free, and this takes {needed}")).into());
    }
    let (source_remote, into) = (from.remote(None), to.remote(None));
    // What an earlier paste of the same left there is gone on with, and never taken away: it
    // holds what that one sent.
    let resumed = match unfinished_into(&source_remote, &into) {
        Some(left) => match there(&to, &left, cancel) {
            Ok(true) => Some(left),
            Ok(false) => None,
            Err(error) => {
                remember_left(&source_remote, &into, &left);
                return Err(error.into());
            }
        },
        None => None,
    };
    let target = match &resumed {
        Some(left) => left.clone(),
        None => free_name_there(&to, &name, cancel)?,
    };
    let target_remote = to.remote(Some(&target));
    let target_path = dest.join(&target);
    let left_there = |error: io::Error| {
        refresh(&to.point);
        remember_left(&source_remote, &into, &target);
        let error = match error.kind() {
            io::ErrorKind::Interrupted => error,
            _ => io::Error::other(format!("{error}. Pasting it there again sends what's missing")),
        };
        Unfinished { error, left: Some(target_path.clone()), removed_from: None }
    };

    let ready = Some(format!("getting ready to send to {to_service}"));
    progress(0, 0, ready.clone(), None);
    let verb = if folder { "copy" } else { "copyto" };
    let mut copy = rclone([verb, source_remote.as_str(), target_remote.as_str()]);
    copy.args(["--check-first", "--fast-list", "--use-json-log", "-v", "--stats", "1s"]);
    if folder {
        copy.arg("--create-empty-src-dirs");
    }
    let mut sent = 0;
    let copied = watched(&mut copy, cancel, |said| {
        if let Said::Log(line) = said
            && let Some(stats) = Stats::of(line)
        {
            sent = sent.max(stats.transfers);
            match stats.bytes {
                0 => progress(0, 0, ready.clone(), None),
                done => progress(done, stats.total_bytes.max(bytes).max(done), None, stats.eta),
            }
        }
    });
    let refused_only = match copied {
        Ok(ran) if ran.status.success() => Vec::new(),
        Ok(ran) => {
            let failed = failures(&ran.errors);
            let refused = failed.iter().all(|(_, why)| *why == Why::Refused);
            if failed.is_empty() || !refused {
                // A copy that sent nothing is taken away; one that sent some is kept, with
                // every original as it was, and says which file couldn't go.
                let error = io::Error::other(not_sent(&failed, &ran.errors, &from_service, &to_service));
                if sent == 0 && resumed.is_none() {
                    return Err(take_away(error, folder, &target_remote, &target_path, &to));
                }
                return Err(left_there(error));
            }
            failed
        }
        Err(error) if resumed.is_some() => return Err(left_there(error)),
        Err(error) => return Err(take_away(error, folder, &target_remote, &target_path, &to)),
    };

    let mut stayed = (!refused_only.is_empty()).then(|| refused_said(&refused_only, &to_service));
    if mode == Mode::Move {
        // Only what's the same at the destination is deleted: a file added meanwhile is sent
        // first, and one that couldn't go stays.
        let clearing = format!("taking the originals out of {from_service}");
        progress(0, 0, Some(clearing.clone()), None);
        let verb = if folder { "move" } else { "moveto" };
        let mut moving = rclone([verb, source_remote.as_str(), target_remote.as_str()]);
        moving.args(["--fast-list", "--use-json-log", "-v", "--stats", "1s"]);
        if folder {
            moving.args(["--delete-empty-src-dirs", "--create-empty-src-dirs"]);
        }
        let moved = watched(&mut moving, cancel, |said| {
            if let Said::Log(line) = said
                && let Some(stats) = Stats::of(line)
                && stats.total_checks > 0
            {
                let (done, total) = (stats.checks.min(stats.total_checks), stats.total_checks);
                progress(done, total, Some(format!("{clearing}: {done} of {total} files")), None);
            }
        });
        let left_why = match moved {
            Ok(ran) if ran.status.success() => None,
            Ok(ran) => {
                let failed = failures(&ran.errors);
                if !failed.is_empty() && failed.iter().all(|(_, why)| *why == Why::Refused) {
                    None
                } else {
                    Some(said_back(&ran.errors, "rclone couldn't take every original out"))
                }
            }
            Err(error) => {
                refresh(&from.point);
                refresh(&to.point);
                return Err(Unfinished { error, left: None, removed_from: None });
            }
        };
        let emptied = !folder || {
            // rmdir takes only an empty folder: one that isn't means something stayed.
            let mut rmdir = rclone(["rmdir", source_remote.as_str()]);
            watched(&mut rmdir, &AtomicBool::new(false), |_| {}).is_ok_and(|ran| ran.status.success())
        };
        if let Some(why) = left_why {
            stayed = Some(format!("some files stayed in {from_service}: {why}"));
        } else if !emptied && stayed.is_none() {
            stayed = Some(format!("some files weren't the same there and stayed in {from_service}"));
        } else if let Some(refused) = stayed.take() {
            stayed = Some(format!("{refused}, so they stayed in {from_service}"));
        }
    }
    refresh(&from.point);
    refresh(&to.point);
    // The mounts take the signal in their own time: the window reads them once they show it.
    settle(&target_path, true);
    if mode == Mode::Move && stayed.is_none() {
        settle(source, false);
    }
    Ok(Carried { target: target_path, from: from_service, to: to_service, stayed })
}

/// Takes away what a copy that didn't finish put at the destination, into its trash where it
/// keeps one: the name was free, so it's only what this put there.
fn take_away(error: io::Error, folder: bool, remote: &str, path: &Path, to: &End) -> Unfinished {
    let mut purge = rclone([if folder { "purge" } else { "deletefile" }, remote]);
    let purged = watched(&mut purge, &AtomicBool::new(false), |_| {});
    refresh(&to.point);
    // A purge of nothing fails too: only something there is left.
    let gone = purged.is_ok_and(|ran| ran.status.success() || ran.errors.contains("not found"));
    if gone {
        Unfinished { error, left: None, removed_from: Some(to.service()) }
    } else {
        settle(path, true);
        Unfinished { error, left: path.symlink_metadata().is_ok().then(|| path.to_path_buf()), removed_from: None }
    }
}

/// Why a file couldn't go, from what rclone said, so it's said in toca's words.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Why {
    /// The destination doesn't take files of that name, such as .DS_Store in Dropbox.
    Refused,
    /// The service it was in wouldn't let it be read.
    Unreadable,
    Full,
    Other,
}

/// Each file rclone logged it couldn't send, from the top of what was sent, once, and why.
fn failures(errors: &str) -> Vec<(String, Why)> {
    let mut failed: Vec<(String, Why)> = Vec::new();
    for line in errors.lines() {
        let Ok(value) = serde_json::from_str::<serde_json::Value>(line) else { continue };
        let (Some(file), Some(said)) =
            (value.get("object").and_then(|o| o.as_str()), value.get("msg").and_then(|m| m.as_str()))
        else {
            continue;
        };
        let said = said.to_lowercase();
        let why = if said.contains("disallowed") {
            Why::Refused
        } else if full(&said) {
            Why::Full
        } else if ["permission denied", "cannotdownload", "abusive", "insufficientfilepermissions", "access denied"]
            .iter()
            .any(|words| said.contains(words))
        {
            Why::Unreadable
        } else {
            Why::Other
        };
        if !failed.iter().any(|(known, _)| known == file) {
            failed.push((file.to_string(), why));
        }
    }
    failed
}

/// What the status bar says of a copy that didn't send everything.
fn not_sent(failed: &[(String, Why)], errors: &str, from: &str, to: &str) -> String {
    let Some((first, why)) = failed.first() else {
        return said_back(errors, "rclone couldn't copy it").to_string();
    };
    let why = match why {
        Why::Refused => format!("{to} doesn't take files named like that"),
        Why::Unreadable => format!("{from} wouldn't let it be read"),
        Why::Full => format!("there isn't room in {to}"),
        Why::Other => said_back(errors, "rclone couldn't send it").to_string(),
    };
    match failed.len() {
        1 => format!("{first} couldn't go: {why}"),
        n => format!("{n} files couldn't go, the first {first}: {why}"),
    }
}

/// What the status bar says of files the destination doesn't take, such as .DS_Store.
fn refused_said(refused: &[(String, Why)], to: &str) -> String {
    let first = refused[0].0.rsplit('/').next().unwrap_or(&refused[0].0);
    match refused.len() {
        1 => format!("{to} doesn't take {first}"),
        n => format!("{to} doesn't take {n} files, such as {first}"),
    }
}

/// Waits a little, two seconds at most, for `path` to be there through its mount, or gone.
fn settle(path: &Path, there: bool) {
    for _ in 0..20 {
        if path.symlink_metadata().is_ok() == there {
            return;
        }
        thread::sleep(Duration::from_millis(100));
    }
}

/// How many bytes are in the folder rclone calls `remote`.
fn size(remote: &str, cancel: &AtomicBool) -> io::Result<u64> {
    #[derive(serde::Deserialize)]
    struct Size {
        bytes: i64,
    }
    let mut command = rclone(["size", remote, "--json", "--fast-list"]);
    let mut out = String::new();
    let ran = watched(&mut command, cancel, |said| said.keep(&mut out))?;
    if !ran.status.success() {
        return Err(io::Error::other(said_back(&ran.errors, "rclone couldn't find it")));
    }
    let size: Size = serde_json::from_str(&out).map_err(|_| io::Error::other("rclone couldn't count it"))?;
    Ok(u64::try_from(size.bytes).unwrap_or(0))
}

/// The space free in the account rclone calls `name`, when its service tells.
fn free_space(name: &str) -> Option<u64> {
    #[derive(serde::Deserialize)]
    struct About {
        free: Option<u64>,
    }
    let target = format!("{name}:");
    let mut command = rclone(["about", target.as_str(), "--json"]);
    let mut out = String::new();
    let ran = watched(&mut command, &AtomicBool::new(false), |said| said.keep(&mut out)).ok()?;
    ran.status.success().then(|| serde_json::from_str::<About>(&out).ok()?.free).flatten()
}

/// A copy between accounts that stopped with some of it sent: from where, into which folder,
/// and the name it has there.
struct Left {
    source: String,
    into: String,
    name: String,
}

/// The copies between accounts that stopped with some of it sent, this run: pasting the same
/// again in the same folder sends what's missing into what's there, rather than starting over
/// beside it.
static UNFINISHED: Mutex<Vec<Left>> = Mutex::new(Vec::new());

/// Notes that a copy of `source` into `into` stopped with some of it sent there as `name`.
fn remember_left(source: &str, into: &str, name: &str) {
    let left = Left { source: source.to_string(), into: into.to_string(), name: name.to_string() };
    UNFINISHED.lock().unwrap_or_else(PoisonError::into_inner).push(left);
}

/// The name of what an earlier copy of `source` into `into` left, taken off the list.
fn unfinished_into(source: &str, into: &str) -> Option<String> {
    let mut left = UNFINISHED.lock().unwrap_or_else(PoisonError::into_inner);
    let at = left.iter().position(|left| left.source == source && left.into == into)?;
    Some(left.remove(at).name)
}

/// Whether `name` is in the folder `to` in its account, asked of the service itself.
fn there(to: &End, name: &str, cancel: &AtomicBool) -> io::Result<bool> {
    let remote = to.remote(Some(name));
    let mut stat = rclone(["lsjson", remote.as_str(), "--stat", "--no-mimetype", "--no-modtime"]);
    let ran = watched(&mut stat, cancel, |_| {})?;
    // 3 and 4 are rclone's "directory not found" and "file not found".
    match ran.status.code() {
        Some(0) => Ok(true),
        Some(3 | 4) => Ok(false),
        _ if ran.errors.contains("not found") => Ok(false),
        _ => Err(io::Error::other(said_back(&ran.errors, "rclone couldn't look in the destination"))),
    }
}

/// A name for `name` free in the folder `to` in its account, asked of the service itself: the
/// mount's listing may not know yet what's arrived there some other way.
fn free_name_there(to: &End, name: &str, cancel: &AtomicBool) -> io::Result<String> {
    let (stem, ext) = split_extension(name);
    for n in 1..100 {
        let candidate = if n == 1 { name.to_string() } else { format!("{stem} ({n}){ext}") };
        if !there(to, &candidate, cancel)? {
            return Ok(candidate);
        }
    }
    Err(io::Error::other("every name like it is taken there"))
}

/// Whether what rclone logged says the destination is full.
fn full(errors: &str) -> bool {
    let errors = errors.to_lowercase();
    ["insufficient_space", "storagequotaexceeded", "quota exceeded", "quotaexceeded", "not enough space"]
        .iter()
        .any(|said| errors.contains(said))
}

/// Has the rclone serving the mount at `point` forget the listings it holds, so what changed
/// in the account some other way shows at once, rather than when the service next says so.
fn refresh(point: &Path) {
    let Ok(processes) = std::fs::read_dir("/proc") else { return };
    for process in processes.flatten() {
        let Some(pid) = process.file_name().to_str().and_then(|pid| pid.parse::<i32>().ok()) else { continue };
        let Ok(line) = std::fs::read(process.path().join("cmdline")) else { continue };
        let mut args = line.split(|&byte| byte == 0).map(<std::ffi::OsStr as std::os::unix::ffi::OsStrExt>::from_bytes);
        let rclone = args.next().and_then(|program| Path::new(program).file_name()).is_some_and(|n| n == "rclone");
        let args: Vec<&std::ffi::OsStr> = args.collect();
        let serving =
            args.first().is_some_and(|verb| *verb == "mount") && args.iter().any(|arg| Path::new(arg) == point);
        if rclone
            && serving
            && let Some(pid) = rustix::process::Pid::from_raw(pid)
        {
            let _ = rustix::process::kill_process(pid, rustix::process::Signal::HUP);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_how_far_a_copy_has_got() {
        let line = r#"{"level":"info","msg":"x","stats":{"bytes":2048,"totalBytes":90000,"eta":3,"transfers":1}}"#;
        let stats = Stats::of(line).unwrap();
        assert_eq!((stats.bytes, stats.total_bytes, stats.transfers, stats.eta), (2048, 90000, 1, Some(3)));
        assert_eq!(Stats::of(r#"{"level":"info","stats":{"bytes":0,"eta":null}}"#).unwrap().eta, None);
        assert_eq!(Stats::of(r#"{"level":"info","msg":"Copied (new)","object":"a.txt"}"#), None);
        assert_eq!(Stats::of("2026/12/12 13:00:00 NOTICE: plain"), None);
    }

    #[test]
    fn names_the_files_that_couldnt_go() {
        let errors = [
            r#"{"level":"error","msg":"Failed to copy: file name \".DS_Store\" is disallowed - not uploading","object":"Motion/.DS_Store"}"#,
            r#"{"level":"error","msg":"Attempt 1/1 failed with 2 errors and: x"}"#,
            r#"{"level":"error","msg":"Failed to copy: failed to open source object: permission denied","object":"Motion/cena.aep"}"#,
            r#"{"level":"error","msg":"Failed to copy: file name disallowed - not uploading","object":"Motion/.DS_Store"}"#,
        ]
        .join("\n");
        let failed = failures(&errors);
        assert_eq!(failed, [("Motion/.DS_Store".into(), Why::Refused), ("Motion/cena.aep".into(), Why::Unreadable)]);
        assert_eq!(
            not_sent(&failed, &errors, "Google Drive", "Dropbox"),
            "2 files couldn't go, the first Motion/.DS_Store: Dropbox doesn't take files named like that"
        );
        assert_eq!(refused_said(&failed[..1], "Dropbox"), "Dropbox doesn't take .DS_Store");
    }

    #[test]
    fn knows_a_full_account() {
        assert!(full(r#"{"level":"error","msg":"Failed to copy: path/insufficient_space/.."}"#));
        assert!(full("googleapi: Error 403: The user's Drive storage quota has been exceeded., storageQuotaExceeded"));
        assert!(!full("dial tcp: lookup www.googleapis.com: no such host"));
    }

    /// Moves a folder between two accounts mounted from a throwaway config: run by hand, with
    /// TOCA_TEST_FROM and TOCA_TEST_TO set to a folder in one mount and a folder in another.
    #[test]
    #[ignore]
    fn moves_a_folder_between_mounted_accounts() {
        let source = PathBuf::from(std::env::var("TOCA_TEST_FROM").unwrap());
        let dest = PathBuf::from(std::env::var("TOCA_TEST_TO").unwrap());
        let mut seen = Vec::new();
        let carried = carry_between(
            Mode::Move,
            &source,
            &dest,
            size_of(&source, &AtomicBool::new(false)).unwrap(),
            &AtomicBool::new(false),
            &mut |done, total, stage, _| seen.push((done, total, stage)),
        )
        .unwrap();
        println!("{carried:?}\n{seen:?}");
        assert!(carried.target.exists(), "the destination's mount shows it at once");
        assert!(!source.exists(), "the source's mount no longer shows it");
        assert_eq!(carried.stayed, None);
    }
}

#[cfg(test)]
mod by_hand {
    //! Run by hand against two accounts mounted from a throwaway config, never real ones:
    //! TOCA_TEST_FROM is a folder or file in one mount, TOCA_TEST_TO a folder in another.

    use std::sync::atomic::Ordering;

    use super::*;

    fn ends() -> (PathBuf, PathBuf) {
        let from = PathBuf::from(std::env::var("TOCA_TEST_FROM").unwrap());
        (from, PathBuf::from(std::env::var("TOCA_TEST_TO").unwrap()))
    }

    fn count(path: &Path) -> usize {
        walkdir(path).len()
    }

    fn walkdir(path: &Path) -> Vec<PathBuf> {
        let mut found = vec![path.to_path_buf()];
        if let Ok(entries) = std::fs::read_dir(path) {
            for entry in entries.flatten() {
                found.extend(walkdir(&entry.path()));
            }
        }
        found
    }

    /// TOCA_TEST_TO a folder the destination's service won't write in.
    #[test]
    #[ignore]
    fn a_failed_copy_leaves_the_originals() {
        let (source, dest) = ends();
        let before = count(&source);
        let failed = carry_between(
            Mode::Move,
            &source,
            &dest,
            size_of(&source, &AtomicBool::new(false)).unwrap(),
            &AtomicBool::new(false),
            &mut |_, _, _, _| {},
        );
        println!("{failed:?}");
        assert!(failed.is_err());
        assert_eq!(count(&source), before);
    }

    /// TOCA_TEST_FROM a folder with one file in it that can't be read.
    #[test]
    #[ignore]
    fn one_file_failing_keeps_the_rest() {
        let (source, dest) = ends();
        let before = count(&source);
        let failed = carry_between(
            Mode::Move,
            &source,
            &dest,
            size_of(&source, &AtomicBool::new(false)).unwrap(),
            &AtomicBool::new(false),
            &mut |_, _, _, _| {},
        )
        .expect_err("a file couldn't be read");
        println!("{failed:?}");
        let left = failed.left.expect("what arrived is kept");
        assert!(count(&left) > 1, "the files that could go are there");
        assert_eq!(count(&source), before, "every original stayed");
    }

    /// TOCA_TEST_FROM a folder with one file in it that can't be read, made readable between
    /// the two pastes.
    #[test]
    #[ignore]
    fn pasting_again_sends_whats_missing() {
        let (source, dest) = ends();
        let locked = PathBuf::from(std::env::var("TOCA_TEST_LOCKED").unwrap());
        let first = carry_between(
            Mode::Move,
            &source,
            &dest,
            size_of(&source, &AtomicBool::new(false)).unwrap(),
            &AtomicBool::new(false),
            &mut |_, _, _, _| {},
        )
        .expect_err("a file couldn't be read");
        println!("{first:?}");
        let left = first.left.expect("what arrived is kept");
        let kept = count(&left);
        let again = carry_between(
            Mode::Move,
            &source,
            &dest,
            size_of(&source, &AtomicBool::new(false)).unwrap(),
            &AtomicBool::new(false),
            &mut |_, _, _, _| {},
        )
        .expect_err("the file still can't be read");
        println!("{again:?}");
        assert_eq!(again.left.as_ref(), Some(&left), "it went on in what the first left");
        assert_eq!(count(&left), kept, "what the first sent is still there");
        let cancel = AtomicBool::new(false);
        let stopped = carry_between(
            Mode::Move,
            &source,
            &dest,
            size_of(&source, &AtomicBool::new(false)).unwrap(),
            &cancel,
            &mut |_, _, stage, _| {
                // Once it's sending, after it found what the first left.
                if stage.is_some_and(|stage| stage.starts_with("getting ready")) {
                    cancel.store(true, Ordering::Relaxed);
                }
            },
        )
        .expect_err("it was stopped");
        assert_eq!(stopped.left.as_ref(), Some(&left), "a stop keeps what an earlier paste sent");
        assert_eq!(count(&left), kept);
        std::process::Command::new("chmod").arg("644").arg(&locked).status().unwrap();
        let carried = carry_between(
            Mode::Move,
            &source,
            &dest,
            size_of(&source, &AtomicBool::new(false)).unwrap(),
            &AtomicBool::new(false),
            &mut |_, _, _, _| {},
        )
        .unwrap();
        println!("{carried:?}");
        assert_eq!(carried.target, left, "it went on in what the first left");
        assert!(!source.exists());
    }

    /// TOCA_TEST_FROM a file.
    #[test]
    #[ignore]
    fn moves_one_file() {
        let (source, dest) = ends();
        let carried = carry_between(
            Mode::Move,
            &source,
            &dest,
            size_of(&source, &AtomicBool::new(false)).unwrap(),
            &AtomicBool::new(false),
            &mut |_, _, _, _| {},
        )
        .unwrap();
        println!("{carried:?}");
        assert!(carried.target.is_file());
        assert!(!source.exists());
        assert_eq!(carried.stayed, None);
    }

    /// With RCLONE_BWLIMIT set low enough that the copy takes some seconds.
    #[test]
    #[ignore]
    fn stops_midway() {
        let (source, dest) = ends();
        let before = count(&source);
        let cancel = AtomicBool::new(false);
        let mut seen = Vec::new();
        let stopped = carry_between(
            Mode::Move,
            &source,
            &dest,
            size_of(&source, &AtomicBool::new(false)).unwrap(),
            &cancel,
            &mut |done, total, stage, eta| {
                seen.push((done, total, stage.is_some(), eta));
                if done > 0 && done < total {
                    cancel.store(true, Ordering::Relaxed);
                }
            },
        )
        .expect_err("it was stopped");
        println!("{stopped:?}\n{seen:?}");
        assert_eq!(stopped.error.kind(), io::ErrorKind::Interrupted);
        assert!(stopped.removed_from.is_some(), "the unfinished copy was taken away");
        assert!(seen.iter().any(|(done, total, _, _)| *done > 0 && done < total), "it heard how far it got");
        assert_eq!(count(&source), before, "every original stayed");
        let name = source.file_name().unwrap();
        assert!(!dest.join(name).exists(), "nothing is left at the destination");
    }
}
