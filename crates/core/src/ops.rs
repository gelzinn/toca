//! Making, renaming, copying and moving files. Nothing here overwrites or deletes: a name that
//! is taken gets a new one, and what a move leaves behind on another drive goes to the trash.

use std::{
    fs,
    io::{self, Read, Write},
    os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt},
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
};

use jiff::Zoned;

use crate::{
    cloud,
    trash::{self, Trash, Trashed},
};

/// Why `name` can't name a file, in words for the user; `None` when it can.
pub fn check_name(name: &str) -> Option<&'static str> {
    if name.trim().is_empty() {
        Some("Give it a name")
    } else if name == "." || name == ".." {
        Some("That name is reserved")
    } else if name.contains('/') {
        Some("A name can't contain /")
    } else if name.contains('\0') {
        Some("A name can't contain a null character")
    } else if name.len() > 255 {
        Some("That name is too long")
    } else {
        None
    }
}

fn invalid(reason: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, reason.to_string())
}

pub fn new_folder(dir: &Path, name: &str) -> io::Result<PathBuf> {
    if let Some(reason) = check_name(name) {
        return Err(invalid(reason));
    }
    let path = dir.join(name);
    fs::create_dir(&path).map_err(|e| match e.kind() {
        io::ErrorKind::AlreadyExists => invalid("Something with that name is already here"),
        _ => cloud::explained(dir, e),
    })?;
    Ok(path)
}

/// Renames `path` within its folder, refusing to replace anything already called `name`.
pub fn rename(path: &Path, name: &str) -> io::Result<PathBuf> {
    if let Some(reason) = check_name(name) {
        return Err(invalid(reason));
    }
    let target = path.with_file_name(name);
    if target == path {
        return Ok(target);
    }
    rename_no_replace(path, &target).map_err(|e| match e.kind() {
        io::ErrorKind::AlreadyExists => invalid("Something with that name is already here"),
        _ => cloud::explained(path, e),
    })?;
    Ok(target)
}

/// A rename that fails rather than replace what's at `to`, atomically where the filesystem
/// can; one that can't (some FUSE and network ones) gets a check first instead.
pub(crate) fn rename_no_replace(from: &Path, to: &Path) -> io::Result<()> {
    use rustix::fs::{CWD, RenameFlags, renameat_with};
    match renameat_with(CWD, from, CWD, to, RenameFlags::NOREPLACE) {
        Ok(()) => Ok(()),
        Err(rustix::io::Errno::INVAL | rustix::io::Errno::NOSYS) => {
            if to.symlink_metadata().is_ok() {
                return Err(io::ErrorKind::AlreadyExists.into());
            }
            fs::rename(from, to)
        }
        Err(errno) => Err(errno.into()),
    }
}

/// `name` in `dir` if it's free, or the first free "name (2).ext", "name (3).ext"…
pub fn free_name(dir: &Path, name: &str) -> PathBuf {
    let path = dir.join(name);
    if path.symlink_metadata().is_err() {
        return path;
    }
    let (stem, ext) = split_extension(name);
    (2..)
        .map(|n| dir.join(format!("{stem} ({n}){ext}")))
        .find(|candidate| candidate.symlink_metadata().is_err())
        .expect("some number is free")
}

/// "foto.jpg" → ("foto", ".jpg"); "backup.tar.gz" → ("backup", ".tar.gz"); ".env" → (".env", "").
pub fn split_extension(name: &str) -> (&str, &str) {
    for double in [".tar.gz", ".tar.xz", ".tar.bz2", ".tar.zst"] {
        if name.len() > double.len() && name.to_lowercase().ends_with(double) {
            return name.split_at(name.len() - double.len());
        }
    }
    match name.rfind('.') {
        Some(0) | None => (name, ""),
        Some(dot) => name.split_at(dot),
    }
}

/// The files in text pasted from the clipboard: one path or `file://` URI a line, as file
/// managers and terminals copy them. `None` unless every line names a file that exists.
pub fn parse_pasted(text: &str) -> Option<Vec<PathBuf>> {
    let paths = text
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .map(|line| match line.strip_prefix("file://") {
            Some(rest) => percent_decode(rest),
            None => Some(PathBuf::from(line)),
        })
        .collect::<Option<Vec<_>>>()?;
    let usable = !paths.is_empty() && paths.iter().all(|p| p.is_absolute() && p.symlink_metadata().is_ok());
    usable.then_some(paths)
}

