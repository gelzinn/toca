//! Cloud accounts, reached through rclone: whether it's installed, the accounts it has, what
//! each may do, and whether its sign-in still works.
//!
//! rclone keeps each account's tokens in its config. toca reads only the settings `KEPT` names,
//! from rclone's redacted copy, and never shows or logs what rclone says about a failure, which
//! could carry one: a failure becomes one of a few plain answers.

use std::{
    collections::HashMap,
    fs::File,
    io::{self, Read, Seek, SeekFrom},
    ops::Range,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{
        LazyLock, Mutex, PoisonError,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

use serde::Deserialize;

/// The settings of an account toca reads; anything else in rclone's config stays unread.
const KEPT: [&str; 7] = ["type", "scope", "drive_type", "provider", "use_trash", "hard_delete", "team_drive"];

/// How long a check of an account may take before it counts as unreachable.
const CHECK_LIMIT: Duration = Duration::from_secs(40);

/// rclone, installed, and the accounts it has.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Rclone {
    pub version: String,
    /// Empty when there are none, or when rclone couldn't list them (`listed` says which).
    pub remotes: Vec<Remote>,
    pub listed: bool,
    /// Where rclone keeps its config, to follow a sign-in finishing.
    pub config: Option<PathBuf>,
    /// The accounts mounted, by name, and where.
    pub mounted: HashMap<String, PathBuf>,
}

/// An account rclone reaches, which it calls a remote.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Remote {
    pub name: String,
    /// rclone's name for the service: `drive`, `onedrive`, `s3`…
    pub kind: String,
    /// What a Google Drive sign-in was granted, such as `drive.readonly`.
    pub scope: Option<String>,
    /// Which OneDrive: `personal`, `business` or `documentLibrary`.
    pub drive_type: Option<String>,
    /// Whose S3 storage it is, as rclone names them: `Cloudflare`, `AWS`…
    pub provider: Option<String>,
    /// Whether what's deleted from it goes to the service's own trash, to be restored there.
    pub keeps_deleted: bool,
    /// Whether it's a Google shared drive rather than someone's own Drive.
    pub shared_drive: bool,
}

/// Whether an account's sign-in works, as far as asking the service tells.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    Checking,
    /// It answered: with how much of its space is used, when it says.
    SignedIn {
        used: Option<u64>,
        total: Option<u64>,
    },
    /// The sign-in was refused: expired, taken back, or never finished.
    SignedOut,
    /// No answer: no network, or the service didn't answer in time.
    Unreachable,
    /// The service turned the request away for now, having had too many: rclone's own Google
    /// Drive sign-in, which many people share, often is.
    Limited,
    /// rclone failed for a reason of its own.
    Failed,
}

impl Status {
    /// What's wrong with the account, when something is, as said beside it: nothing while it's
    /// fine or still being checked.
    pub fn trouble(self) -> Option<&'static str> {
        match self {
            Status::SignedOut => Some("the sign-in expired or was taken back"),
            Status::Unreachable => Some("couldn't reach it"),
            Status::Limited => Some("the service is turning requests away for now"),
            Status::Failed => Some("couldn't check the sign-in"),
            Status::Checking | Status::SignedIn { .. } => None,
        }
    }

    /// What a mounted account's space says of it: signed in, with the space, when the service
    /// told rclone; nothing when rclone gave the petabyte with none of it used that it gives for
    /// a space it doesn't know, which it also does when the service didn't answer it.
    pub fn of_space(space: crate::drives::Space) -> Option<Status> {
        (space.used > 0 && space.total < 1 << 50)
            .then_some(Status::SignedIn { used: Some(space.used), total: Some(space.total) })
    }

    /// Whether signing in again is what this account needs.
    pub fn needs_sign_in(self) -> bool {
        self == Status::SignedOut
    }
}

/// rclone and its accounts, or None when it isn't installed or doesn't answer.
pub fn find() -> Option<Rclone> {
    let output = rclone(["version"]).output().ok()?;
    let version = parse_version(&String::from_utf8_lossy(&output.stdout))?;
    let (remotes, listed) = match remotes() {
        Some(remotes) => (remotes, true),
        None => (Vec::new(), false),
    };
    Some(Rclone { version, remotes, listed, config: config_file(), mounted: mounted() })
}

/// The accounts in rclone's config, with the settings toca reads; None when rclone can't list
/// them, as when its config is encrypted.
pub fn remotes() -> Option<Vec<Remote>> {
    let listed = rclone(["listremotes", "--json"]).output().ok().filter(|output| output.status.success())?;
    let names = parse_remotes(&listed.stdout)?;
    let redacted = rclone(["config", "redacted"]).output().ok().filter(|output| output.status.success());
    let mut settings =
        redacted.map(|output| parse_redacted(&String::from_utf8_lossy(&output.stdout))).unwrap_or_default();
    Some(
        names
            .into_iter()
            .filter(|(name, _)| !crate::sign_in::being_added(name))
            .map(|(name, kind)| {
                let mut kept = settings.remove(&name).unwrap_or_default();
                let keeps_deleted = keeps_deleted(
                    &kind,
                    kept.get("use_trash").map(String::as_str),
                    kept.get("hard_delete").map(String::as_str),
                );
                let shared_drive = kept.contains_key("team_drive");
                Remote {
                    scope: kept.remove("scope"),
                    drive_type: kept.remove("drive_type"),
                    provider: kept.remove("provider"),
                    name,
                    kind,
                    keeps_deleted,
                    shared_drive,
                }
            })
            .collect(),
    )
}

/// Asks the service how much space the account uses, which takes a working sign-in; a service
/// that can't say is asked for its top folder's names instead.
pub fn check(name: &str) -> Status {
    let remote = format!("{name}:");
    let quick = ["--contimeout", "10s", "--timeout", "20s", "--retries", "1", "--low-level-retries", "1"];
    let about = run_for(rclone(["about", remote.as_str(), "--json"]).args(quick), CHECK_LIMIT);
    let Some((ok, stdout, stderr)) = about else { return Status::Unreachable };
    if !ok && unsupported(&stderr) {
        let listing = ["lsf", remote.as_str(), "--dirs-only", "--max-depth", "1"];
        return match run_for(rclone(listing).args(quick), CHECK_LIMIT) {
            Some((true, _, _)) => Status::SignedIn { used: None, total: None },
            Some((false, _, stderr)) => classify_failure(&stderr),
            None => Status::Unreachable,
        };
    }
    if ok { parse_about(&stdout) } else { classify_failure(&stderr) }
}

