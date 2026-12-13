//! Taking what an archive holds out beside it, through bsdtar, which reads zip, tar in each
//! of its compressions, 7z and rar.

use std::{
    fs,
    io::{self, Read},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{
        OnceLock,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::Duration,
};

use jiff::Zoned;

use crate::{
    launch,
    ops::{self, Partial},
    trash::Trash,
};

/// The endings of the archives toca takes apart. Only these: a .docx or an .epub is a zip
/// inside too, and opening one must never turn it into a folder.
const ENDINGS: &[&str] = &[
    ".zip", ".tar", ".tar.gz", ".tgz", ".tar.bz2", ".tbz", ".tbz2", ".tar.xz", ".txz", ".tar.zst", ".tzst", ".7z",
    ".rar",
];

/// How often an extraction going on is looked at: whether it was stopped, and how far it has
/// read.
const POLL: Duration = Duration::from_millis(100);

/// Whether a file with this name is an archive toca takes apart.
pub fn can_extract(name: &str) -> bool {
    let name = name.to_lowercase();
    ENDINGS.iter().any(|ending| name.len() > ending.len() && name.ends_with(ending))
}

/// Whether bsdtar is here to take archives apart. It comes with libarchive, which pacman
/// itself needs, but other systems package it on its own.
pub fn available() -> bool {
    static FOUND: OnceLock<bool> = OnceLock::new();
    *FOUND.get_or_init(|| launch::on_path("bsdtar"))
}

/// Why an extraction didn't finish, and what became of what had come out by then.
#[derive(Debug)]
pub struct Unfinished {
    pub error: io::Error,
    pub partial: Option<Partial>,
}

/// Takes what `archive` holds out into the folder it's in, and returns where it went: the one
/// thing an archive holds, under its own name, or a folder named after the archive holding
/// all of them. A name already taken gets " (2)" and so on, so nothing is replaced.
///
/// It all comes out first into a hidden folder beside the archive, so nothing half made shows
/// under its final name. When it fails or is stopped, what had come out goes to the trash.
/// Nothing lands outside that folder: bsdtar drops the leading "/" of an absolute path, and
/// refuses an entry with a ".." or one that would be written through a link it made.
/// `progress` hears how much of the archive has been read, of its size.
pub fn extract(
    archive: &Path,
    home_trash: &Trash,
    now: &Zoned,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(u64, u64),
) -> Result<PathBuf, Unfinished> {
    let fail = |error| Unfinished { error, partial: None };
    let dir = archive.parent().ok_or_else(|| fail(io::Error::other("it isn't in a folder")))?;
    let name = archive.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let stem = ops::split_extension(&name).0.to_string();
    let size = fs::metadata(archive).map_err(fail)?.len();
    let work = ops::free_name(dir, &format!(".{stem}.extracting"));
    fs::create_dir(&work).map_err(fail)?;
    let error = match run(archive, &work, size, cancel, progress).and_then(|()| place(&work, dir, &stem)) {
        Ok(placed) => return Ok(placed),
        Err(error) => error,
    };
    Err(Unfinished { error, partial: clean_up(&work, dir, &stem, home_trash, now) })
}

/// Runs bsdtar on `archive` into `into`, until it's done or `cancel` is set.
fn run(
    archive: &Path,
    into: &Path,
    size: u64,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(u64, u64),
) -> io::Result<()> {
    // Several archives go one after the other: a stop between two starts no more.
    if cancel.load(Ordering::Relaxed) {
        return Err(io::ErrorKind::Interrupted.into());
    }
    if !available() {
        return Err(io::Error::new(io::ErrorKind::NotFound, "bsdtar isn't installed: it comes with libarchive"));
    }
    let opened = fs::canonicalize(archive)?;
    // A session of its own leaves bsdtar no terminal to ask a password on: it would wait there
    // unseen when toca was started from one. With none, and nothing on its input, it gives up.
    // Its own process group also lets a stop reach whatever it starts to decompress. setsid
    // turns into bsdtar, keeping the process.
    let mut command = Command::new(if launch::on_path("setsid") { "setsid" } else { "bsdtar" });
    if command.get_program() == "setsid" {
        command.arg("bsdtar");
    }
    command.arg("-x").arg("-f").arg(&opened).arg("-C").arg(into);
    // Names in archives are UTF-8 nearly always. Under a locale that isn't, as toca gets when
    // started with a bare environment, bsdtar skips every name with an accent and fails the
    // whole archive. C.UTF-8 also keeps its messages in the English `complaint` reads.
    command.env("LC_ALL", "C.UTF-8");
    let mut child = command.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::piped()).spawn()?;
    // What it says is read as it goes, so a long complaint never fills the pipe and stalls it.
    let mut stderr = child.stderr.take().expect("stderr is piped");
    let said = thread::spawn(move || {
        let mut text = String::new();
        let _ = stderr.read_to_string(&mut text);
        text
    });
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if cancel.load(Ordering::Relaxed) {
            stop(&mut child);
            let _ = said.join();
            return Err(io::ErrorKind::Interrupted.into());
        }
        if let Some(read) = read_so_far(child.id(), &opened) {
            progress(read.min(size), size);
        }
        thread::sleep(POLL);
    };
    let said = said.join().unwrap_or_default();
    if status.success() {
        progress(size, size);
        return Ok(());
    }
    Err(io::Error::other(complaint(&said).unwrap_or_else(|| format!("bsdtar stopped ({status})"))))
}

