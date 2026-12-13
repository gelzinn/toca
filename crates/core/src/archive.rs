//! Taking what an archive holds out beside it, through bsdtar, which reads zip, tar in each
//! of its compressions, 7z and rar.

use std::{
    fs,
    io::{self, Read},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{
        Arc, OnceLock,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    thread,
    time::Duration,
};

use crate::{launch, ops};

/// The endings of the archives toca takes apart. Only these: a .docx or an .epub is a zip
/// inside too, and opening one must never turn it into a folder.
const ENDINGS: &[&str] = &[
    ".zip", ".tar", ".tar.gz", ".tgz", ".tar.bz2", ".tbz", ".tbz2", ".tar.xz", ".txz", ".tar.zst", ".tzst", ".7z",
    ".rar",
];

/// How often an extraction going on is looked at: whether it was stopped, and how far it has
/// read.
const POLL: Duration = Duration::from_millis(100);

/// What bsdtar says each time it wants a password.
const ASKS: &str = "Enter passphrase:";

/// Why an archive that wants a password didn't come apart.
const LOCKED: &str = "it's protected by a password";

/// What runs bsdtar, in a session of its own that setsid gives it, with the folder it fills
/// first and bsdtar's words after.
///
/// With no terminal in that session, bsdtar can't ask for a password where no one would see:
/// it reads the one toca hands it, on its input, and gives up with none. A stand-in watches
/// toca from the other end of the script's input, which toca keeps open while it waits: when
/// that closes before bsdtar is done, toca has gone without stopping it, so the stand-in ends
/// everything in the session but itself and takes the folder away. Once bsdtar is done the
/// script ends the stand-in, so a toca closing its end afterwards ends nothing.
const SCRIPT: &str = r#"work=$1
shift
pass=${TOCA_PASSPHRASE-}
unset TOCA_PASSPHRASE
exec 3<&0
printf '%s\n' "$pass" | "$@" 3<&- &
b=$!
{
  cat <&3
  trap '' TERM
  kill -TERM 0
  n=0
  while kill -0 "$b" && [ "$n" -lt 50 ]; do sleep 0.1; n=$((n + 1)); done
  rm -rf -- "$work"
} >/dev/null 2>&1 &
g=$!
exec 3<&-
wait "$b"
s=$?
kill "$g" 2>/dev/null
exit "$s"
"#;

/// Whether a file with this name is an archive toca takes apart.
pub fn can_extract(name: &str) -> bool {
    let name = name.to_lowercase();
    ENDINGS.iter().any(|ending| name.len() > ending.len() && name.ends_with(ending))
}

/// Whether toca can take archives apart here: bsdtar comes with libarchive, which pacman
/// itself needs, but other systems package it on its own; setsid is util-linux's.
pub fn available() -> bool {
    static FOUND: OnceLock<bool> = OnceLock::new();
    *FOUND.get_or_init(|| launch::on_path("bsdtar") && launch::on_path("setsid"))
}

/// Why an extraction didn't finish.
#[derive(Debug)]
pub struct Unfinished {
    pub error: io::Error,
    /// The archive wants a password: none was given, or the one given didn't open it.
    pub locked: bool,
    /// What had come out, when it couldn't be taken away again.
    pub left: Option<PathBuf>,
}

impl Unfinished {
    fn from(error: io::Error) -> Self {
        Self { error, locked: false, left: None }
    }
}

/// Takes what `archive` holds out into the folder it's in, and returns where it went: the one
/// thing an archive holds, under its own name, or a folder named after the archive holding
/// all of them. A name already taken gets " (2)" and so on, so nothing is replaced.
/// `passphrase` opens an archive locked with one.
///
/// It all comes out first into a hidden folder beside the archive, so nothing half made shows
/// under its final name. When it fails or is stopped, or toca goes away without stopping it,
/// that folder is taken away: it was made for this, and everything in it is still in the
/// archive. Nothing lands outside it: bsdtar drops the leading "/" of an absolute path, and
/// refuses an entry with a ".." or one that would be written through a link it made.
/// `progress` hears how much of the archive has been read, of its size.
pub fn extract(
    archive: &Path,
    passphrase: Option<&str>,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(u64, u64),
) -> Result<PathBuf, Unfinished> {
    let dir = archive.parent().ok_or_else(|| Unfinished::from(io::Error::other("it isn't in a folder")))?;
    let name = archive.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let stem = ops::split_extension(&name).0.to_string();
    let size = fs::metadata(archive).map_err(Unfinished::from)?.len();
    let work = ops::free_name(dir, &format!(".{stem}.extracting"));
    fs::create_dir(&work).map_err(Unfinished::from)?;
    let ran = run(archive, &work, size, passphrase, cancel, progress);
    let mut unfinished = match ran.and_then(|()| place(&work, dir, &stem).map_err(Unfinished::from)) {
        Ok(placed) => return Ok(placed),
        Err(unfinished) => unfinished,
    };
    unfinished.left = match fs::remove_dir_all(&work) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => Some(work),
        _ => None,
    };
    Err(unfinished)
}