/// How long a mounted account is given to say how full it is before the service is asked
/// instead: rclone retries a request the service turned away, for minutes.
pub const MOUNT_PATIENCE: Duration = Duration::from_secs(5);

/// How an account is doing. Mounted, it's asked of the mount, whose connection works already,
/// rather than of the service once more; when the mount doesn't answer in time, or says nothing
/// of the space, the service is asked.
pub fn check_account(name: &str, mounted_at: Option<&std::path::Path>) -> Status {
    let answer = mounted_at.map(|point| crate::drives::measure(point, MOUNT_PATIENCE));
    match answer {
        Some(crate::drives::Measured::Space(space)) => Status::of_space(space).unwrap_or_else(|| check(name)),
        _ => check(name),
    }
}

/// Where toca mounts the accounts: in the session's runtime folder, as the desktop's own online
/// accounts are, so nothing is left in the home folder and it's all gone at logout.
pub fn mount_root() -> PathBuf {
    let runtime = std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from).filter(|dir| dir.is_absolute());
    let runtime = runtime.unwrap_or_else(|| PathBuf::from(format!("/run/user/{}", rustix::process::getuid().as_raw())));
    runtime.join("toca/cloud")
}

/// Where `remote` is mounted: a folder named for its service, which the sidebar shows as the
/// drive's name, with the account's name too when another account is of the same service.
pub fn mount_point(remote: &Remote, all: &[Remote]) -> PathBuf {
    mount_root().join(label(remote, all).replace('/', "-"))
}

/// What an account is called: its service's name, with the account's own name too when
/// another account is of the same service.
pub fn label(remote: &Remote, all: &[Remote]) -> String {
    let service = service(remote);
    let shared = all.iter().any(|other| other.name != remote.name && self::service(other) == service);
    if shared { format!("{service} ({})", remote.name) } else { service }
}

/// The accounts mounted now, by rclone's name for each, and where.
pub fn mounted() -> HashMap<String, PathBuf> {
    crate::mounts::Table::read()
        .cloud()
        .filter_map(|mount| Some((mount.source.strip_suffix(':')?.to_string(), mount.point.clone())))
        .collect()
}

/// Whether `path` is in a cloud account toca mounted, or another rclone mount: reading what's
/// there fetches it over the network.
pub fn holds(path: &std::path::Path) -> bool {
    crate::mounts::Table::read().at(path).is_some_and(|mount| crate::mounts::is_cloud(&mount.fs_type))
}

/// Whether what rclone deletes from an account of `kind` goes to the service's trash: Google
/// Drive's unless `use_trash` is off, OneDrive's recycle bin unless `hard_delete` is on, and
/// Dropbox's and Box's, which keep what's deleted for a while. Anything else deletes for good.
fn keeps_deleted(kind: &str, use_trash: Option<&str>, hard_delete: Option<&str>) -> bool {
    match kind {
        "drive" => use_trash != Some("false"),
        "onedrive" => hard_delete != Some("true"),
        "dropbox" | "box" => true,
        _ => false,
    }
}

/// The cloud account whose mount `path` is in: its name in rclone, and where it's mounted.
pub fn holding(path: &std::path::Path) -> Option<(String, PathBuf)> {
    let table = crate::mounts::Table::read();
    let mount = table.at(path).filter(|mount| crate::mounts::is_cloud(&mount.fs_type))?;
    Some((mount.source.trim_end_matches(':').to_string(), mount.point.clone()))
}

/// The accounts as rclone last said, and when.
static ACCOUNTS: LazyLock<Mutex<Option<(Instant, Vec<Remote>)>>> = LazyLock::new(Default::default);

/// The account `name`, as its settings say. rclone is asked once a minute at most, however
/// many files are changed in it.
fn account(name: &str) -> Option<Remote> {
    let mut asked = ACCOUNTS.lock().unwrap_or_else(PoisonError::into_inner);
    if asked.as_ref().is_none_or(|(at, _)| at.elapsed() > Duration::from_secs(60)) {
        *asked = Some((Instant::now(), remotes().unwrap_or_default()));
    }
    asked.as_ref()?.1.iter().find(|remote| remote.name == name).cloned()
}

/// Forgets what rclone said of the accounts, once its config changed.
pub fn forget_accounts() {
    *ACCOUNTS.lock().unwrap_or_else(PoisonError::into_inner) = None;
}

/// The accounts mounted to read only whose sign-in now lets toca change their files, or the
/// other way round, with where each is mounted: signed in again since, they're to be mounted
/// again as the sign-in allows.
pub fn mounted_wrongly(remotes: &[Remote]) -> Vec<(Remote, PathBuf)> {
    wrongly(&crate::mounts::Table::read(), remotes)
}

fn wrongly(table: &crate::mounts::Table, remotes: &[Remote]) -> Vec<(Remote, PathBuf)> {
    table
        .cloud()
        .filter_map(|mount| {
            let name = mount.source.strip_suffix(':')?;
            let remote = remotes.iter().find(|remote| remote.name == name)?;
            (mount.read_only != read_only(remote)).then(|| (remote.clone(), mount.point.clone()))
        })
        .collect()
}

/// Mounts `remote`, mounted at `point`, again, as its sign-in now allows. A file open in it, as
/// a video playing, keeps it mounted as it was.
pub fn remount(remote: &Remote, all: &[Remote], point: &Path) -> Result<PathBuf, &'static str> {
    let unmounted = crate::drives::unmount_command(point).stdout(Stdio::null()).stderr(Stdio::null()).status();
    if !unmounted.is_ok_and(|status| status.success()) {
        return Err("its folder is in use");
    }
    mount(remote, all)
}

