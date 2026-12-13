//! Folders kept in a cloud account: a copy of each goes to the account now and then every
//! quarter of an hour, through a timer of the user's own systemd, so it goes on while toca is
//! closed. Each run sends what's new or changed on the computer since the last; nothing is
//! deleted on either side, so a file deleted on the computer stays in the account.
//!
//! The timer runs `toca --keep <id>`, which reads the folder and where it goes from toca's own
//! list rather than from the unit, where a folder's name would have to survive systemd's
//! quoting. What each run did is written beside toca's state, for the window to show.

use std::{
    collections::HashSet,
    fs, io,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{SystemTime, UNIX_EPOCH},
};

use md5::{Digest, Md5};
use serde::{Deserialize, Serialize};

use crate::{
    cloud::{self, Remote, Status},
    store, trash,
};

/// How long after one run ends the next starts.
pub const EVERY_MINUTES: u32 = 15;

/// A folder kept in an account.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Kept {
    /// Names its timer and what its runs wrote.
    pub id: String,
    pub folder: PathBuf,
    /// The account's name in rclone.
    pub account: String,
    /// What the account is called, as the sidebar says: "Google Drive".
    pub service: String,
    /// Where the copy is in the account: a folder at its top.
    pub path: String,
}

impl Kept {
    /// Where the copy is, as rclone names it: `gdrive:Fotos`.
    pub fn destination(&self) -> String {
        format!("{}:{}", self.account, self.path)
    }

    fn unit(&self) -> String {
        format!("toca-keep-{}", self.id)
    }
}

/// What the last runs of a kept folder did.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Report {
    /// When the run going on started, while one goes on.
    pub sending: Option<SystemTime>,
    /// When a run last sent everything, and how many files it sent.
    pub sent: Option<SystemTime>,
    pub files: u64,
    /// When a run last failed, and why, unless one sent everything since.
    pub failed: Option<(SystemTime, String)>,
    /// How far the run going on has got, as rclone says: the bytes sent, how many there are, and
    /// about how many seconds are left.
    pub progress: Option<(u64, u64, Option<u64>)>,
}

fn list_file() -> PathBuf {
    store::config_dir().join("kept.json")
}

fn reports_dir() -> PathBuf {
    store::state_dir().join("kept")
}

/// Where the user's own systemd looks for units.
fn units_dir() -> PathBuf {
    let config = std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from).filter(|dir| dir.is_absolute());
    config.unwrap_or_else(|| crate::places::home().join(".config")).join("systemd/user")
}

/// The folders kept, as toca's list says.
pub fn load() -> Vec<Kept> {
    fs::read(list_file()).ok().and_then(|bytes| serde_json::from_slice(&bytes).ok()).unwrap_or_default()
}

fn save(kept: &[Kept]) -> io::Result<()> {
    store::replace(&list_file(), serde_json::to_vec_pretty(kept).map_err(io::Error::other)?)
}

/// The kept folder `folder` is, if it's one.
pub fn of(folder: &Path) -> Option<Kept> {
    load().into_iter().find(|kept| kept.folder == folder)
}

fn id_of(folder: &Path) -> String {
    use std::os::unix::ffi::OsStrExt;
    Md5::digest(folder.as_os_str().as_bytes()).iter().take(6).map(|b| format!("{b:02x}")).collect()
}

/// Why `folder` can't be kept in `remote`, if it can't.
pub fn refusal(folder: &Path, remote: &Remote, kept: &[Kept]) -> Option<String> {
    if cloud::holds(folder) || folder.starts_with(cloud::mount_root()) {
        return Some("it's in a cloud account already".into());
    }
    if trash::is_in_trash(folder) {
        return Some("it's in the trash".into());
    }
    if folder.to_str().is_none() {
        return Some("its path has characters toca can't write down".into());
    }
    if cloud::read_only(remote) {
        return Some(format!("{}'s sign-in only lets toca see your files", remote.name));
    }
    if let Some(other) = kept.iter().find(|kept| folder.starts_with(&kept.folder) || kept.folder.starts_with(folder)) {
        return Some(match other.folder == folder {
            true => format!("it's kept in {} already", other.service),
            false => {
                format!("{} is kept in {} already, and one holds the other", other.folder.display(), other.service)
            }
        });
    }
    None
}