/// A local path as a `file://` URI, every byte outside the unreserved set and `/` written as
/// `%XX`, so a name in any encoding comes back exactly through `percent_decode`.
pub fn file_uri(path: &Path) -> String {
    use std::os::unix::ffi::OsStrExt;
    let mut uri = String::from("file://");
    for &byte in path.as_os_str().as_bytes() {
        if byte.is_ascii_alphanumeric() || b"-._~/".contains(&byte) {
            uri.push(byte as char);
        } else {
            uri.push_str(&format!("%{byte:02X}"));
        }
    }
    uri
}

/// The path in the rest of a `file://` URI, `%XX` decoded byte by byte.
pub fn percent_decode(text: &str) -> Option<PathBuf> {
    use std::os::unix::ffi::OsStringExt;
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let hex = std::str::from_utf8(bytes.get(i + 1..i + 3)?).ok()?;
            out.push(u8::from_str_radix(hex, 16).ok()?);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    Some(std::ffi::OsString::from_vec(out).into())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Copy,
    Move,
}

#[derive(Clone, Debug, Default)]
pub struct Progress {
    pub done: u64,
    pub total: u64,
    /// What it's doing when that isn't copying bytes, such as counting what's in a cloud account.
    pub stage: Option<String>,
    /// About how many seconds are left, when that's known.
    pub eta: Option<u64>,
}

/// What a transfer did, for the status bar and for undoing it.
#[derive(Clone, Debug, Default)]
pub struct Done {
    /// Each source and where it ended up.
    pub placed: Vec<(PathBuf, PathBuf)>,
    /// Originals of a move across drives, which were copied and then trashed.
    pub trashed: Vec<Trashed>,
    /// Sockets, pipes and devices: not files that can be copied.
    pub skipped: usize,
    /// The unfinished copy an error or a stop left, moved to the trash so the folder doesn't
    /// keep half of it; still at its place when even that failed.
    pub partial: Option<Partial>,
    /// What went from one cloud account to another, which rclone carried: their names, and
    /// whether a move left something behind. Its originals are in the service's trash, which
    /// toca can't take them back out of.
    pub between: Option<Between>,
}

#[derive(Clone, Debug)]
pub struct Between {
    pub from: String,
    pub to: String,
    /// What a move left in the first account, for the status bar.
    pub stayed: Option<String>,
}

#[derive(Clone, Debug)]
pub enum Partial {
    Trashed(Trashed),
    LeftAt(PathBuf),
    /// Taken out of the cloud account of this name.
    Removed(String),
}

fn stopped() -> io::Error {
    io::Error::new(io::ErrorKind::Interrupted, "Stopped")
}