/// Whether the account `name` keeps what's deleted from it.
pub fn keeps_deleted_from(name: &str) -> bool {
    account(name).is_some_and(|remote| remote.keeps_deleted)
}

/// `error`, from changing `path`, saying why when `path` is in an account mounted read-only
/// because its sign-in only lets toca see the files: the system says only "Read-only file
/// system".
pub fn explained(path: &Path, error: io::Error) -> io::Error {
    explain(error, || {
        let (name, point) = holding(path)?;
        account(&name).filter(read_only)?;
        Some(point.file_name().map_or(name, |n| n.to_string_lossy().into_owned()))
    })
}

/// `error`, saying why when it's the system refusing a change and `seeing_only` names the
/// account whose sign-in only lets toca see the files.
fn explain(error: io::Error, seeing_only: impl FnOnce() -> Option<String>) -> io::Error {
    if error.kind() != io::ErrorKind::ReadOnlyFilesystem {
        return error;
    }
    match seeing_only() {
        Some(service) => {
            let why = format!("{service}'s sign-in only lets toca see your files, not change them");
            io::Error::new(io::ErrorKind::ReadOnlyFilesystem, why)
        }
        None => error,
    }
}

/// How much of a played file is fetched before its player opens it: the start, enough to
/// begin, and the end, where a video often keeps the index its player reads first.
const PLAYED_START: u64 = 16 << 20;
const PLAYED_END: u64 = 4 << 20;

/// The parts of a file of `size` bytes in a cloud account to fetch before it's opened: all of
/// it, as the program opening it reads it whole, but for a video or a song, `played`, whose
/// player reads it as it plays, only the start and the end. A file whose size isn't known, as a
/// Google document's, is read to its end.
pub fn parts_to_fetch(size: u64, played: bool) -> Vec<Range<u64>> {
    match size {
        0 => vec![0..u64::MAX],
        _ if played && size > PLAYED_START + PLAYED_END => vec![0..PLAYED_START, size - PLAYED_END..size],
        _ => vec![0..size],
    }
}

/// A Google document, Docs, Sheets or Slides, at `path` in a Google Drive account's mount,
/// brought down whole by `rclone copyto` into toca's cache. Drive makes one into a file only
/// when it's asked for it, so its size isn't known beforehand, and rclone's mount may give it as
/// an empty file, where a copy gets all of it. None when `path` isn't in a Drive account, or
/// the copy is empty too.
pub fn copy_document(path: &Path) -> io::Result<Option<PathBuf>> {
    let Some((name, inside)) = in_drive(path) else { return Ok(None) };
    let copy = crate::store::cache_dir().join("documents").join(&name).join(&inside);
    // Read-only, so its program doesn't let changes be saved where they'd never reach Drive.
    let _ = std::fs::remove_file(&copy);
    let copied = copy_document_to(path, &copy)?;
    if copied {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&copy, std::fs::Permissions::from_mode(0o444))?;
    }
    Ok(copied.then_some(copy))
}

/// Brings the file at `path`, in a Google Drive account's mount, down whole to `to` by rclone,
/// a Google document made into a file on the way: whether there's anything in it. False outside
/// a Drive account.
pub fn copy_document_to(path: &Path, to: &Path) -> io::Result<bool> {
    let Some((name, inside)) = in_drive(path) else { return Ok(false) };
    if let Some(dir) = to.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let source = format!("{name}:{inside}");
    let mut command = rclone(["copyto", source.as_str()]);
    command.arg(to);
    match run_for(&mut command, Duration::from_secs(300)) {
        Some((true, _, _)) => Ok(std::fs::metadata(to).is_ok_and(|meta| meta.len() > 0)),
        Some((false, _, stderr)) => Err(io::Error::other(said_back(&stderr, "rclone couldn't bring it down"))),
        None => Err(io::Error::other("rclone took too long to bring it down")),
    }
}

/// The page of the file at `path`, in a Google Drive account's mount, on Drive's site, where any
/// file shows without being brought down, Google's documents as themselves. Found by its id,
/// which rclone asks Drive for: a page only the account can open, where rclone's links would
/// share the file with anyone who has the address. None outside a Drive account.
pub fn site_page(path: &Path) -> io::Result<Option<String>> {
    let Some((name, inside)) = in_drive(path) else { return Ok(None) };
    let source = format!("{name}:{inside}");
    let mut command = rclone(["lsjson", source.as_str()]);
    command.args(["--stat", "--no-mimetype", "--no-modtime"]);
    match run_for(&mut command, Duration::from_secs(60)) {
        Some((true, stdout, _)) => match drive_id(&stdout) {
            Some(id) => Ok(Some(format!("https://drive.google.com/open?id={id}"))),
            None => Err(io::Error::other("Google Drive didn't say where it is")),
        },
        Some((false, _, stderr)) => Err(io::Error::other(said_back(&stderr, "rclone couldn't find it"))),
        None => Err(io::Error::other("Google Drive took too long to answer")),
    }
}

/// The id in `rclone lsjson --stat`'s answer, if it's one Drive gives: letters, digits, - and _.
fn drive_id(json: &str) -> Option<String> {
    #[derive(serde::Deserialize)]
    struct Stat {
        #[serde(rename = "ID")]
        id: String,
    }
    let id = serde_json::from_str::<Stat>(json).ok()?.id;
    let fits = !id.is_empty() && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
    fits.then_some(id)
}

/// Whether `path` is in a Google Drive account's mount.
pub fn in_drive_account(path: &Path) -> bool {
    in_drive(path).is_some()
}

/// The account's name and where `path` is in it, when it's a file in a Google Drive account's
/// mount.
fn in_drive(path: &Path) -> Option<(String, String)> {
    let (name, point) = holding(path)?;
    account(&name).filter(|remote| remote.kind == "drive")?;
    let inside = path.strip_prefix(&point).ok().filter(|inside| !inside.as_os_str().is_empty())?;
    Some((name, inside.to_str()?.to_string()))
}