/// Keeps `folder` in `remote`, at a folder of its name at the account's top, or "name (2)" when
/// that's taken by something else, then sends it a first time.
pub fn keep(folder: &Path, remote: &Remote, all: &[Remote]) -> Result<Kept, String> {
    let mut kept = load();
    if let Some(why) = refusal(folder, remote, &kept) {
        return Err(format!("Couldn't keep it: {why}"));
    }
    let name =
        folder.file_name().map(|name| name.to_string_lossy().into_owned()).ok_or("Couldn't keep it: it has no name")?;
    let taken = names_at_top(&remote.name)?;
    let path = free(&name, &taken);
    let new = Kept {
        id: id_of(folder),
        folder: folder.to_path_buf(),
        account: remote.name.clone(),
        service: cloud::label(remote, all),
        path,
    };
    write_units(&new).map_err(|error| format!("Couldn't keep it: {error}"))?;
    kept.push(new.clone());
    save(&kept).map_err(|error| format!("Couldn't keep it: {error}"))?;
    let unit = new.unit();
    if let Err(why) =
        systemctl(&["daemon-reload"]).and_then(|()| systemctl(&["enable", "--now", &format!("{unit}.timer")]))
    {
        undo_keep(&new);
        return Err(format!("Couldn't keep it: {why}"));
    }
    send_now(&new).map_err(|why| format!("Kept, but couldn't send it now: {why}"))?;
    Ok(new)
}

fn undo_keep(new: &Kept) {
    remove_units(new);
    let mut kept = load();
    kept.retain(|kept| kept.id != new.id);
    let _ = save(&kept);
}

/// Stops keeping `kept`: its timer goes, and what's in the account stays.
pub fn stop(kept: &Kept) -> Result<(), String> {
    let unit = kept.unit();
    // Gone already, as after a reinstall, the timer leaves nothing to stop.
    let _ = systemctl(&["disable", "--now", &format!("{unit}.timer")]);
    let _ = systemctl(&["stop", &format!("{unit}.service")]);
    remove_units(kept);
    let _ = systemctl(&["daemon-reload"]);
    let mut all = load();
    all.retain(|other| other.id != kept.id);
    save(&all).map_err(|error| error.to_string())?;
    let _ = fs::remove_file(reports_dir().join(&kept.id));
    Ok(())
}

/// Starts a run of `kept` now, in the background of the session, unless one goes on.
pub fn send_now(kept: &Kept) -> Result<(), String> {
    systemctl(&["start", "--no-block", &format!("{}.service", kept.unit())])
}

fn systemctl(args: &[&str]) -> Result<(), String> {
    let output = Command::new("systemctl")
        .arg("--user")
        .args(args)
        .stdin(Stdio::null())
        .output()
        .map_err(|_| "systemd isn't here to run it".to_string())?;
    if output.status.success() {
        return Ok(());
    }
    let said = String::from_utf8_lossy(&output.stderr).to_lowercase();
    Err(if said.contains("bus") { "your session's systemd isn't answering" } else { "systemd refused it" }.into())
}

/// The names at the top of the account `name`, folders and files.
fn names_at_top(name: &str) -> Result<HashSet<String>, String> {
    let output = Command::new("rclone")
        .args(["lsf", &format!("{name}:"), "--max-depth", "1", "--ask-password=false"])
        .args(["--contimeout", "15s", "--timeout", "30s", "--retries", "2"])
        .stdin(Stdio::null())
        .output()
        .map_err(|_| "Couldn't keep it: rclone isn't installed".to_string())?;
    if !output.status.success() {
        let why = failure(&String::from_utf8_lossy(&output.stderr));
        return Err(format!("Couldn't keep it: {why}"));
    }
    let listed = String::from_utf8_lossy(&output.stdout).into_owned();
    Ok(listed.lines().map(|line| line.trim_end_matches('/').to_string()).collect())
}

/// `name`, or the first of "name (2)", "name (3)"… that `taken` hasn't.
fn free(name: &str, taken: &HashSet<String>) -> String {
    if !taken.contains(name) {
        return name.to_string();
    }
    (2..).map(|n| format!("{name} ({n})")).find(|candidate| !taken.contains(candidate)).expect("some number is free")
}