/// Ends bsdtar and anything it started, and waits for it, so it leaves no zombie behind. A
/// group numbered as bsdtar is only ever its own: Linux doesn't hand out a process's number
/// to another while a group still goes by it.
fn stop(child: &mut Child) {
    let group = rustix::process::Pid::from_child(child);
    if rustix::process::kill_process_group(group, rustix::process::Signal::KILL).is_err() {
        let _ = child.kill();
    }
    let _ = child.wait();
}

/// How far the process `pid` has read into `archive`, from where the kernel says its open
/// file stands. Zips are read from their end first, so the count can step back once at the
/// start.
fn read_so_far(pid: u32, archive: &Path) -> Option<u64> {
    let fds = fs::read_dir(format!("/proc/{pid}/fd")).ok()?;
    let fd = fds.flatten().find(|fd| fs::read_link(fd.path()).is_ok_and(|target| target == archive))?;
    let info = fs::read_to_string(format!("/proc/{pid}/fdinfo/{}", fd.file_name().to_string_lossy())).ok()?;
    position(&info)
}

/// The `pos:` line of a /proc fdinfo file.
fn position(fdinfo: &str) -> Option<u64> {
    fdinfo.lines().find_map(|line| line.strip_prefix("pos:")).and_then(|pos| pos.trim().parse().ok())
}

