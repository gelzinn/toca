//! Copying or moving from one cloud account to another. rclone takes it from one service to the
//! other itself: written through the destination's mount it would land in this computer's
//! cache, to be sent on later, while a move had already put the originals in the trash, and a
//! service refusing it then would go unseen.
//!
//! A move copies first, leaving the originals as they are until the copy is whole; then only
//! what's the same at the destination is deleted, into the service's own trash, and the folder
//! last, if nothing is left in it.

use std::{
    io::{self, BufRead, BufReader, Read},
    path::{Path, PathBuf},
    process::{Command, ExitStatus, Stdio},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
    time::Duration,
};

use crate::{
    cloud::{self, rclone, said_back},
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
    /// A move left something behind, which wasn't the same at the destination.
    pub stayed: bool,
}

/// One end: the account rclone calls `name`, mounted at `point`, and where in it, from its top.
struct End {
    name: String,
    point: PathBuf,
    inside: String,
}

impl End {
    fn of(path: &Path) -> Option<Self> {
        let (name, point) = cloud::holding(path)?;
        let inside = path.strip_prefix(&point).ok()?.to_str()?.to_string();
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

/// Copies or moves `source` into the folder `dest`, in another account, under a name free
/// there. `progress` hears the bytes copied and how many there are. Setting `cancel` stops it.
pub fn carry(
    mode: Mode,
    source: &Path,
    dest: &Path,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(u64, u64),
) -> io::Result<Carried> {
    let (Some(from), Some(_)) = (End::of(source), End::of(dest)) else {
        return Err(io::Error::other("it isn't in a cloud account"));
    };
    if mode == Mode::Move && !cloud::keeps_deleted_from(&from.name) {
        let why = format!("{} doesn't keep what's deleted: copy it instead", from.service());
        return Err(io::Error::new(io::ErrorKind::Unsupported, why));
    }
    carry_between(mode, source, dest, cancel, progress)
}

fn carry_between(
    mode: Mode,
    source: &Path,
    dest: &Path,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(u64, u64),
) -> io::Result<Carried> {
    let (Some(from), Some(to)) = (End::of(source), End::of(dest)) else {
        return Err(io::Error::other("it isn't in a cloud account"));
    };
    let folder = std::fs::symlink_metadata(source)?.is_dir();
    let name = source.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
    let bytes = if folder { size(&from.remote(None), cancel)? } else { std::fs::metadata(source)?.len() };
    progress(0, bytes);
    if let Some(free) = free_space(&to.name)
        && bytes > free
    {
        let (needed, free) = (crate::fmt::size(bytes), crate::fmt::size(free));
        return Err(io::Error::other(format!("{} has {free} free, and this takes {needed}", to.service())));
    }
    let target = free_name_there(&to, &name, cancel)?;
    let (source_remote, target_remote) = (from.remote(None), to.remote(Some(&target)));

    let verb = if folder { "copy" } else { "copyto" };
    let mut copy = rclone([verb, source_remote.as_str(), target_remote.as_str()]);
    copy.args(["--check-first", "--fast-list", "--use-json-log", "-v", "--stats", "1s"]);
    if folder {
        copy.arg("--create-empty-src-dirs");
    }
    let copied = watched(&mut copy, cancel, |line| {
        if let Some((done, total)) = stats(line) {
            progress(done, total.max(bytes));
        }
    });
    let failed = match copied {
        Ok(ran) if ran.status.success() => None,
        Ok(ran) if full(&ran.errors) => Some(io::Error::other(format!("there isn't room for it in {}", to.service()))),
        Ok(ran) => Some(io::Error::other(said_back(&ran.errors, "rclone couldn't copy it"))),
        Err(error) => Some(error),
    };
    if let Some(error) = failed {
        // What the copy left goes, into the destination's trash where it keeps one: the name was
        // free, so it's only what this put there.
        let mut purge = rclone([if folder { "purge" } else { "deletefile" }, target_remote.as_str()]);
        let _ = watched(&mut purge, &AtomicBool::new(false), |_| {});
        refresh(&to.point);
        return Err(error);
    }

    let mut stayed = false;
    if mode == Mode::Move {
        // Only what's the same at the destination is deleted: a file added meanwhile is sent
        // first, and one rclone left out of the copy is sent or stays.
        let verb = if folder { "move" } else { "moveto" };
        let mut moving = rclone([verb, source_remote.as_str(), target_remote.as_str()]);
        moving.args(["--fast-list", "--use-json-log", "-v"]);
        if folder {
            moving.args(["--delete-empty-src-dirs", "--create-empty-src-dirs"]);
        }
        let moved = watched(&mut moving, cancel, |_| {});
        match moved {
            Ok(ran) if ran.status.success() => {}
            Ok(ran) => {
                refresh(&from.point);
                refresh(&to.point);
                let why = said_back(&ran.errors, "rclone couldn't take the originals away");
                return Err(io::Error::other(format!("Copied, but the originals stayed: {why}")));
            }
            Err(error) => {
                refresh(&from.point);
                refresh(&to.point);
                return Err(error);
            }
        }
        if folder {
            // rmdir takes only an empty folder: one that isn't means something stayed.
            let mut rmdir = rclone(["rmdir", source_remote.as_str()]);
            stayed = !watched(&mut rmdir, &AtomicBool::new(false), |_| {}).is_ok_and(|ran| ran.status.success());
        }
    }
    refresh(&from.point);
    refresh(&to.point);
    let target = dest.join(&target);
    // The mounts take the signal in their own time: the window reads them once they show it.
    settle(&target, true);
    if mode == Mode::Move && !stayed {
        settle(source, false);
    }
    Ok(Carried { target, from: from.service(), to: to.service(), stayed })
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
    let ran = watched(&mut command, cancel, |_| {})?;
    if !ran.status.success() {
        return Err(io::Error::other(said_back(&ran.errors, "rclone couldn't find it")));
    }
    let size: Size = serde_json::from_str(&ran.stdout).map_err(|_| io::Error::other("rclone couldn't count it"))?;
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
    let ran = watched(&mut command, &AtomicBool::new(false), |_| {}).ok()?;
    ran.status.success().then(|| serde_json::from_str::<About>(&ran.stdout).ok()?.free).flatten()
}

/// A name for `name` free in the folder `to` in its account, asked of the service itself: the
/// mount's listing may not know yet what's arrived there some other way.
fn free_name_there(to: &End, name: &str, cancel: &AtomicBool) -> io::Result<String> {
    let (stem, ext) = split_extension(name);
    for n in 1..100 {
        let candidate = if n == 1 { name.to_string() } else { format!("{stem} ({n}){ext}") };
        let remote = to.remote(Some(&candidate));
        let mut stat = rclone(["lsjson", remote.as_str(), "--stat", "--no-mimetype", "--no-modtime"]);
        let ran = watched(&mut stat, cancel, |_| {})?;
        // 3 and 4 are rclone's "directory not found" and "file not found".
        match ran.status.code() {
            Some(0) => continue,
            Some(3 | 4) => return Ok(candidate),
            _ if ran.errors.contains("not found") => return Ok(candidate),
            _ => return Err(io::Error::other(said_back(&ran.errors, "rclone couldn't look in the destination"))),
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

/// The bytes copied and how many there are, from a line of rclone's JSON log that has them.
fn stats(line: &str) -> Option<(u64, u64)> {
    let value: serde_json::Value = serde_json::from_str(line).ok()?;
    let stats = value.get("stats")?;
    Some((stats.get("bytes")?.as_u64()?, stats.get("totalBytes")?.as_u64().unwrap_or(0)))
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

/// What a run of rclone said.
struct Ran {
    status: ExitStatus,
    stdout: String,
    /// The errors it logged, one a line.
    errors: String,
}

/// Runs `command`, handing `line` each line it logs as it comes, and kills it once `cancel` is
/// set: a copy between accounts can take hours, and Esc or quitting stops it.
fn watched(command: &mut Command, cancel: &AtomicBool, mut line: impl FnMut(&str)) -> io::Result<Ran> {
    let mut child = command.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn()?;
    let mut stdout = child.stdout.take().expect("piped");
    let reading = thread::spawn(move || {
        let mut text = String::new();
        let _ = stdout.read_to_string(&mut text);
        text
    });
    let stderr = child.stderr.take().expect("piped");
    let (lines, said) = mpsc::channel();
    thread::spawn(move || {
        for line in BufReader::new(stderr).lines().map_while(Result::ok) {
            if lines.send(line).is_err() {
                break;
            }
        }
    });
    let mut errors = String::new();
    loop {
        if cancel.load(Ordering::Relaxed) {
            let _ = child.kill();
            let _ = child.wait();
            return Err(io::Error::new(io::ErrorKind::Interrupted, "Stopped"));
        }
        match said.recv_timeout(Duration::from_millis(200)) {
            Ok(text) => {
                if is_error(&text) {
                    errors.push_str(&text);
                    errors.push('\n');
                }
                line(&text);
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }
    let status = child.wait()?;
    let stdout = reading.join().unwrap_or_default();
    Ok(Ran { status, stdout, errors })
}

/// Whether a line rclone logged is an error: a JSON one says its level, a plain one is kept.
fn is_error(line: &str) -> bool {
    match serde_json::from_str::<serde_json::Value>(line) {
        Ok(value) => matches!(value.get("level").and_then(|level| level.as_str()), Some("error" | "critical")),
        Err(_) => !line.trim().is_empty(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_how_far_a_copy_has_got() {
        let line = r#"{"level":"info","msg":"stats","stats":{"bytes":2048,"totalBytes":90000,"eta":3}}"#;
        assert_eq!(stats(line), Some((2048, 90000)));
        assert_eq!(stats(r#"{"level":"info","msg":"Copied (new)","object":"a.txt"}"#), None);
        assert_eq!(stats("2026/12/12 13:00:00 NOTICE: plain"), None);
    }

    #[test]
    fn knows_a_full_account() {
        assert!(full(r#"{"level":"error","msg":"Failed to copy: path/insufficient_space/.."}"#));
        assert!(full("googleapi: Error 403: The user's Drive storage quota has been exceeded., storageQuotaExceeded"));
        assert!(!full("dial tcp: lookup www.googleapis.com: no such host"));
    }

    #[test]
    fn keeps_only_errors() {
        assert!(is_error(r#"{"level":"error","msg":"Failed to copy: quota exceeded"}"#));
        assert!(!is_error(r#"{"level":"info","msg":"Copied (new)"}"#));
        assert!(is_error("Failed to create file system: didn't find section in config file"));
    }

    /// Moves a folder between two accounts mounted from a throwaway config: run by hand, with
    /// TOCA_TEST_FROM and TOCA_TEST_TO set to a folder in one mount and a folder in another.
    #[test]
    #[ignore]
    fn moves_a_folder_between_mounted_accounts() {
        let source = PathBuf::from(std::env::var("TOCA_TEST_FROM").unwrap());
        let dest = PathBuf::from(std::env::var("TOCA_TEST_TO").unwrap());
        let mut seen = Vec::new();
        let carried = carry_between(Mode::Move, &source, &dest, &AtomicBool::new(false), &mut |done, total| {
            seen.push((done, total))
        })
        .unwrap();
        println!("{carried:?} {:?}", seen.last());
        assert!(carried.target.is_dir(), "the destination's mount shows it at once");
        assert!(!source.exists(), "the source's mount no longer shows it");
        assert!(!carried.stayed);
        assert_eq!(seen.first().map(|(done, _)| *done), Some(0));
    }
}

#[cfg(test)]
mod failing {
    use super::*;

    /// A move whose copy fails leaves every original where it was: run by hand as the one above,
    /// with TOCA_TEST_TO a folder the destination's service won't write in.
    #[test]
    #[ignore]
    fn a_failed_copy_leaves_the_originals() {
        let source = PathBuf::from(std::env::var("TOCA_TEST_FROM").unwrap());
        let dest = PathBuf::from(std::env::var("TOCA_TEST_TO").unwrap());
        let before = std::fs::read_dir(&source).unwrap().count();
        let failed = carry_between(Mode::Move, &source, &dest, &AtomicBool::new(false), &mut |_, _| {});
        println!("{failed:?}");
        assert!(failed.is_err());
        assert_eq!(std::fs::read_dir(&source).unwrap().count(), before);
    }
}