/// What a run says when it fails, from what rclone wrote: one of a few plain sentences, as
/// what it writes could carry a token.
fn failure(stderr: &str) -> String {
    let said = stderr.to_lowercase();
    if said.contains("storagequotaexceeded") || said.contains("storage quota") || said.contains("insufficient storage")
    {
        return "the account is full".into();
    }
    if said.contains("insufficientpermissions") || said.contains("insufficient permission") {
        return "the account's sign-in only lets toca see your files".into();
    }
    if said.contains("didn't find section in config") {
        return "rclone no longer has this account".into();
    }
    match cloud::classify_failure(stderr) {
        Status::Failed => "rclone couldn't send it".into(),
        status => status.trouble().unwrap_or("rclone couldn't send it").into(),
    }
}

fn write_units(kept: &Kept) -> io::Result<()> {
    let exe = std::env::current_exe()?;
    let dir = units_dir();
    fs::create_dir_all(&dir)?;
    store::replace(&dir.join(format!("{}.service", kept.unit())), service_unit(kept, &exe))?;
    store::replace(&dir.join(format!("{}.timer", kept.unit())), timer_unit(kept))
}

fn remove_units(kept: &Kept) {
    for kind in ["service", "timer"] {
        let _ = fs::remove_file(units_dir().join(format!("{}.{kind}", kept.unit())));
    }
}

/// What systemd shows of `kept`: its folder's name and its account's, with what systemd would
/// read as a specifier or a line's end taken out.
fn description(kept: &Kept) -> String {
    let folder = kept.folder.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
    let words = format!("toca: keep {folder} in {}", kept.service);
    words.chars().map(|c| if c.is_control() { ' ' } else { c }).collect::<String>().replace('%', "%%")
}

/// `path` as one word of a unit's command line: in double quotes, with what systemd reads in
/// them escaped.
fn quoted(path: &Path) -> String {
    let text = path.to_string_lossy();
    let mut word = String::from("\"");
    for c in text.chars() {
        match c {
            '\\' => word.push_str("\\\\"),
            '"' => word.push_str("\\\""),
            '%' => word.push_str("%%"),
            '$' => word.push_str("$$"),
            _ => word.push(c),
        }
    }
    word.push('"');
    word
}

fn service_unit(kept: &Kept, exe: &Path) -> String {
    format!(
        "[Unit]\nDescription={}\n\n[Service]\nType=oneshot\nExecStart={} --keep {}\nNice=10\nIOSchedulingClass=idle\n",
        description(kept),
        quoted(exe),
        kept.id
    )
}

fn timer_unit(kept: &Kept) -> String {
    format!(
        "[Unit]\nDescription={}\n\n[Timer]\nOnBootSec=3min\nOnUnitInactiveSec={EVERY_MINUTES}min\nAccuracySec=1min\n\n\
         [Install]\nWantedBy=timers.target\n",
        description(kept)
    )
}

/// What the last runs of `kept` did.
pub fn report(kept: &Kept) -> Report {
    let text = fs::read_to_string(reports_dir().join(&kept.id)).unwrap_or_default();
    parse_report(&text, |pid| Path::new(&format!("/proc/{pid}")).exists())
}

fn parse_report(text: &str, alive: impl Fn(u32) -> bool) -> Report {
    let at = |secs: &str| secs.parse::<u64>().ok().map(|secs| UNIX_EPOCH + std::time::Duration::from_secs(secs));
    let mut report = Report::default();
    let (mut failed_at, mut why, mut pid) = (None, None, None);
    let (mut done, mut total, mut eta) = (None, None, None);
    for (key, value) in store::pairs(text) {
        match key {
            "sending" => report.sending = at(value),
            "pid" => pid = value.parse::<u32>().ok(),
            "sent" => report.sent = at(value),
            "files" => report.files = value.parse().unwrap_or(0),
            "failed" => failed_at = at(value),
            "why" => why = Some(value.to_string()),
            "done" => done = value.parse::<u64>().ok(),
            "total" => total = value.parse::<u64>().ok(),
            "eta" => eta = value.parse::<u64>().ok(),
            _ => {}
        }
    }
    // A run stopped short, as when its timer was, leaves its start behind.
    if pid.is_none_or(|pid| !alive(pid)) {
        report.sending = None;
    }
    if report.sending.is_some() {
        report.progress = done.zip(total).map(|(done, total)| (done, total, eta));
    }
    report.failed = failed_at.zip(why);
    report
}