/// Copies or moves `sources` into `dest`. Stops at the first error or when `cancel` is set, and
/// says what got done before that either way.
pub fn transfer(
    mode: Mode,
    sources: &[PathBuf],
    dest: &Path,
    home_trash: &Trash,
    now: &Zoned,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(&Progress),
) -> (Done, Option<io::Error>) {
    let mut done = Done::default();
    // A move on the same drive renames, which takes no time to speak of: only what's copied is
    // counted, rather than walking each folder, which in a cloud account asks the service for
    // every folder inside.
    let dest_drive = fs::metadata(dest).map(|meta| meta.dev()).ok();
    let renamed = |source: &PathBuf| {
        mode == Mode::Move && fs::symlink_metadata(source).is_ok_and(|meta| Some(meta.dev()) == dest_drive)
    };
    // rclone counts what goes between accounts itself, without a walk through the mount.
    let carried = |source: &PathBuf| crate::cloud_transfer::between(source, dest);
    let total =
        sources.iter().filter(|source| !renamed(source) && !carried(source)).map(|source| tree_size(source)).sum();
    let mut state = Progress { done: 0, total, ..Progress::default() };
    progress(&state);
    // What goes between accounts is counted first, all of it, so the bar doesn't fall back as
    // each item starts.
    let mut carried_bytes = std::collections::HashMap::new();
    if sources.iter().any(|source| !renamed(source) && carried(source)) {
        state.stage = Some("counting what's to go".to_string());
        progress(&state);
        for source in sources.iter().filter(|source| !renamed(source) && carried(source)) {
            match crate::cloud_transfer::size_of(source, cancel) {
                Ok(bytes) => {
                    carried_bytes.insert(source.clone(), bytes);
                    state.total += bytes;
                }
                Err(error) => return (done, Some(error)),
            }
        }
        state.stage = None;
        progress(&state);
    }
    for source in sources {
        if cancel.load(Ordering::Relaxed) {
            return (done, Some(stopped()));
        }
        let Some(name) = source.file_name().map(|n| n.to_string_lossy().into_owned()) else {
            continue;
        };
        if dest.starts_with(source) {
            return (done, Some(invalid("A folder can't go inside itself")));
        }
        if mode == Mode::Move && source.parent() == Some(dest) {
            continue;
        }
        if carried(source) {
            let done_before = state.done;
            let bytes = carried_bytes.get(source).copied().unwrap_or(0);
            // Only the bytes sent move the bar: what a stage counts, as originals taken out,
            // is said in its words.
            let mut heard = |copied: u64, of: u64, stage: Option<String>, eta: Option<u64>| {
                if stage.is_none() {
                    state.done = done_before + copied;
                    // Google documents are counted as nothing until they're made into files.
                    state.total = state.total.max(done_before + of);
                }
                state.stage = stage;
                state.eta = eta;
                progress(&state);
            };
            let carried = crate::cloud_transfer::carry(mode, source, dest, bytes, cancel, &mut heard);
            state.done = state.done.max(done_before + bytes);
            state.stage = None;
            state.eta = None;
            match carried {
                Ok(carried) => {
                    let between = done.between.get_or_insert(Between {
                        from: carried.from.clone(),
                        to: carried.to.clone(),
                        stayed: None,
                    });
                    if carried.stayed.is_some() {
                        between.stayed = carried.stayed;
                    }
                    done.placed.push((source.clone(), carried.target));
                    continue;
                }
                Err(unfinished) => {
                    done.partial = match (unfinished.left, unfinished.removed_from) {
                        (Some(left), _) => Some(Partial::LeftAt(left)),
                        (None, Some(account)) => Some(Partial::Removed(account)),
                        (None, None) => None,
                    };
                    return (done, Some(unfinished.error));
                }
            }
        }
        let target = free_name(dest, &name);
        let copied = match mode {
            Mode::Copy => copy_tree(source, &target, &mut state, &mut done, cancel, progress),
            Mode::Move => match rename_no_replace(source, &target) {
                Ok(()) => {
                    done.placed.push((source.clone(), target));
                    continue;
                }
                Err(e) if e.kind() == io::ErrorKind::CrossesDevices => {
                    if renamed(source) {
                        state.total += tree_size(source);
                    }
                    copy_tree(source, &target, &mut state, &mut done, cancel, progress)
                }
                Err(e) => return (done, Some(cloud::explained(source, e))),
            },
        };
        if let Err(error) = copied {
            if target.symlink_metadata().is_ok() {
                let cleaned = Trash::for_path(&target, home_trash).and_then(|t| t.put(&target, now));
                done.partial = Some(cleaned.map_or(Partial::LeftAt(target), Partial::Trashed));
            }
            return (done, Some(cloud::explained(dest, error)));
        }
        // The copy is whole: a move then sends the original to the trash. If that fails the
        // file is in both places, which is reported but loses nothing.
        done.placed.push((source.clone(), target));
        if mode == Mode::Move {
            match Trash::for_path(source, home_trash).and_then(|t| t.put(source, now)) {
                Ok(trashed) => done.trashed.push(trashed),
                Err(e) => {
                    let message = format!("Copied, but couldn't move the original to the trash: {e}");
                    return (done, Some(io::Error::new(e.kind(), message)));
                }
            }
        }
    }
    (done, None)
}

/// One change toca made, and how to take it back.
#[derive(Clone, Debug)]
pub enum Undo {
    Trashed(Vec<Trashed>),
    Renamed {
        from: PathBuf,
        to: PathBuf,
    },
    Created(PathBuf),
    /// What came out of archives, one path each.
    Extracted(Vec<PathBuf>),
    Transferred {
        mode: Mode,
        done: Done,
    },
}