/// What rclone's complaint comes to, in words of toca's own.
pub(crate) fn said_back(stderr: &str, otherwise: &'static str) -> &'static str {
    match classify_failure(stderr) {
        Status::SignedOut => "the sign-in expired: sign in again in Settings",
        Status::Unreachable => "couldn't reach the service",
        Status::Limited => "the service turned toca away for now",
        _ => otherwise,
    }
}

/// Reads `parts` of the file at `path` through its account's mount, which has rclone bring
/// them down into its cache, so the program it's then handed to doesn't wait on the service.
/// `done` counts the bytes read as they come; setting `stop` stops it, with `false` back.
pub fn fetch(path: &Path, parts: &[Range<u64>], done: &AtomicU64, stop: &AtomicBool) -> io::Result<bool> {
    let mut file = File::open(path)?;
    let mut buffer = vec![0; 1 << 20];
    for part in parts {
        file.seek(SeekFrom::Start(part.start))?;
        let mut left = part.end - part.start;
        while left > 0 {
            if stop.load(Ordering::Relaxed) {
                return Ok(false);
            }
            let want = left.min(buffer.len() as u64) as usize;
            let read = file.read(&mut buffer[..want])?;
            if read == 0 {
                break;
            }
            left -= read as u64;
            done.fetch_add(read as u64, Ordering::Relaxed);
        }
    }
    Ok(true)
}

/// Whether rclone hears from the account's service what changed in it, which keeps the
/// folders it has listed up to date: Google Drive, OneDrive and Dropbox tell it.
fn reports_changes(remote: &Remote) -> bool {
    matches!(remote.kind.as_str(), "drive" | "onedrive" | "dropbox")
}

/// The account mounted at `point`, if one is.
pub fn mounted_at(point: &std::path::Path) -> Option<String> {
    mounted().into_iter().find(|(_, at)| at == point).map(|(name, _)| name)
}

/// Mounts `remote` at its mount point, in the background of the session: rclone stays to serve
/// it after toca closes. Files read are kept in rclone's cache, so opening one again doesn't
/// fetch it again, and an account that can only read is mounted to only read.
pub fn mount(remote: &Remote, all: &[Remote]) -> Result<PathBuf, &'static str> {
    // A second mount of the same account would stack on the first: one mount at a time, each
    // looking first whether it's needed.
    static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());
    let _turn = ONE_AT_A_TIME.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(point) = mounted().remove(&remote.name) {
        return Ok(point);
    }
    let point = mount_point(remote, all);
    std::fs::create_dir_all(&point).map_err(|_| "couldn't make the folder to mount it in")?;
    let log = mount_root().with_file_name(format!("rclone-{}.log", remote.name));
    let _ = std::fs::remove_file(&log);
    let target = format!("{}:", remote.name);
    let mut command = rclone(["mount", target.as_str()]);
    // The mount table names the account as --devname has it; rclone's own name for some
    // accounts is what they stand for, as an alias's folder.
    command.arg(&point).args(["--daemon", "--vfs-cache-mode", "full", "--devname", target.as_str()]);
    if read_only(remote) {
        command.arg("--read-only");
    }
    // A service that tells rclone what changed keeps the listings rclone holds fresh, so they're
    // kept for as long as the mount runs: a folder opened once opens at once after that, rather
    // than being fetched again once rclone's five minutes are up.
    if reports_changes(remote) {
        command.args(["--dir-cache-time", "1000h"]);
    }
    // The rclone left serving the mount would hold pipes open for as long as it runs: what it
    // says goes to a file, read only if the mount doesn't come up.
    command.arg("--log-file").arg(&log).stdout(Stdio::null()).stderr(Stdio::null());
    if succeeds_within(&mut command, Duration::from_secs(90)) {
        Ok(point)
    } else {
        let _ = std::fs::remove_dir(&point);
        Err(mount_failure(&std::fs::read_to_string(&log).unwrap_or_default()))
    }
}

/// Why a mount didn't come up, from the words rclone logged; the words go no further.
fn mount_failure(log: &str) -> &'static str {
    let said = log.to_lowercase();
    if said.contains("didn't find section in config") {
        "rclone no longer has this account"
    } else if ["fusermount", "/dev/fuse", "fuse: device not found"].iter().any(|word| said.contains(word)) {
        "FUSE isn't working on this computer"
    } else if ["already mounted", "not empty", "busy"].iter().any(|word| said.contains(word)) {
        "its folder is in use"
    } else if ["accessnotconfigured", "service_disabled"].iter().any(|word| said.contains(word)) {
        // Signed in with a Google client of one's own, whose project hasn't the Drive API on.
        "the Google Drive API isn't on in your Google Cloud project; turn it on, wait a few minutes and try again"
    } else {
        match classify_failure(&said) {
            Status::SignedOut => "the sign-in expired",
            Status::Unreachable => "couldn't reach it",
            _ => "couldn't mount it",
        }
    }
}

/// Runs `command` for at most `limit`, stopping it then: whether it ended in success.
fn succeeds_within(command: &mut Command, limit: Duration) -> bool {
    let Ok(mut child) = command.spawn() else { return false };
    let started = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return status.success(),
            Ok(None) if started.elapsed() < limit => thread::sleep(Duration::from_millis(100)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return false;
            }
        }
    }
}

/// What installs rclone, asking for the password in a terminal: Omarchy's installer, or else
/// pacman's.
pub fn install_command() -> Vec<String> {
    let words: &[&str] = if crate::launch::on_path("omarchy") {
        &["omarchy", "pkg", "add", "rclone"]
    } else {
        &["sudo", "pacman", "-S", "--needed", "rclone"]
    };
    words.iter().map(|word| word.to_string()).collect()
}

/// Where rclone is put when it's installed, to follow it arriving.
pub const INSTALLED_AT: &str = "/usr/bin/rclone";