/// Runs bsdtar on `archive` into `into`, until it's done or `cancel` is set.
fn run(
    archive: &Path,
    into: &Path,
    size: u64,
    passphrase: Option<&str>,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(u64, u64),
) -> Result<(), Unfinished> {
    // Several archives go one after the other: a stop between two starts no more.
    if cancel.load(Ordering::Relaxed) {
        return Err(Unfinished::from(io::ErrorKind::Interrupted.into()));
    }
    let opened = fs::canonicalize(archive).map_err(Unfinished::from)?;
    let mut child = spawn(&opened, into, passphrase).map_err(Unfinished::from)?;
    // What it says is read as it goes, so a long complaint never fills the pipe and stalls it,
    // counting each time it asks for a password.
    let mut stderr = child.stderr.take().expect("stderr is piped");
    let asked = Arc::new(AtomicUsize::new(0));
    let said = thread::spawn({
        let asked = asked.clone();
        move || {
            let (mut text, mut chunk) = (Vec::new(), [0; 4096]);
            while let Ok(read @ 1..) = stderr.read(&mut chunk) {
                text.extend_from_slice(&chunk[..read]);
                asked.store(String::from_utf8_lossy(&text).matches(ASKS).count(), Ordering::Relaxed);
            }
            String::from_utf8_lossy(&text).into_owned()
        }
    });
    let status = loop {
        if let Some(status) = child.try_wait().map_err(Unfinished::from)? {
            break status;
        }
        if cancel.load(Ordering::Relaxed) {
            stop(&mut child);
            let _ = said.join();
            return Err(Unfinished::from(io::ErrorKind::Interrupted.into()));
        }
        // Asked once more than there's a password for, bsdtar has none that opens it, and
        // would ask thousands of times more: seconds, when each try works out an AES key.
        if asked.load(Ordering::Relaxed) > usize::from(passphrase.is_some()) {
            stop(&mut child);
            let _ = said.join();
            return Err(Unfinished { error: io::Error::other(LOCKED), locked: true, left: None });
        }
        if let Some(read) = read_so_far(child.id(), &opened) {
            progress(read.min(size), size);
        }
        thread::sleep(POLL);
    };
    // The script ended its stand-in already; closing this end now lets go of what's left of it.
    drop(child.stdin.take());
    let said = said.join().unwrap_or_default();
    if status.success() {
        progress(size, size);
        return Ok(());
    }
    let (line, locked) = complaint(&said);
    let line = line.unwrap_or_else(|| format!("bsdtar stopped ({status})"));
    Err(Unfinished { error: io::Error::other(line), locked, left: None })
}