impl Undo {
    /// Takes the change back. Nothing is deleted doing it: what a copy or a new folder made
    /// goes to the trash, and nothing that has appeared since is replaced.
    pub fn run(&self, home_trash: &Trash, now: &Zoned) -> io::Result<()> {
        let to_trash = |path: &Path| Trash::for_path(path, home_trash).and_then(|t| t.put(path, now)).map(drop);
        let mut first_error = None;
        let mut keep = |result: io::Result<()>| {
            if let Err(e) = result {
                first_error.get_or_insert(e);
            }
        };
        match self {
            Undo::Trashed(items) => items.iter().for_each(|t| keep(trash::restore(t))),
            Undo::Renamed { from, to } => keep(rename_no_replace(to, from)),
            Undo::Created(path) => keep(to_trash(path)),
            Undo::Extracted(paths) => paths.iter().for_each(|path| keep(to_trash(path))),
            Undo::Transferred { mode: Mode::Copy, done } => {
                done.placed.iter().for_each(|(_, copy)| keep(to_trash(copy)))
            }
            Undo::Transferred { mode: Mode::Move, done } => {
                for (source, target) in &done.placed {
                    let original = std::path::absolute(source).unwrap_or_else(|_| source.clone());
                    if let Some(trashed) = done.trashed.iter().find(|t| t.original == original) {
                        keep(trash::restore(trashed).and_then(|()| to_trash(target)));
                    } else if source.symlink_metadata().is_ok() {
                        keep(to_trash(target));
                    } else {
                        keep(rename_no_replace(target, source));
                    }
                }
            }
        }
        first_error.map_or(Ok(()), Err)
    }

    /// What taking it back does, for the status bar: "Restored notes.txt".
    pub fn describe(&self) -> String {
        let name =
            |p: &Path| p.file_name().map_or_else(|| p.display().to_string(), |n| n.to_string_lossy().into_owned());
        let count = |n: usize, first: &Path| {
            if n == 1 { name(first) } else { format!("{n} items") }
        };
        match self {
            Undo::Trashed(items) => match items.first() {
                Some(first) => format!("Restored {}", count(items.len(), &first.original)),
                None => "Nothing to restore".into(),
            },
            Undo::Renamed { from, .. } => format!("Renamed back to {}", name(from)),
            Undo::Created(path) => format!("Moved {} to the trash", name(path)),
            Undo::Extracted(paths) => match paths.first() {
                Some(first) => format!("Moved {} to the trash", count(paths.len(), first)),
                None => "Nothing to undo".into(),
            },
            Undo::Transferred { mode, done } => match (mode, done.placed.first()) {
                (_, None) => "Nothing to undo".into(),
                (Mode::Copy, Some((_, first))) => {
                    format!("Moved the copy of {} to the trash", count(done.placed.len(), first))
                }
                (Mode::Move, Some((first, _))) => {
                    format!("Moved {} back", count(done.placed.len(), first))
                }
            },
        }
    }
}

/// Bytes of the files under `path`, not following links.
fn tree_size(path: &Path) -> u64 {
    let Ok(meta) = fs::symlink_metadata(path) else {
        return 0;
    };
    if !meta.is_dir() {
        return if meta.is_file() { meta.len() } else { 0 };
    }
    fs::read_dir(path).map(|d| d.flatten().map(|e| tree_size(&e.path())).sum()).unwrap_or(0)
}

/// Copies a file, a link or a whole folder to `dst`, which must not exist yet. Files keep their
/// permissions and modification time; links are copied as links, not followed.
fn copy_tree(
    src: &Path,
    dst: &Path,
    state: &mut Progress,
    done: &mut Done,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(&Progress),
) -> io::Result<()> {
    if cancel.load(Ordering::Relaxed) {
        return Err(io::Error::new(io::ErrorKind::Interrupted, "Stopped"));
    }
    let meta = fs::symlink_metadata(src)?;
    let kind = meta.file_type();
    if kind.is_symlink() {
        std::os::unix::fs::symlink(fs::read_link(src)?, dst)?;
    } else if kind.is_dir() {
        fs::create_dir(dst)?;
        for entry in fs::read_dir(src)? {
            let entry = entry?;
            copy_tree(&entry.path(), &dst.join(entry.file_name()), state, done, cancel, progress)?;
        }
        fs::set_permissions(dst, meta.permissions())?;
    } else if kind.is_file() && meta.len() == 0 && cloud::in_drive_account(src) {
        // A Google document, Docs, Sheets or Slides, is made into a file only when it's asked
        // for: read through the mount it would arrive empty, and a move would then trash the
        // original. rclone brings it down made into one.
        cloud::copy_document_to(src, dst)?;
    } else if kind.is_file() {
        let from = fs::File::open(src)?;
        // create_new: even a race can't make this write over an existing file.
        let to =
            fs::OpenOptions::new().write(true).create_new(true).mode(meta.permissions().mode() & 0o7777).open(dst)?;
        copy_contents(&from, &to, state, cancel, progress)?;
        to.set_modified(meta.modified()?)?;
    } else {
        done.skipped += 1;
    }
    Ok(())
}