/// The service's name as people know it.
pub fn service(remote: &Remote) -> String {
    let name = match remote.kind.as_str() {
        "drive" => "Google Drive",
        "onedrive" => match remote.drive_type.as_deref() {
            Some("business") => "OneDrive for work or school",
            Some("documentLibrary") => "SharePoint",
            _ => "OneDrive",
        },
        "dropbox" => "Dropbox",
        "box" => "Box",
        "pcloud" => "pCloud",
        "mega" => "MEGA",
        "protondrive" => "Proton Drive",
        "icloud" | "iclouddrive" => "iCloud Drive",
        "s3" => match remote.provider.as_deref() {
            Some("Cloudflare") => "Cloudflare R2",
            _ => "S3 storage",
        },
        "b2" => "Backblaze B2",
        "gcs" | "google cloud storage" => "Google Cloud Storage",
        "azureblob" => "Azure Blob Storage",
        "webdav" => "WebDAV",
        "sftp" => "SFTP",
        "ftp" => "FTP",
        "smb" => "Windows share",
        "crypt" => "Encrypted folder",
        "alias" => "Folder alias",
        "union" | "combine" => "Combined accounts",
        "local" => "This computer",
        other => return other.to_string(),
    };
    name.to_string()
}

/// What the account lets rclone, and so toca, do with its files, in words.
pub fn reach(remote: &Remote) -> &'static str {
    if remote.kind != "drive" {
        return "Can see, change and delete what its sign-in reaches.";
    }
    match drive_scope(remote) {
        "drive.readonly" => "Can see and download your files, not change them.",
        "drive.file" => "Can reach only the files rclone made itself.",
        "drive.appfolder" => "Can reach only its own hidden app folder.",
        "drive.metadata.readonly" => "Can see names and details, not what files hold.",
        _ => "Can see, change and delete every file in your Drive.",
    }
}

/// Whether the account only lets files be read, so nothing can be kept there.
pub fn read_only(remote: &Remote) -> bool {
    remote.kind == "drive" && matches!(drive_scope(remote), "drive.readonly" | "drive.metadata.readonly")
}

/// The widest of a Drive sign-in's scopes; none set means rclone's default, every file.
fn drive_scope(remote: &Remote) -> &str {
    let scopes: Vec<&str> = remote.scope.as_deref().unwrap_or("").split(',').map(str::trim).collect();
    ["drive", "drive.file", "drive.appfolder", "drive.readonly", "drive.metadata.readonly"]
        .into_iter()
        .find(|scope| scopes.contains(scope))
        .unwrap_or("drive")
}

/// What a run of rclone said.
pub(crate) struct Ran {
    pub status: std::process::ExitStatus,
    /// The errors it logged, one a line.
    pub errors: String,
}

/// A line rclone printed: what it was asked for, or what it logged of how it went.
pub(crate) enum Said<'a> {
    Out(&'a str),
    Log(&'a str),
}

impl Said<'_> {
    /// Adds what it printed to `out`, for an answer read whole once it's done.
    pub(crate) fn keep(&self, out: &mut String) {
        if let Said::Out(line) = self {
            out.push_str(line);
            out.push('\n');
        }
    }
}

/// Runs `command`, handing `line` each line it prints as it comes, and kills it once `cancel`
/// is set: a copy between accounts can take hours, and Esc or quitting stops it, as leaving a
/// folder stops the listing that counts what its folders hold.
pub(crate) fn watched(command: &mut Command, cancel: &AtomicBool, mut line: impl FnMut(Said<'_>)) -> io::Result<Ran> {
    use std::io::{BufRead, BufReader};
    let mut child = command.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn()?;
    let (lines, said) = std::sync::mpsc::channel::<(bool, String)>();
    let stdout = child.stdout.take().expect("piped");
    let out = lines.clone();
    std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            if out.send((true, line)).is_err() {
                break;
            }
        }
    });
    let stderr = child.stderr.take().expect("piped");
    std::thread::spawn(move || {
        for line in BufReader::new(stderr).lines().map_while(Result::ok) {
            if lines.send((false, line)).is_err() {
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
            Ok((true, text)) => line(Said::Out(&text)),
            Ok((false, text)) => {
                if is_error(&text) {
                    errors.push_str(&text);
                    errors.push('\n');
                }
                line(Said::Log(&text));
            }
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }
    let status = child.wait()?;
    Ok(Ran { status, errors })
}

/// Whether a line rclone logged is an error: a JSON one says its level, a plain one is kept.
fn is_error(line: &str) -> bool {
    match serde_json::from_str::<serde_json::Value>(line) {
        Ok(value) => matches!(value.get("level").and_then(|level| level.as_str()), Some("error" | "critical")),
        Err(_) => !line.trim().is_empty(),
    }
}

/// What a line of rclone's JSON log says of how far it's got, when it says.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Stats {
    pub bytes: u64,
    pub total_bytes: u64,
    pub transfers: u64,
    pub checks: u64,
    pub total_checks: u64,
    pub eta: Option<u64>,
}

impl Stats {
    pub(crate) fn of(line: &str) -> Option<Self> {
        let value: serde_json::Value = serde_json::from_str(line).ok()?;
        let stats = value.get("stats")?;
        let number = |key: &str| stats.get(key).and_then(|n| n.as_u64()).unwrap_or(0);
        Some(Self {
            bytes: number("bytes"),
            total_bytes: number("totalBytes"),
            transfers: number("transfers"),
            checks: number("checks"),
            total_checks: number("totalChecks"),
            eta: stats.get("eta").and_then(|n| n.as_u64()),
        })
    }
}

/// rclone's name for `path`, through the mount of a cloud account: `gdrive:Fotos/2024`.
pub(crate) fn remote_of(path: &Path) -> Option<String> {
    let (name, point) = holding(path)?;
    let inside = path.strip_prefix(&point).ok()?.to_str()?;
    Some(format!("{name}:{inside}"))
}

/// rclone without a password prompt: with an encrypted config, it fails instead of waiting at
/// one nobody sees.
pub(crate) fn rclone<'a>(args: impl IntoIterator<Item = &'a str>) -> Command {
    let mut command = Command::new("rclone");
    command.args(args).arg("--ask-password=false").stdin(Stdio::null());
    command
}