/// Starts bsdtar on `archive` into `into` through [`SCRIPT`], with its input left open for as
/// long as toca is here.
fn spawn(archive: &Path, into: &Path, passphrase: Option<&str>) -> io::Result<Child> {
    if !available() {
        return Err(io::Error::new(io::ErrorKind::NotFound, "bsdtar isn't installed: it comes with libarchive"));
    }
    let mut command = Command::new("setsid");
    command.args(["sh", "-c", SCRIPT, "sh"]).arg(into);
    command.args(["bsdtar", "-x", "-f"]).arg(archive).arg("-C").arg(into);
    // Names in archives are UTF-8 nearly always. Under a locale that isn't, as toca gets when
    // started with a bare environment, bsdtar skips every name with an accent and fails the
    // whole archive. C.UTF-8 also keeps its messages in the English `complaint` reads.
    command.env("LC_ALL", "C.UTF-8");
    // In the environment, which only its owner can read, rather than in the arguments, which
    // anyone can.
    match passphrase {
        Some(passphrase) => command.env("TOCA_PASSPHRASE", passphrase),
        None => command.env_remove("TOCA_PASSPHRASE"),
    };
    command.stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::piped()).spawn()
}

/// Ends the script, bsdtar and anything it started, and waits, so nothing is left a zombie.
/// setsid made the script a group of its own, numbered as it, and Linux doesn't hand out a
/// process's number to another while a group still goes by it.
fn stop(child: &mut Child) {
    let group = rustix::process::Pid::from_child(child);
    if rustix::process::kill_process_group(group, rustix::process::Signal::KILL).is_err() {
        let _ = child.kill();
    }
    let _ = child.wait();
}

/// How far bsdtar has read into `archive`, from where the kernel says its open file stands.
/// bsdtar is a child of the script `pid` runs. Zips are read from their end first, so the
/// count can step back once at the start.
fn read_so_far(pid: u32, archive: &Path) -> Option<u64> {
    let children = fs::read_to_string(format!("/proc/{pid}/task/{pid}/children")).unwrap_or_default();
    let mut family = std::iter::once(pid).chain(children.split_whitespace().filter_map(|child| child.parse().ok()));
    family.find_map(|pid| {
        let fds = fs::read_dir(format!("/proc/{pid}/fd")).ok()?;
        let fd = fds.flatten().find(|fd| fs::read_link(fd.path()).is_ok_and(|target| target == archive))?;
        let info = fs::read_to_string(format!("/proc/{pid}/fdinfo/{}", fd.file_name().to_string_lossy())).ok()?;
        position(&info)
    })
}

/// The `pos:` line of a /proc fdinfo file.
fn position(fdinfo: &str) -> Option<u64> {
    fdinfo.lines().find_map(|line| line.strip_prefix("pos:")).and_then(|pos| pos.trim().parse().ok())
}

/// What bsdtar said went wrong, in a line, and whether it's that the archive wants a password.
/// Its last line is often only that it stopped because of the others, so the first that says
/// something is taken. A password is said in toca's words, and so is a lock bsdtar can't open.
fn complaint(said: &str) -> (Option<String>, bool) {
    let lower = said.to_lowercase();
    if lower.contains("passphrase") {
        return (Some(LOCKED.into()), true);
    }
    if lower.contains("encrypt") {
        return (Some("it's locked in a way bsdtar can't open".into()), false);
    }
    let line = said
        .lines()
        .map(|line| line.trim().trim_start_matches("bsdtar:").trim())
        .find(|line| !line.is_empty() && !line.starts_with("Error exit delayed"))
        .map(str::to_string);
    (line, false)
}