fn write_report(id: &str, report: &Report) -> io::Result<()> {
    let secs = |time: SystemTime| time.duration_since(UNIX_EPOCH).map_or(0, |since| since.as_secs());
    let mut text = String::new();
    if let Some(sending) = report.sending {
        text.push_str(&format!("sending={}\npid={}\n", secs(sending), std::process::id()));
        if let Some((done, total, eta)) = report.progress {
            text.push_str(&format!("done={done}\ntotal={total}\n"));
            if let Some(eta) = eta {
                text.push_str(&format!("eta={eta}\n"));
            }
        }
    }
    if let Some(sent) = report.sent {
        text.push_str(&format!("sent={}\nfiles={}\n", secs(sent), report.files));
    }
    if let Some((failed, why)) = &report.failed {
        text.push_str(&format!("failed={}\nwhy={why}\n", secs(*failed)));
    }
    store::replace(&reports_dir().join(id), text)
}

/// One run of the kept folder `id`, as its timer starts it: sends what's new or changed and
/// writes what it did. The answer is the sentence for the journal.
pub fn run(id: &str) -> Result<String, String> {
    let Some(kept) = load().into_iter().find(|kept| kept.id == id) else {
        return Err(format!("toca keeps no folder {id}"));
    };
    let mut report = report(&kept);
    report.sending = Some(SystemTime::now());
    report.progress = None;
    let _ = write_report(id, &report);
    // Each write has every window read the reports again: once a second is enough.
    let mut written = std::time::Instant::now();
    let sent = send(&kept, &mut |done, total, eta| {
        report.progress = Some((done, total, eta));
        if written.elapsed() >= std::time::Duration::from_secs(1) {
            let _ = write_report(id, &report);
            written = std::time::Instant::now();
        }
    });
    report.sending = None;
    report.progress = None;
    let answer = match sent {
        Ok(files) => {
            report.sent = Some(SystemTime::now());
            report.files = files;
            report.failed = None;
            let files = if files == 1 { "1 file".to_string() } else { format!("{files} files") };
            Ok(format!("sent {files} of {} to {}", kept.folder.display(), kept.service))
        }
        Err(why) => {
            report.failed = Some((SystemTime::now(), why.clone()));
            Err(format!("couldn't send {} to {}: {why}", kept.folder.display(), kept.service))
        }
    };
    let _ = write_report(id, &report);
    answer
}

/// Copies what's new or changed in `kept`'s folder to the account: how many files went.
/// `progress` hears the bytes sent, how many there are, and about how many seconds are left.
fn send(kept: &Kept, progress: &mut dyn FnMut(u64, u64, Option<u64>)) -> Result<u64, String> {
    if !kept.folder.is_dir() {
        return Err("the folder isn't there any more: it was moved, renamed or deleted".into());
    }
    let mut command = Command::new("rclone");
    command.arg("copy").arg(&kept.folder).arg(kept.destination()).args([
        "--update",
        "--create-empty-src-dirs",
        "--fast-list",
        "--ask-password=false",
        "--use-json-log",
        "-v",
        "--stats",
        "1s",
    ]);
    let mut copied = 0;
    let ran = cloud::watched(&mut command, &std::sync::atomic::AtomicBool::new(false), |said| {
        let cloud::Said::Log(line) = said else { return };
        if let Some(stats) = cloud::Stats::of(line) {
            progress(stats.bytes, stats.total_bytes, stats.eta);
        } else if copied_a_file(line) {
            copied += 1;
        }
    })
    .map_err(|_| "rclone isn't installed".to_string())?;
    if !ran.status.success() {
        return Err(failure(&ran.errors));
    }
    Ok(copied)
}