/// Runs `command` for at most `limit`: whether it succeeded, its output and what it said
/// wrong, or None when it can't start or runs past the limit and is stopped.
pub(crate) fn run_for(command: &mut Command, limit: Duration) -> Option<(bool, String, String)> {
    let mut child = command.stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().ok()?;
    let drain = |pipe: Option<Box<dyn Read + Send>>| {
        thread::spawn(move || {
            let mut text = String::new();
            if let Some(mut pipe) = pipe {
                let _ = pipe.read_to_string(&mut text);
            }
            text
        })
    };
    let stdout = drain(child.stdout.take().map(|pipe| Box::new(pipe) as Box<dyn Read + Send>));
    let stderr = drain(child.stderr.take().map(|pipe| Box::new(pipe) as Box<dyn Read + Send>));
    let started = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if started.elapsed() < limit => thread::sleep(Duration::from_millis(100)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    };
    Some((status.success(), stdout.join().unwrap_or_default(), stderr.join().unwrap_or_default()))
}

/// Where rclone keeps its config, as it says; it says so even before there is one.
fn config_file() -> Option<PathBuf> {
    let output = rclone(["config", "file"]).output().ok()?;
    parse_config_file(&String::from_utf8_lossy(&output.stdout))
}

fn parse_config_file(output: &str) -> Option<PathBuf> {
    let path = PathBuf::from(output.lines().map(str::trim).rfind(|line| !line.is_empty())?);
    path.is_absolute().then_some(path)
}

fn parse_version(output: &str) -> Option<String> {
    let first = output.lines().next()?.trim();
    let version = first.strip_prefix("rclone v").or_else(|| first.strip_prefix("rclone "))?;
    (!version.is_empty()).then(|| version.to_string())
}

fn parse_remotes(json: &[u8]) -> Option<Vec<(String, String)>> {
    #[derive(Deserialize)]
    struct Listed {
        name: String,
        #[serde(rename = "type")]
        kind: String,
    }
    let listed: Vec<Listed> = serde_json::from_slice(json).ok()?;
    Some(listed.into_iter().map(|remote| (remote.name, remote.kind)).collect())
}

/// Each account's `KEPT` settings, from rclone's redacted config; every other line is skipped
/// without being kept.
fn parse_redacted(text: &str) -> HashMap<String, HashMap<&'static str, String>> {
    let mut accounts: HashMap<String, HashMap<&'static str, String>> = HashMap::new();
    let mut current = None;
    for line in text.lines().map(str::trim) {
        if let Some(name) = line.strip_prefix('[').and_then(|rest| rest.strip_suffix(']')) {
            current = Some(name.to_string());
            accounts.entry(name.to_string()).or_default();
            continue;
        }
        let (Some(account), Some((key, value))) = (&current, line.split_once('=')) else { continue };
        let Some(key) = KEPT.into_iter().find(|kept| *kept == key.trim()) else { continue };
        let value = value.trim();
        // A shared drive's id is hidden as a secret is: that there is one is all toca keeps.
        if key == "team_drive" {
            if !value.is_empty() {
                accounts.entry(account.clone()).or_default().insert(key, "set".into());
            }
            continue;
        }
        if !value.is_empty() && value != "XXX" {
            accounts.entry(account.clone()).or_default().insert(key, value.to_string());
        }
    }
    accounts
}

fn parse_about(json: &str) -> Status {
    #[derive(Deserialize)]
    struct About {
        total: Option<u64>,
        used: Option<u64>,
    }
    match serde_json::from_str::<About>(json) {
        Ok(about) => Status::SignedIn { used: about.used, total: about.total },
        Err(_) => Status::SignedIn { used: None, total: None },
    }
}

fn unsupported(stderr: &str) -> bool {
    let said = stderr.to_lowercase();
    said.contains("doesn't support about") || said.contains("not supported")
}