/// Moves what came out into `dir`: the one thing the archive held, or the folder holding all
/// of it, named `stem`.
fn place(work: &Path, dir: &Path, stem: &str) -> io::Result<PathBuf> {
    let mut entries = fs::read_dir(work)?.map(|entry| entry.map(|e| e.file_name())).collect::<io::Result<Vec<_>>>()?;
    match entries.pop() {
        None => Err(io::Error::other("the archive is empty")),
        Some(only) if entries.is_empty() => {
            let target = ops::free_name(dir, &only.to_string_lossy());
            ops::rename_no_replace(&work.join(&only), &target)?;
            fs::remove_dir(work)?;
            Ok(target)
        }
        Some(_) => {
            let target = ops::free_name(dir, stem);
            ops::rename_no_replace(work, &target)?;
            Ok(target)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// bsdtar makes the archives too; without it, these have nothing to test.
    fn bsdtar_here() -> bool {
        let here = available();
        if !here {
            eprintln!("bsdtar or setsid isn't installed: skipping");
        }
        here
    }

    fn pack(archive: &Path, from: &Path, names: &[&str], extra: &[&str]) {
        let status = Command::new("bsdtar")
            .args(extra)
            .arg("-a")
            .arg("-cf")
            .arg(archive)
            .arg("-C")
            .arg(from)
            .args(names)
            .status()
            .unwrap();
        assert!(status.success(), "bsdtar couldn't make {}", archive.display());
    }

    fn extract_here(archive: &Path) -> Result<PathBuf, Unfinished> {
        extract(archive, None, &AtomicBool::new(false), &mut |_, _| {})
    }

    /// What's in `dir`, hidden entries included, as sorted names.
    fn names(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> =
            fs::read_dir(dir).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
        names.sort();
        names
    }

    fn fifo(path: &Path) {
        assert!(Command::new("mkfifo").arg(path).status().unwrap().success());
    }

    /// Whether anything in the process group `pid` leads still runs. Zombies don't count:
    /// they're done, and wait only for whoever reaps them.
    fn group_alive(pid: u32) -> bool {
        let Ok(procs) = fs::read_dir("/proc") else { return false };
        procs.flatten().any(|entry| {
            let stat = fs::read_to_string(entry.path().join("stat")).unwrap_or_default();
            let fields: Vec<&str> = stat.rsplit_once(')').map_or("", |(_, rest)| rest).split_whitespace().collect();
            matches!(fields.as_slice(), [state, _, group, ..] if *state != "Z" && *group == pid.to_string())
        })
    }

    /// Waits up to a few seconds for `done` to hold.
    fn soon(done: impl Fn() -> bool) -> bool {
        let started = std::time::Instant::now();
        while !done() && started.elapsed() < Duration::from_secs(10) {
            thread::sleep(Duration::from_millis(50));
        }
        done()
    }

    /// A zip locked with "pw", holding secret.txt and other.txt.
    fn locked_zip(root: &Path) -> PathBuf {
        locked_zip_with(root, "zipcrypt")
    }

    /// The same, locked the way `encryption` says: zipcrypt, the old way, or aes256.
    fn locked_zip_with(root: &Path, encryption: &str) -> PathBuf {
        let src = root.join("src");
        fs::create_dir(&src).unwrap();
        fs::write(src.join("secret.txt"), "shh").unwrap();
        fs::write(src.join("other.txt"), "more").unwrap();
        let archive = root.join("locked.zip");
        let options = format!("zip:encryption={encryption}");
        let lock = ["--options", &options, "--passphrase", "pw"];
        pack(&archive, &src, &["secret.txt", "other.txt"], &lock);
        archive
    }

    #[test]
    fn archives_are_told_by_their_ending_alone() {
        for name in ["export.zip", "Fotos.ZIP", "backup.tar.gz", "site.tgz", "src.tar.zst", "a.7z", "b.rar", "c.tar"] {
            assert!(can_extract(name), "{name}");
        }
        for name in ["report.docx", "book.epub", "app.jar", "notes.txt", ".zip", "zip", "photo.gz", "folder"] {
            assert!(!can_extract(name), "{name}");
        }
    }

    #[test]
    fn several_things_come_out_in_a_folder_named_after_the_archive() {
        if !bsdtar_here() {
            return;
        }
        let root = tempfile::tempdir().unwrap();
        let src = root.path().join("src");
        fs::create_dir_all(src.join("docs")).unwrap();
        fs::write(src.join("readme.txt"), "hello").unwrap();
        fs::write(src.join("docs/guia.md"), "olá").unwrap();
        fs::write(src.join("relatório de ação.txt"), "acentos").unwrap();
        let archive = root.path().join("export.zip");
        pack(&archive, &src, &["readme.txt", "docs", "relatório de ação.txt"], &[]);
        let mut heard = Vec::new();
        let placed = extract(&archive, None, &AtomicBool::new(false), &mut |read, of| heard.push((read, of))).unwrap();
        assert_eq!(placed, root.path().join("export"));
        assert_eq!(fs::read_to_string(placed.join("readme.txt")).unwrap(), "hello");
        assert_eq!(fs::read_to_string(placed.join("docs/guia.md")).unwrap(), "olá");
        assert_eq!(fs::read_to_string(placed.join("relatório de ação.txt")).unwrap(), "acentos");
        assert_eq!(names(root.path()), ["export", "export.zip", "src"], "no hidden work folder is left");
        let size = fs::metadata(&archive).unwrap().len();
        assert_eq!(heard.last(), Some(&(size, size)));
    }

    #[test]
    fn one_folder_inside_comes_out_as_itself() {
        if !bsdtar_here() {
            return;
        }
        let root = tempfile::tempdir().unwrap();
        let src = root.path().join("src");
        fs::create_dir_all(src.join("project-main/src")).unwrap();
        fs::write(src.join("project-main/src/main.rs"), "fn main() {}").unwrap();
        let archive = root.path().join("download.tar.gz");
        pack(&archive, &src, &["project-main"], &[]);
        let placed = extract_here(&archive).unwrap();
        assert_eq!(placed, root.path().join("project-main"));
        assert!(placed.join("src/main.rs").is_file());
    }

    #[test]
    fn a_name_already_taken_gets_a_number() {
        if !bsdtar_here() {
            return;
        }
        let root = tempfile::tempdir().unwrap();
        let src = root.path().join("src");
        fs::create_dir(&src).unwrap();
        fs::write(src.join("a"), "new a").unwrap();
        fs::write(src.join("b"), "new b").unwrap();
        let archive = root.path().join("pack.zip");
        pack(&archive, &src, &["a", "b"], &[]);
        fs::create_dir(root.path().join("pack")).unwrap();
        fs::write(root.path().join("pack/a"), "old a").unwrap();
        let placed = extract_here(&archive).unwrap();
        assert_eq!(placed, root.path().join("pack (2)"));
        assert_eq!(fs::read_to_string(root.path().join("pack/a")).unwrap(), "old a", "nothing is replaced");
    }

    #[test]
    fn entries_climbing_out_are_refused_and_nothing_lands_outside() {
        if !bsdtar_here() {
            return;
        }
        let root = tempfile::tempdir().unwrap();
        let maker = root.path().join("maker/inner");
        fs::create_dir_all(&maker).unwrap();
        fs::write(root.path().join("maker/escape.txt"), "gotcha").unwrap();
        let evil = root.path().join("evil.tar");
        // -P keeps the "..", as a hostile archive would have it.
        pack(&evil, &maker, &["../escape.txt"], &["-P"]);
        let target = root.path().join("target");
        fs::create_dir(&target).unwrap();
        let archive = target.join("evil.tar");
        fs::rename(&evil, &archive).unwrap();
        let unfinished = extract_here(&archive).unwrap_err();
        assert!(unfinished.error.to_string().contains(".."), "{}", unfinished.error);
        assert!(!root.path().join("escape.txt").exists());
        assert_eq!(names(&target), ["evil.tar"], "nothing is left beside the archive");
    }

    #[test]
    fn an_absolute_path_comes_out_inside_the_folder() {
        if !bsdtar_here() {
            return;
        }
        let root = tempfile::tempdir().unwrap();
        let victim = root.path().join("victim.txt");
        fs::write(&victim, "from the archive").unwrap();
        let archive = root.path().join("box/abs.tar");
        fs::create_dir(root.path().join("box")).unwrap();
        // -P keeps the leading "/", as a hostile archive would have it.
        pack(&archive, Path::new("/"), &[victim.to_str().unwrap()], &["-P"]);
        fs::write(&victim, "mine").unwrap();
        let placed = extract_here(&archive).unwrap();
        assert_eq!(fs::read_to_string(&victim).unwrap(), "mine", "the file at the absolute path is untouched");
        assert!(placed.starts_with(root.path().join("box")));
        let inside = root.path().join("box").join(victim.strip_prefix("/").unwrap());
        assert_eq!(fs::read_to_string(inside).unwrap(), "from the archive");
    }

    #[test]
    fn nothing_is_written_through_a_link_the_archive_makes() {
        if !bsdtar_here() {
            return;
        }
        let root = tempfile::tempdir().unwrap();
        let outside = root.path().join("outside");
        let (first, second) = (root.path().join("first"), root.path().join("second/link"));
        for dir in [&outside, &first, &second] {
            fs::create_dir_all(dir).unwrap();
        }
        std::os::unix::fs::symlink(&outside, first.join("link")).unwrap();
        fs::write(second.join("evil.txt"), "gotcha").unwrap();
        let archive = root.path().join("box/links.tar");
        fs::create_dir(root.path().join("box")).unwrap();
        // The link first, then a file under its name, appended as a hostile archive would.
        pack(&archive, &first, &["link"], &[]);
        let appended = Command::new("bsdtar")
            .arg("-rf")
            .arg(&archive)
            .arg("-C")
            .arg(root.path().join("second"))
            .arg("link/evil.txt")
            .status()
            .unwrap();
        assert!(appended.success());
        assert!(extract_here(&archive).is_err());
        assert_eq!(names(&outside), Vec::<String>::new(), "nothing went through the link");
        assert_eq!(names(&root.path().join("box")), ["links.tar"]);
    }

    #[test]
    fn what_isnt_an_archive_fails_and_leaves_nothing() {
        if !bsdtar_here() {
            return;
        }
        let root = tempfile::tempdir().unwrap();
        let archive = root.path().join("fake.zip");
        fs::write(&archive, "not an archive at all").unwrap();
        let unfinished = extract_here(&archive).unwrap_err();
        assert!(!unfinished.locked && unfinished.left.is_none());
        assert!(!unfinished.error.to_string().is_empty());
        assert_eq!(names(root.path()), ["fake.zip"]);
    }

    #[test]
    fn a_locked_archive_asks_for_its_password_rather_than_wait_for_one() {
        if !bsdtar_here() {
            return;
        }
        let root = tempfile::tempdir().unwrap();
        let archive = locked_zip(root.path());
        let unfinished = extract_here(&archive).unwrap_err();
        assert!(unfinished.locked);
        assert!(unfinished.error.to_string().contains("password"), "{}", unfinished.error);
        assert_eq!(names(root.path()), ["locked.zip", "src"], "nothing is left, not even what came out wrong");
    }

    #[test]
    fn its_password_opens_a_locked_archive_and_a_wrong_one_doesnt() {
        if !bsdtar_here() {
            return;
        }
        for encryption in ["zipcrypt", "aes256"] {
            let root = tempfile::tempdir().unwrap();
            let archive = locked_zip_with(root.path(), encryption);
            let never = AtomicBool::new(false);
            let started = std::time::Instant::now();
            let wrong = extract(&archive, Some("nope"), &never, &mut |_, _| {}).unwrap_err();
            assert!(wrong.locked, "{encryption}");
            assert!(started.elapsed() < Duration::from_secs(2), "{encryption}: bsdtar wasn't left trying");
            assert_eq!(names(root.path()), ["locked.zip", "src"], "{encryption}");
            let placed = extract(&archive, Some("pw"), &never, &mut |_, _| {}).unwrap();
            assert_eq!(placed, root.path().join("locked"));
            assert_eq!(fs::read_to_string(placed.join("secret.txt")).unwrap(), "shh", "{encryption}");
            let other = fs::read_to_string(placed.join("other.txt")).unwrap();
            assert_eq!(other, "more", "{encryption}: one password opens every entry");
        }
    }

    #[test]
    fn a_password_never_reaches_the_arguments() {
        if !bsdtar_here() {
            return;
        }
        let root = tempfile::tempdir().unwrap();
        let archive = root.path().join("stuck.zip");
        fifo(&archive);
        let mut child = spawn(&archive, root.path(), Some("hunter2")).unwrap();
        let pid = child.id();
        thread::sleep(Duration::from_millis(200));
        let children = fs::read_to_string(format!("/proc/{pid}/task/{pid}/children")).unwrap();
        let family: Vec<String> =
            std::iter::once(pid.to_string()).chain(children.split_whitespace().map(Into::into)).collect();
        assert!(family.len() > 1, "bsdtar runs under the script");
        for pid in family {
            let cmdline = fs::read(format!("/proc/{pid}/cmdline")).unwrap_or_default();
            assert!(!String::from_utf8_lossy(&cmdline).contains("hunter2"), "process {pid}");
        }
        stop(&mut child);
        assert!(soon(|| !group_alive(pid)), "bsdtar was left running");
    }

    #[test]
    fn a_stop_ends_bsdtar_and_leaves_nothing_beside_the_archive() {
        if !bsdtar_here() {
            return;
        }
        let root = tempfile::tempdir().unwrap();
        // A pipe no one writes to keeps bsdtar waiting for as long as the test needs.
        let archive = root.path().join("stuck.tar");
        fifo(&archive);
        let cancel = AtomicBool::new(false);
        let started = std::time::Instant::now();
        let unfinished = thread::scope(|scope| {
            scope.spawn(|| {
                thread::sleep(Duration::from_millis(300));
                cancel.store(true, Ordering::Relaxed);
            });
            extract(&archive, None, &cancel, &mut |_, _| {}).unwrap_err()
        });
        assert_eq!(unfinished.error.kind(), io::ErrorKind::Interrupted);
        assert!(started.elapsed() < Duration::from_secs(5), "bsdtar was left running");
        assert_eq!(names(root.path()), ["stuck.tar"]);
    }

    #[test]
    fn a_stop_before_the_start_runs_nothing() {
        let root = tempfile::tempdir().unwrap();
        let archive = root.path().join("never.zip");
        fs::write(&archive, "whatever").unwrap();
        let unfinished = extract(&archive, None, &AtomicBool::new(true), &mut |_, _| {}).unwrap_err();
        assert_eq!(unfinished.error.kind(), io::ErrorKind::Interrupted);
        assert_eq!(names(root.path()), ["never.zip"]);
    }

    #[test]
    fn toca_going_away_ends_bsdtar_and_takes_its_folder_away() {
        if !bsdtar_here() {
            return;
        }
        let root = tempfile::tempdir().unwrap();
        let archive = root.path().join("stuck.tar");
        fifo(&archive);
        let work = root.path().join(".stuck.extracting");
        fs::create_dir(&work).unwrap();
        fs::write(work.join("half"), "written before toca went").unwrap();
        let mut child = spawn(&archive, &work, None).unwrap();
        thread::sleep(Duration::from_millis(300));
        assert!(child.try_wait().unwrap().is_none(), "bsdtar waits on the pipe");
        // What toca's going away does to the script: its end of the input closes.
        drop(child.stdin.take());
        let pid = child.id();
        assert!(!child.wait().unwrap().success(), "the stand-in ended the script too");
        assert!(soon(|| !group_alive(pid)), "nothing of the session is left running");
        assert!(soon(|| !work.exists()), "the half-filled folder is gone");
    }

    #[test]
    fn toca_letting_go_after_bsdtar_is_done_ends_nothing() {
        if !bsdtar_here() {
            return;
        }
        let root = tempfile::tempdir().unwrap();
        let src = root.path().join("src");
        fs::create_dir(&src).unwrap();
        fs::write(src.join("a"), "a").unwrap();
        let archive = root.path().join("fine.tar");
        pack(&archive, &src, &["a"], &[]);
        let work = root.path().join("out");
        fs::create_dir(&work).unwrap();
        let mut child = spawn(&archive, &work, None).unwrap();
        // As run does: wait() would close the input first, which is toca going away.
        let status = loop {
            if let Some(status) = child.try_wait().unwrap() {
                break status;
            }
            thread::sleep(Duration::from_millis(20));
        };
        assert!(status.success());
        drop(child.stdin.take());
        assert!(soon(|| !group_alive(child.id())));
        assert_eq!(fs::read_to_string(work.join("a")).unwrap(), "a", "the stand-in was gone before toca let go");
    }

    #[test]
    #[ignore = "needs a real rclone mount: scripts/fuse-check"]
    fn archives_come_apart_in_a_fuse_mount() {
        let Some(mount) = std::env::var_os("TOCA_FUSE_DIR").map(PathBuf::from) else {
            panic!("TOCA_FUSE_DIR names the mount: run scripts/fuse-check");
        };
        let local = tempfile::tempdir().unwrap();
        let src = local.path().join("src");
        fs::create_dir_all(src.join("fotos")).unwrap();
        fs::write(src.join("fotos/praia.jpg"), "pixels").unwrap();
        fs::write(src.join("notas.txt"), "notas").unwrap();
        pack(&local.path().join("pacote.zip"), &src, &["fotos", "notas.txt"], &[]);
        let archive = mount.join("pacote.zip");
        fs::copy(local.path().join("pacote.zip"), &archive).unwrap();
        let placed = extract_here(&archive).unwrap();
        assert_eq!(placed, mount.join("pacote"));
        assert_eq!(fs::read_to_string(placed.join("fotos/praia.jpg")).unwrap(), "pixels");
        assert_eq!(fs::read_to_string(placed.join("notas.txt")).unwrap(), "notas");
        let other = local.path().join("other");
        fs::create_dir(&other).unwrap();
        let locked = locked_zip(&other);
        fs::copy(&locked, mount.join("locked.zip")).unwrap();
        assert!(extract_here(&mount.join("locked.zip")).unwrap_err().locked);
        let opened = extract(&mount.join("locked.zip"), Some("pw"), &AtomicBool::new(false), &mut |_, _| {}).unwrap();
        assert_eq!(fs::read_to_string(opened.join("secret.txt")).unwrap(), "shh");
        assert!(!names(&mount).iter().any(|name| name.ends_with(".extracting")));
    }

    #[test]
    fn the_read_position_comes_from_fdinfo() {
        assert_eq!(position("pos:\t4096\nflags:\t0100000\nmnt_id:\t31\n"), Some(4096));
        assert_eq!(position("flags:\t0100000\n"), None);
    }

    #[test]
    fn bsdtars_first_real_complaint_is_kept() {
        let said = "bsdtar: ../escape.txt: Path contains '..'\nbsdtar: Error exit delayed from previous errors.\n";
        assert_eq!(complaint(said), (Some("../escape.txt: Path contains '..'".into()), false));
        let (line, locked) = complaint("a.txt: Too many incorrect passphrases: Unknown error -1\n");
        assert!(locked && line.unwrap().contains("password"));
        let (line, locked) = complaint("bsdtar: x.rar: RAR encryption support unavailable.\n");
        assert!(!locked && line.unwrap().contains("locked"));
        assert_eq!(complaint(""), (None, false));
    }
}