/// What bsdtar said went wrong, in a line. Its last line is often only that it stopped
/// because of the others, so the first that says something is taken; a missing password is
/// said in toca's words.
fn complaint(said: &str) -> Option<String> {
    if said.to_lowercase().contains("passphrase") {
        return Some("it's protected by a password, which toca can't ask for yet".into());
    }
    said.lines()
        .map(|line| line.trim().trim_start_matches("bsdtar:").trim())
        .find(|line| !line.is_empty() && !line.starts_with("Error exit delayed"))
        .map(str::to_string)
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

/// What a failed or stopped extraction left: nothing when nothing had come out yet, or what
/// had, named after the archive and sent to the trash, so the folder doesn't keep half of it.
fn clean_up(work: &Path, dir: &Path, stem: &str, home_trash: &Trash, now: &Zoned) -> Option<Partial> {
    if fs::remove_dir(work).is_ok() || work.symlink_metadata().is_err() {
        return None;
    }
    let shown = ops::free_name(dir, stem);
    let left = if ops::rename_no_replace(work, &shown).is_ok() { shown } else { work.to_path_buf() };
    let trashed = Trash::for_path(&left, home_trash).and_then(|t| t.put(&left, now));
    Some(trashed.map_or(Partial::LeftAt(left), Partial::Trashed))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fmt::now;

    /// bsdtar makes the archives too; without it, these have nothing to test.
    fn bsdtar_here() -> bool {
        let here = available();
        if !here {
            eprintln!("bsdtar isn't installed: skipping");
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

    fn extract_here(archive: &Path, trash: &Trash) -> Result<PathBuf, Unfinished> {
        extract(archive, trash, &now(), &AtomicBool::new(false), &mut |_, _| {})
    }

    /// What's in `dir`, hidden entries included, as sorted names.
    fn names(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> =
            fs::read_dir(dir).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
        names.sort();
        names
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
        let trash = Trash::at(&root.path().join("Trash"));
        let mut heard = Vec::new();
        let placed =
            extract(&archive, &trash, &now(), &AtomicBool::new(false), &mut |read, of| heard.push((read, of))).unwrap();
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
        let placed = extract_here(&archive, &Trash::at(&root.path().join("Trash"))).unwrap();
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
        let placed = extract_here(&archive, &Trash::at(&root.path().join("Trash"))).unwrap();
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
        let unfinished = extract_here(&archive, &Trash::at(&root.path().join("Trash"))).unwrap_err();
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
        let placed = extract_here(&archive, &Trash::at(&root.path().join("Trash"))).unwrap();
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
        assert!(extract_here(&archive, &Trash::at(&root.path().join("Trash"))).is_err());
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
        let unfinished = extract_here(&archive, &Trash::at(&root.path().join("Trash"))).unwrap_err();
        assert!(unfinished.partial.is_none());
        assert!(!unfinished.error.to_string().is_empty());
        assert_eq!(names(root.path()), ["fake.zip"]);
    }

    #[test]
    fn a_password_protected_archive_fails_rather_than_wait_for_one() {
        if !bsdtar_here() {
            return;
        }
        let root = tempfile::tempdir().unwrap();
        let src = root.path().join("src");
        fs::create_dir(&src).unwrap();
        fs::write(src.join("secret.txt"), "shh").unwrap();
        let archive = root.path().join("locked.zip");
        pack(&archive, &src, &["secret.txt"], &["--options", "zip:encryption=zipcrypt", "--passphrase", "pw"]);
        let trash = Trash::at(&root.path().join("Trash"));
        let unfinished = extract_here(&archive, &trash).unwrap_err();
        assert!(unfinished.error.to_string().contains("password"), "{}", unfinished.error);
        assert!(!root.path().join("secret.txt").exists());
        assert!(!names(root.path()).iter().any(|name| name.ends_with(".extracting")));
    }

    #[test]
    fn a_stop_ends_bsdtar_and_leaves_nothing_beside_the_archive() {
        if !bsdtar_here() {
            return;
        }
        let root = tempfile::tempdir().unwrap();
        // A pipe no one writes to keeps bsdtar waiting for as long as the test needs.
        let archive = root.path().join("stuck.tar");
        assert!(Command::new("mkfifo").arg(&archive).status().unwrap().success());
        let trash = Trash::at(&root.path().join("Trash"));
        let cancel = AtomicBool::new(false);
        let started = std::time::Instant::now();
        let unfinished = thread::scope(|scope| {
            scope.spawn(|| {
                thread::sleep(Duration::from_millis(300));
                cancel.store(true, Ordering::Relaxed);
            });
            extract(&archive, &trash, &now(), &cancel, &mut |_, _| {}).unwrap_err()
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
        let trash = Trash::at(&root.path().join("Trash"));
        let unfinished = extract(&archive, &trash, &now(), &AtomicBool::new(true), &mut |_, _| {}).unwrap_err();
        assert_eq!(unfinished.error.kind(), io::ErrorKind::Interrupted);
        assert_eq!(names(root.path()), ["never.zip"]);
    }

    #[test]
    fn what_came_out_before_a_failure_goes_to_the_trash_named_after_the_archive() {
        let root = tempfile::tempdir().unwrap();
        let work = root.path().join(".half.extracting");
        fs::create_dir(&work).unwrap();
        fs::write(work.join("first"), "1").unwrap();
        let trash = Trash::at(&root.path().join("Trash"));
        let Some(Partial::Trashed(trashed)) = clean_up(&work, root.path(), "half", &trash, &now()) else {
            panic!("what came out wasn't trashed")
        };
        assert_eq!(trashed.original, root.path().join("half"));
        assert!(trashed.in_trash.join("first").is_file());
        assert!(!work.exists());
        assert!(clean_up(&root.path().join(".none.extracting"), root.path(), "none", &trash, &now()).is_none());
    }

    #[test]
    fn the_read_position_comes_from_fdinfo() {
        assert_eq!(position("pos:\t4096\nflags:\t0100000\nmnt_id:\t31\n"), Some(4096));
        assert_eq!(position("flags:\t0100000\n"), None);
    }

    #[test]
    fn bsdtars_first_real_complaint_is_kept() {
        let said = "bsdtar: ../escape.txt: Path contains '..'\nbsdtar: Error exit delayed from previous errors.\n";
        assert_eq!(complaint(said).as_deref(), Some("../escape.txt: Path contains '..'"));
        assert_eq!(complaint("bsdtar: Incorrect passphrase\n").as_deref().map(|s| s.contains("password")), Some(true));
        assert_eq!(complaint(""), None);
    }
}