/// What a failure comes to, from the words rclone used; the words themselves go no further.
pub(crate) fn classify_failure(stderr: &str) -> Status {
    let said = stderr.to_lowercase();
    let signed_out = [
        "invalid_grant",
        "token expired",
        "couldn't fetch token",
        "empty token",
        "invalid_client",
        "unauthorized",
        "config reconnect",
        "re-authenticate",
    ];
    let unreachable = [
        "no such host",
        "dial tcp",
        "i/o timeout",
        "timeout",
        "connection refused",
        "connection reset",
        "network is unreachable",
        "temporary failure in name resolution",
        "context deadline exceeded",
    ];
    let limited =
        ["ratelimitexceeded", "rate limit", "quota exceeded", "quotaexceeded", "too many requests", "error 429"];
    if limited.iter().any(|sign| said.contains(sign)) {
        Status::Limited
    } else if signed_out.iter().any(|sign| said.contains(sign)) {
        Status::SignedOut
    } else if unreachable.iter().any(|sign| said.contains(sign)) {
        Status::Unreachable
    } else {
        Status::Failed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn drive(scope: Option<&str>) -> Remote {
        Remote {
            name: "gdrive".into(),
            kind: "drive".into(),
            scope: scope.map(String::from),
            drive_type: None,
            provider: None,
            keeps_deleted: true,
            shared_drive: false,
        }
    }

    #[test]
    fn fetches_a_played_file_by_its_ends_and_anything_else_whole() {
        let mib = 1 << 20;
        assert_eq!(parts_to_fetch(5 * mib, false), vec![0..5 * mib]);
        assert_eq!(parts_to_fetch(5 * mib, true), vec![0..5 * mib]);
        assert_eq!(parts_to_fetch(100 * mib, true), vec![0..16 * mib, 96 * mib..100 * mib]);
        assert_eq!(parts_to_fetch(0, true), vec![0..u64::MAX]);

        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("vídeo.mp4");
        std::fs::write(&file, vec![7u8; 3000]).unwrap();
        let (done, stop) = (AtomicU64::new(0), AtomicBool::new(false));
        assert!(fetch(&file, &[0..1000, 2500..3000], &done, &stop).unwrap());
        assert_eq!(done.load(Ordering::Relaxed), 1500);
        let unknown = AtomicU64::new(0);
        assert!(fetch(&file, &parts_to_fetch(0, false), &unknown, &stop).unwrap());
        assert_eq!(unknown.load(Ordering::Relaxed), 3000);
        stop.store(true, Ordering::Relaxed);
        assert!(!fetch(&file, &[0..3000], &AtomicU64::new(0), &stop).unwrap());
    }

    #[test]
    fn says_why_an_account_that_only_sees_refuses_a_change() {
        let refused = || io::Error::from(io::ErrorKind::ReadOnlyFilesystem);
        let drive = || Some("Google Drive".to_string());
        let said = explain(refused(), drive).to_string();
        assert_eq!(said, "Google Drive's sign-in only lets toca see your files, not change them");
        assert_eq!(explain(refused(), || None).kind(), io::ErrorKind::ReadOnlyFilesystem);
        assert_eq!(explain(refused(), || None).to_string(), refused().to_string());
        let missing = explain(io::Error::from(io::ErrorKind::NotFound), || unreachable!());
        assert_eq!(missing.kind(), io::ErrorKind::NotFound);
    }

    #[test]
    fn finds_the_accounts_mounted_otherwise_than_their_sign_in_allows() {
        let mountinfo = "\
90 22 0:91 / /run/user/1000/toca/cloud/Google\\040Drive ro,nosuid,nodev - fuse.rclone gdrive: ro
91 22 0:92 / /run/user/1000/toca/cloud/OneDrive rw,nosuid,nodev - fuse.rclone fotos: rw";
        let table = crate::mounts::Table::parse(mountinfo);
        let onedrive = Remote { name: "fotos".into(), kind: "onedrive".into(), ..drive(None) };
        let changing = Remote { name: "gdrive".into(), ..drive(Some("drive")) };
        let wrong = wrongly(&table, &[changing.clone(), onedrive.clone()]);
        assert_eq!(wrong, vec![(changing, PathBuf::from("/run/user/1000/toca/cloud/Google Drive"))]);
        let seeing = Remote { name: "gdrive".into(), ..drive(Some("drive.readonly")) };
        assert!(wrongly(&table, &[seeing, onedrive]).is_empty());
    }

    #[test]
    fn knows_which_services_keep_what_is_deleted() {
        assert!(keeps_deleted("drive", None, None));
        assert!(!keeps_deleted("drive", Some("false"), None));
        assert!(keeps_deleted("onedrive", None, Some("false")));
        assert!(!keeps_deleted("onedrive", None, Some("true")));
        assert!(keeps_deleted("dropbox", None, None));
        assert!(!keeps_deleted("s3", None, None));
        let read = parse_redacted("[gdrive]\ntype = drive\nuse_trash = false\ntoken = XXX\n");
        assert_eq!(read["gdrive"].get("use_trash").map(String::as_str), Some("false"));
        assert!(!read["gdrive"].contains_key("token"));
    }

    #[test]
    fn keeps_listings_where_the_service_reports_changes() {
        assert!(reports_changes(&drive(None)));
        assert!(reports_changes(&Remote { kind: "dropbox".into(), ..drive(None) }));
        assert!(!reports_changes(&Remote { kind: "s3".into(), ..drive(None) }));
    }

    #[test]
    fn reads_the_version_from_its_first_line() {
        assert_eq!(parse_version("rclone v1.76.0\n- os/version: arch\n").as_deref(), Some("1.76.0"));
        assert_eq!(parse_version("rclone v1.77.0-beta.1\n").as_deref(), Some("1.77.0-beta.1"));
        assert_eq!(parse_version(""), None);
        assert_eq!(parse_version("sh: rclone: not found"), None);
    }

    #[test]
    fn lists_accounts_with_their_kind() {
        let json = br#"[{"name":"gdrive","type":"drive","source":"file","description":""},
            {"name":"my files","type":"onedrive","source":"file","description":"work"}]"#;
        assert_eq!(
            parse_remotes(json).unwrap(),
            [("gdrive".to_string(), "drive".to_string()), ("my files".to_string(), "onedrive".to_string())]
        );
        assert_eq!(parse_remotes(b"[]").unwrap(), []);
        assert!(parse_remotes(b"Failed to load config").is_none());
    }

    #[test]
    fn takes_only_an_id_drive_would_give() {
        assert_eq!(
            drive_id(r#"{"Path":"a.pdf","Name":"a.pdf","Size":3,"ID":"1AbC-d_9"}"#).as_deref(),
            Some("1AbC-d_9")
        );
        assert_eq!(drive_id(r#"{"Path":"a.pdf","ID":"x&next=evil"}"#), None);
        assert_eq!(drive_id(r#"{"Path":"a.pdf"}"#), None);
        assert_eq!(drive_id(r#"{"ID":""}"#), None);
    }

    #[test]
    fn keeps_only_the_settings_it_names() {
        let redacted = "[gdrive]\ntype = drive\nscope = drive.readonly\nclient_id = 123.apps\nclient_secret = XXX\n\
                        token = XXX\nroot_folder_id = abc\n\n[work]\ntype = onedrive\ndrive_type = business\n\
                        drive_id = b!xyz\ntoken = XXX\n\n[shared]\ntype = drive\nteam_drive = XXX\n\n[mine]\ntype = drive\n\
                        team_drive = \n\n[r2]\ntype = s3\nprovider = Cloudflare\naccess_key_id = XXX\n\
                        secret_access_key = XXX\nendpoint = https://abc.r2.cloudflarestorage.com\n";
        let accounts = parse_redacted(redacted);
        assert_eq!(accounts["shared"]["team_drive"], "set");
        assert!(!accounts["mine"].contains_key("team_drive"));
        let gdrive = &accounts["gdrive"];
        assert_eq!(gdrive.len(), 2);
        assert_eq!(gdrive["type"], "drive");
        assert_eq!(gdrive["scope"], "drive.readonly");
        let work = &accounts["work"];
        assert_eq!(work.len(), 2);
        assert_eq!(work["drive_type"], "business");
        let r2 = &accounts["r2"];
        assert_eq!(r2.len(), 2);
        assert_eq!(r2["provider"], "Cloudflare");
        assert!(accounts.values().flat_map(|kept| kept.values()).all(|value| !value.contains("XXX")));
    }

    #[test]
    fn says_what_a_drive_sign_in_reaches() {
        assert_eq!(reach(&drive(None)), "Can see, change and delete every file in your Drive.");
        assert_eq!(reach(&drive(Some("drive"))), reach(&drive(None)));
        assert_eq!(reach(&drive(Some("drive.readonly"))), "Can see and download your files, not change them.");
        assert_eq!(reach(&drive(Some("drive.readonly,drive"))), reach(&drive(None)));
        assert!(read_only(&drive(Some("drive.readonly"))));
        assert!(!read_only(&drive(Some("drive.file"))));
        assert!(!read_only(&drive(None)));
    }

    #[test]
    fn names_services_as_people_know_them() {
        assert_eq!(service(&drive(None)), "Google Drive");
        let work = Remote { kind: "onedrive".into(), drive_type: Some("business".into()), ..drive(None) };
        assert_eq!(service(&work), "OneDrive for work or school");
        let r2 = Remote { kind: "s3".into(), provider: Some("Cloudflare".into()), ..drive(None) };
        assert_eq!(service(&r2), "Cloudflare R2");
        let aws = Remote { kind: "s3".into(), provider: Some("AWS".into()), ..drive(None) };
        assert_eq!(service(&aws), "S3 storage");
        let other = Remote { kind: "seafile".into(), ..drive(None) };
        assert_eq!(service(&other), "seafile");
    }

    #[test]
    fn a_failure_comes_to_a_plain_answer() {
        let expired = "Failed to about: couldn't fetch token: invalid_grant: maybe token expired? - try \
                       refreshing with \"rclone config reconnect gdrive:\"";
        assert_eq!(classify_failure(expired), Status::SignedOut);
        let offline = "Failed to about: Get \"https://www.googleapis.com/drive/v3/about\": dial tcp: lookup \
                       www.googleapis.com: no such host";
        assert_eq!(classify_failure(offline), Status::Unreachable);
        assert_eq!(classify_failure("Failed to about: directory not found"), Status::Failed);
        assert!(Status::SignedOut.needs_sign_in());
        assert!(!Status::Unreachable.needs_sign_in());
        assert!(!Status::Failed.needs_sign_in(), "an unknown failure isn't a sign-in to redo");
        let limited = "NOTICE: gdrive: This remote uses rclone's shared Google Drive client_id\n\
                       Failed to about: googleapi: Error 403: Rate Limit Exceeded, rateLimitExceeded";
        assert_eq!(classify_failure(limited), Status::Limited);
        assert_eq!(classify_failure("HTTP error 429 (429 Too Many Requests)"), Status::Limited);
    }

    #[test]
    fn reads_the_space_used() {
        let about = r#"{"total":18253611008,"used":7992958976,"trashed":104857600,"free":1411981312}"#;
        assert_eq!(parse_about(about), Status::SignedIn { used: Some(7_992_958_976), total: Some(18_253_611_008) });
        assert_eq!(parse_about("{}"), Status::SignedIn { used: None, total: None });
    }

    #[test]
    fn a_slow_command_is_stopped_at_the_limit() {
        let started = Instant::now();
        assert!(run_for(Command::new("sleep").arg("5"), Duration::from_millis(300)).is_none());
        assert!(started.elapsed() < Duration::from_secs(2));
        let (ok, out, _) = run_for(Command::new("echo").arg("hi"), Duration::from_secs(5)).unwrap();
        assert!(ok);
        assert_eq!(out, "hi\n");
    }

    #[test]
    fn finds_where_the_config_is() {
        let said = "Configuration file is stored at:\n/home/u/.config/rclone/rclone.conf\n";
        assert_eq!(parse_config_file(said), Some(PathBuf::from("/home/u/.config/rclone/rclone.conf")));
        let none_yet = "Configuration file doesn't exist, but rclone will use this path:\n/home/u/.rclone.conf\n";
        assert_eq!(parse_config_file(none_yet), Some(PathBuf::from("/home/u/.rclone.conf")));
        assert_eq!(parse_config_file(""), None);
    }

    #[test]
    fn mounts_each_account_in_a_folder_named_for_its_service() {
        let work = Remote { name: "work".into(), ..drive(None) };
        let photos = Remote { name: "photos".into(), kind: "onedrive".into(), ..drive(None) };
        let alone = [drive(None), photos.clone()];
        assert_eq!(mount_point(&drive(None), &alone), mount_root().join("Google Drive"));
        assert_eq!(mount_point(&photos, &alone), mount_root().join("OneDrive"));
        let two = [drive(None), work.clone()];
        assert_eq!(mount_point(&work, &two), mount_root().join("Google Drive (work)"));
        assert!(mount_root().ends_with("toca/cloud"));
    }

    #[test]
    fn says_why_a_mount_failed_in_words_of_its_own() {
        let said = |log: &str| mount_failure(log);
        assert_eq!(
            said("CRITICAL: Failed to create file system for \"nope:\": didn't find section in config file (\"nope\")"),
            "rclone no longer has this account"
        );
        assert_eq!(
            said("mount helper error: fusermount3: fuse device not found"),
            "FUSE isn't working on this computer"
        );
        assert_eq!(said("Fatal error: directory already mounted"), "its folder is in use");
        assert_eq!(said("couldn't fetch token: invalid_grant: maybe token expired?"), "the sign-in expired");
        assert_eq!(said("dial tcp: lookup www.googleapis.com: no such host"), "couldn't reach it");
        assert!(
            said("\"reason\": \"SERVICE_DISABLED\"\n, accessNotConfigured")
                .starts_with("the Google Drive API isn't on")
        );
        assert_eq!(said(""), "couldn't mount it");
    }
}