/// Whether a line of rclone's JSON log says it sent a file.
fn copied_a_file(line: &str) -> bool {
    serde_json::from_str::<serde_json::Value>(line)
        .is_ok_and(|value| value.get("msg").and_then(|msg| msg.as_str()).is_some_and(|msg| msg.starts_with("Copied (")))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kept(folder: &str) -> Kept {
        Kept {
            id: id_of(Path::new(folder)),
            folder: folder.into(),
            account: "gdrive".into(),
            service: "Google Drive".into(),
            path: "Fotos".into(),
        }
    }

    #[test]
    fn writes_units_that_survive_systemd_reading_them() {
        let odd = kept("/home/me/100% \"Backup\" $HOME");
        let service = service_unit(&odd, Path::new("/home/me/.local/bin/to ca"));
        assert!(service.contains(&format!("ExecStart=\"/home/me/.local/bin/to ca\" --keep {}\n", odd.id)));
        assert!(service.contains("Description=toca: keep 100%% \"Backup\" $HOME in Google Drive\n"));
        assert_eq!(quoted(Path::new("/a/\\b\"c%d$e")), "\"/a/\\\\b\\\"c%%d$$e\"");
        let timer = timer_unit(&odd);
        assert!(timer.contains("OnUnitInactiveSec=15min\n") && timer.contains("WantedBy=timers.target\n"));
        let line_break = kept("/home/me/a\nb");
        assert!(!description(&line_break).contains('\n'));
        assert_eq!(odd.destination(), "gdrive:Fotos");
        assert_eq!(id_of(Path::new("/home/me/Fotos")).len(), 12);
    }

    #[test]
    fn takes_the_next_free_name_at_the_top() {
        let taken: HashSet<String> = ["Fotos", "Fotos (2)", "Outra"].map(String::from).into();
        assert_eq!(free("Fotos", &taken), "Fotos (3)");
        assert_eq!(free("Nova", &taken), "Nova");
    }

    #[test]
    fn reads_what_the_runs_did() {
        let text =
            "sending=100\npid=42\ndone=5\ntotal=20\neta=30\nsent=90\nfiles=3\nfailed=95\nwhy=the account is full\n";
        let going = parse_report(text, |pid| pid == 42);
        assert_eq!(going.sending, Some(UNIX_EPOCH + std::time::Duration::from_secs(100)));
        assert_eq!(going.progress, Some((5, 20, Some(30))));
        assert_eq!(going.files, 3);
        assert_eq!(going.failed.map(|(_, why)| why), Some("the account is full".into()));
        let stopped = parse_report(text, |_| false);
        assert_eq!((stopped.sending, stopped.progress), (None, None));
        assert_eq!(parse_report("", |_| true), Report::default());
        assert!(copied_a_file(r#"{"level":"info","msg":"Copied (new)","object":"a.txt"}"#));
        assert!(!copied_a_file(r#"{"level":"info","msg":"Unchanged skipping","object":"a.txt"}"#));
    }

    #[test]
    fn refuses_folders_it_cant_keep() {
        let drive = Remote {
            name: "gdrive".into(),
            kind: "drive".into(),
            scope: None,
            drive_type: None,
            provider: None,
            keeps_deleted: true,
            shared_drive: false,
        };
        let others = [kept("/home/me/Fotos")];
        assert!(refusal(Path::new("/home/me/Fotos"), &drive, &others).unwrap().contains("already"));
        assert!(refusal(Path::new("/home/me/Fotos/2024"), &drive, &others).unwrap().contains("one holds the other"));
        assert!(refusal(Path::new("/home/me"), &drive, &others).is_some());
        assert_eq!(refusal(Path::new("/home/me/Notas"), &drive, &others), None);
        let seeing = Remote { scope: Some("drive.readonly".into()), ..drive.clone() };
        assert!(refusal(Path::new("/home/me/Notas"), &seeing, &others).unwrap().contains("only lets toca see"));
        assert!(refusal(&cloud::mount_root().join("Google Drive/x"), &drive, &[]).is_some());
    }

    #[test]
    fn says_why_a_run_failed_in_plain_words() {
        assert_eq!(
            failure("googleapi: Error 403: The user's Drive storage quota has been exceeded., storageQuotaExceeded"),
            "the account is full"
        );
        assert_eq!(
            failure("Error 403: Insufficient Permission: insufficientPermissions"),
            "the account's sign-in only lets toca see your files"
        );
        assert_eq!(failure("couldn't fetch token: invalid_grant"), "the sign-in expired or was taken back");
        assert_eq!(failure("dial tcp: lookup www.googleapis.com: no such host"), "couldn't reach it");
        assert_eq!(failure("something else entirely"), "rclone couldn't send it");
    }
}