/// Copies a file's bytes a chunk at a time, so a stop is noticed and the progress moves inside
/// a large file too. copy_file_range lets the kernel do it, and btrfs share the blocks instead;
/// across filesystems that can't, plain reads and writes take over.
fn copy_contents(
    from: &fs::File,
    to: &fs::File,
    state: &mut Progress,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(&Progress),
) -> io::Result<()> {
    use rustix::io::Errno;
    const CHUNK: usize = 8 << 20;
    let mut fast = true;
    let mut buffer = Vec::new();
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err(stopped());
        }
        let n = if fast {
            match rustix::fs::copy_file_range(from, None, to, None, CHUNK) {
                Ok(n) => n,
                Err(Errno::XDEV | Errno::INVAL | Errno::NOSYS | Errno::OPNOTSUPP | Errno::PERM) => {
                    fast = false;
                    continue;
                }
                Err(Errno::INTR) => continue,
                Err(e) => return Err(e.into()),
            }
        } else {
            buffer.resize(CHUNK, 0);
            let n = match (&mut &*from).read(&mut buffer) {
                Ok(n) => n,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(e),
            };
            (&mut &*to).write_all(&buffer[..n])?;
            n
        };
        if n == 0 {
            return Ok(());
        }
        state.done += n as u64;
        progress(state);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, SystemTime};

    fn now() -> Zoned {
        "2026-12-11T15:30:00-03:00[America/Sao_Paulo]".parse().unwrap()
    }

    fn run(mode: Mode, sources: &[PathBuf], dest: &Path, trash: &Trash) -> (Done, Option<io::Error>) {
        transfer(mode, sources, dest, trash, &now(), &AtomicBool::new(false), &mut |_| {})
    }

    #[test]
    fn names() {
        assert_eq!(check_name("ok.txt"), None);
        assert!(check_name("  ").is_some());
        assert!(check_name("a/b").is_some());
        assert!(check_name("..").is_some());
        assert_eq!(split_extension("foto.jpg"), ("foto", ".jpg"));
        assert_eq!(split_extension("backup.TAR.GZ"), ("backup", ".TAR.GZ"));
        assert_eq!(split_extension(".env"), (".env", ""));
        assert_eq!(split_extension("Makefile"), ("Makefile", ""));
    }

    #[test]
    fn pasted_text() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("relatório final.pdf");
        fs::write(&file, "").unwrap();
        let uri = crate::thumbnails::uri(&file);
        assert_eq!(parse_pasted(&format!("{uri}\r\n")), Some(vec![file.clone()]));
        assert_eq!(parse_pasted(&file.display().to_string()), Some(vec![file.clone()]));
        assert_eq!(parse_pasted("hello world"), None);
        assert_eq!(parse_pasted(&format!("{}\n/nope/missing", file.display())), None);
        assert_eq!(parse_pasted(""), None);
    }

    #[test]
    fn free_names_count_up() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(free_name(dir.path(), "a.txt"), dir.path().join("a.txt"));
        fs::write(dir.path().join("a.txt"), "").unwrap();
        fs::write(dir.path().join("a (2).txt"), "").unwrap();
        assert_eq!(free_name(dir.path(), "a.txt"), dir.path().join("a (3).txt"));
    }

    #[test]
    fn rename_never_replaces() {
        let dir = tempfile::tempdir().unwrap();
        let a = dir.path().join("a.txt");
        fs::write(&a, "a").unwrap();
        fs::write(dir.path().join("b.txt"), "b").unwrap();
        let err = rename(&a, "b.txt").unwrap_err();
        assert_eq!(err.to_string(), "Something with that name is already here");
        assert_eq!(fs::read_to_string(dir.path().join("b.txt")).unwrap(), "b");
        let renamed = rename(&a, "c.txt").unwrap();
        assert_eq!(fs::read_to_string(renamed).unwrap(), "a");
        assert!(rename(&dir.path().join("c.txt"), "x/y").is_err());
    }

    #[test]
    fn new_folders() {
        let dir = tempfile::tempdir().unwrap();
        let made = new_folder(dir.path(), "Nova pasta").unwrap();
        assert!(made.is_dir());
        assert!(new_folder(dir.path(), "Nova pasta").is_err());
    }

    #[test]
    fn copies_trees_with_links_modes_and_times() {
        let src_root = tempfile::tempdir().unwrap();
        let dest = tempfile::tempdir().unwrap();
        let trash = Trash::at(&src_root.path().join("Trash"));
        let project = src_root.path().join("projeto");
        fs::create_dir_all(project.join("bin")).unwrap();
        fs::write(project.join("bin/run.sh"), "#!/bin/sh\n").unwrap();
        fs::set_permissions(project.join("bin/run.sh"), fs::Permissions::from_mode(0o750)).unwrap();
        let old = SystemTime::UNIX_EPOCH + Duration::from_secs(1_600_000_000);
        fs::File::options().write(true).open(project.join("bin/run.sh")).unwrap().set_modified(old).unwrap();
        std::os::unix::fs::symlink("bin/run.sh", project.join("start")).unwrap();

        let (done, error) = run(Mode::Copy, std::slice::from_ref(&project), dest.path(), &trash);
        assert!(error.is_none());
        let copy = dest.path().join("projeto");
        assert_eq!(done.placed, [(project.clone(), copy.clone())]);
        let meta = fs::metadata(copy.join("bin/run.sh")).unwrap();
        assert_eq!(meta.permissions().mode() & 0o777, 0o750);
        assert_eq!(meta.modified().unwrap(), old);
        assert_eq!(fs::read_link(copy.join("start")).unwrap(), PathBuf::from("bin/run.sh"));
        assert!(project.exists(), "a copy leaves the original");

        // Pasting again next to it gets a new name instead of merging into the first copy.
        let (done, _) = run(Mode::Copy, &[project], dest.path(), &trash);
        assert_eq!(done.placed[0].1, dest.path().join("projeto (2)"));
    }

    #[test]
    fn moves_within_a_drive_and_refuses_loops() {
        let root = tempfile::tempdir().unwrap();
        let trash = Trash::at(&root.path().join("Trash"));
        let file = root.path().join("a.txt");
        let dir = root.path().join("pasta");
        fs::write(&file, "a").unwrap();
        fs::create_dir(&dir).unwrap();
        let (done, error) = run(Mode::Move, std::slice::from_ref(&file), &dir, &trash);
        assert!(error.is_none());
        assert!(!file.exists() && dir.join("a.txt").exists());
        assert!(done.trashed.is_empty());

        let (_, error) = run(Mode::Copy, std::slice::from_ref(&dir), &dir.join("inner"), &trash);
        assert!(error.is_some());
        // Moving something to the folder it's already in does nothing.
        let (done, error) = run(Mode::Move, &[dir.join("a.txt")], &dir, &trash);
        assert!(error.is_none() && done.placed.is_empty());
    }

    #[test]
    #[ignore = "needs a real rclone mount: scripts/fuse-check"]
    fn changes_files_in_a_fuse_mount() {
        let Some(mount) = std::env::var_os("TOCA_FUSE_DIR").map(PathBuf::from) else {
            panic!("TOCA_FUSE_DIR names the mount: run scripts/fuse-check");
        };
        let home = tempfile::tempdir().unwrap();
        let trash = Trash::at(&home.path().join("Trash"));

        let made = new_folder(&mount, "Fotos").unwrap();
        fs::write(made.join("praia.jpg"), "pixels").unwrap();
        assert!(new_folder(&mount, "Fotos").is_err(), "a second folder of the same name");
        let renamed = rename(&made, "Fotos de 2024").unwrap();
        assert!(renamed.join("praia.jpg").exists() && !made.exists());
        new_folder(&mount, "Outra").unwrap();
        assert_eq!(
            rename(&mount.join("Outra"), "Fotos de 2024").unwrap_err().to_string(),
            "Something with that name is already here"
        );

        let archive = new_folder(&mount, "Arquivo").unwrap();
        let (done, error) = run(Mode::Move, std::slice::from_ref(&renamed), &archive, &trash);
        assert!(error.is_none(), "{error:?}");
        assert_eq!(done.placed.len(), 1);
        assert_eq!(fs::read_to_string(archive.join("Fotos de 2024/praia.jpg")).unwrap(), "pixels");

        let local = home.path().join("notas.txt");
        fs::write(&local, "lembrar").unwrap();
        let (_, error) = run(Mode::Copy, std::slice::from_ref(&local), &archive, &trash);
        assert!(error.is_none(), "{error:?}");
        assert_eq!(fs::read_to_string(archive.join("notas.txt")).unwrap(), "lembrar");

        // An alias keeps nothing deleted: the trash says so rather than make one in the mount.
        let refused = Trash::for_path(&archive.join("notas.txt"), &trash).err().expect("no trash in an alias");
        assert!(refused.to_string().contains("Shift+Delete"), "{refused}");
        trash::delete_forever(&archive).unwrap();
        assert!(!archive.exists());
        assert!(
            fs::read_dir(&mount)
                .unwrap()
                .flatten()
                .all(|entry| !entry.file_name().to_string_lossy().starts_with(".Trash"))
        );
    }

    #[test]
    fn a_move_within_a_drive_has_nothing_to_count() {
        let root = tempfile::tempdir().unwrap();
        let trash = Trash::at(&root.path().join("Trash"));
        let folder = root.path().join("Fotos");
        fs::create_dir_all(folder.join("2024")).unwrap();
        fs::write(folder.join("2024/praia.jpg"), "pixels").unwrap();
        let dest = root.path().join("Arquivo");
        fs::create_dir(&dest).unwrap();
        let mut totals = Vec::new();
        let (done, error) = transfer(
            Mode::Move,
            std::slice::from_ref(&folder),
            &dest,
            &trash,
            &now(),
            &AtomicBool::new(false),
            &mut |p| totals.push(p.total),
        );
        assert!(error.is_none(), "{error:?}");
        assert_eq!(done.placed.len(), 1);
        assert!(dest.join("Fotos/2024/praia.jpg").exists());
        assert_eq!(totals, vec![0]);
    }

    #[test]
    fn moves_across_drives_trash_the_original() {
        // /dev/shm and the temp folder are separate mounts where both exist.
        let Ok(other) = tempfile::tempdir_in("/dev/shm") else {
            return;
        };
        let here = tempfile::tempdir().unwrap();
        if fs::metadata(other.path()).unwrap().dev() == fs::metadata(here.path()).unwrap().dev() {
            return;
        }
        let trash = Trash::at(&here.path().join("Trash"));
        let file = here.path().join("foto.jpg");
        fs::write(&file, "pixels").unwrap();
        let (done, error) = run(Mode::Move, std::slice::from_ref(&file), other.path(), &trash);
        assert!(error.is_none(), "{error:?}");
        assert_eq!(fs::read_to_string(other.path().join("foto.jpg")).unwrap(), "pixels");
        assert!(!file.exists());
        assert_eq!(done.trashed.len(), 1);
        assert_eq!(fs::read_to_string(&done.trashed[0].in_trash).unwrap(), "pixels");
    }

    #[test]
    fn a_stop_halfway_trashes_the_unfinished_copy() {
        let root = tempfile::tempdir().unwrap();
        let trash = Trash::at(&root.path().join("Trash"));
        let project = root.path().join("projeto");
        fs::create_dir(&project).unwrap();
        for name in ["a", "b", "c"] {
            fs::write(project.join(name), name).unwrap();
        }
        let dest = root.path().join("d");
        fs::create_dir(&dest).unwrap();
        let cancel = AtomicBool::new(false);
        // Stop once the first file is in.
        let (done, error) =
            transfer(Mode::Copy, std::slice::from_ref(&project), &dest, &trash, &now(), &cancel, &mut |p| {
                if p.done > 0 {
                    cancel.store(true, Ordering::Relaxed);
                }
            });
        assert_eq!(error.unwrap().kind(), io::ErrorKind::Interrupted);
        assert!(done.placed.is_empty());
        assert!(!dest.join("projeto").exists(), "no half folder is left in the destination");
        let Some(Partial::Trashed(partial)) = done.partial else { panic!("the partial copy wasn't trashed") };
        assert!(partial.in_trash.is_dir());
        assert!(project.join("c").exists(), "the original is untouched");
    }

    #[test]
    fn large_files_report_progress_as_they_go() {
        let root = tempfile::tempdir().unwrap();
        let trash = Trash::at(&root.path().join("Trash"));
        let file = root.path().join("big.bin");
        fs::write(&file, vec![7u8; 20 << 20]).unwrap();
        let dest = root.path().join("d");
        fs::create_dir(&dest).unwrap();
        let mut steps = 0;
        let (_, error) =
            transfer(Mode::Copy, &[file], &dest, &trash, &now(), &AtomicBool::new(false), &mut |_| steps += 1);
        assert!(error.is_none());
        assert!(steps >= 3, "only {steps} progress updates for 20 MB");
        assert_eq!(fs::metadata(dest.join("big.bin")).unwrap().len(), 20 << 20);
    }

    #[test]
    fn undo_takes_each_change_back() {
        let root = tempfile::tempdir().unwrap();
        let home = Trash::at(&root.path().join("Trash"));
        let work = root.path().join("w");
        fs::create_dir(&work).unwrap();
        let file = work.join("a.txt");
        fs::write(&file, "a").unwrap();

        let renamed = rename(&file, "b.txt").unwrap();
        Undo::Renamed { from: file.clone(), to: renamed }.run(&home, &now()).unwrap();
        assert!(file.exists());

        let trashed = Trash::for_path(&file, &home).unwrap().put(&file, &now()).unwrap();
        let undo = Undo::Trashed(vec![trashed]);
        assert_eq!(undo.describe(), "Restored a.txt");
        undo.run(&home, &now()).unwrap();
        assert_eq!(fs::read_to_string(&file).unwrap(), "a");

        let folder = new_folder(&work, "nova").unwrap();
        Undo::Created(folder.clone()).run(&home, &now()).unwrap();
        assert!(!folder.exists());

        let extracted = [new_folder(&work, "export").unwrap(), work.join("photo.png")];
        fs::write(&extracted[1], "png").unwrap();
        let undo = Undo::Extracted(extracted.to_vec());
        assert_eq!(undo.describe(), "Moved 2 items to the trash");
        undo.run(&home, &now()).unwrap();
        assert!(extracted.iter().all(|path| !path.exists()));

        let dest = work.join("dest");
        fs::create_dir(&dest).unwrap();
        let (done, _) = run(Mode::Copy, std::slice::from_ref(&file), &dest, &home);
        Undo::Transferred { mode: Mode::Copy, done }.run(&home, &now()).unwrap();
        assert!(!dest.join("a.txt").exists() && file.exists());

        let (done, _) = run(Mode::Move, std::slice::from_ref(&file), &dest, &home);
        assert!(!file.exists());
        Undo::Transferred { mode: Mode::Move, done }.run(&home, &now()).unwrap();
        assert_eq!(fs::read_to_string(&file).unwrap(), "a");
        assert!(!dest.join("a.txt").exists());
    }

    #[test]
    fn cancel_stops_before_starting() {
        let root = tempfile::tempdir().unwrap();
        let trash = Trash::at(&root.path().join("Trash"));
        let file = root.path().join("a.txt");
        fs::write(&file, "a").unwrap();
        let dest = root.path().join("d");
        fs::create_dir(&dest).unwrap();
        let (done, error) = transfer(Mode::Copy, &[file], &dest, &trash, &now(), &AtomicBool::new(true), &mut |_| {});
        assert!(done.placed.is_empty());
        assert_eq!(error.unwrap().kind(), io::ErrorKind::Interrupted);
    }

    #[test]
    fn uris_carry_any_name() {
        use std::os::unix::ffi::OsStrExt;
        let path = Path::new("/home/u/Meus Documentos/ação #1?.txt");
        let uri = file_uri(path);
        assert_eq!(uri, "file:///home/u/Meus%20Documentos/a%C3%A7%C3%A3o%20%231%3F.txt");
        assert_eq!(percent_decode(uri.strip_prefix("file://").unwrap()).unwrap(), path);
        let latin1 = Path::new(std::ffi::OsStr::from_bytes(b"/tmp/caf\xe9"));
        assert_eq!(file_uri(latin1), "file:///tmp/caf%E9");
        assert_eq!(percent_decode("/tmp/caf%E9").unwrap(), latin1);
    }
}
