//! Making, renaming, copying and moving files. Nothing here overwrites or deletes: a name that
//! is taken gets a new one, and what a move leaves behind on another drive goes to the trash.

use std::{
    fs, io,
    os::unix::fs::{OpenOptionsExt, PermissionsExt},
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
};

use jiff::Zoned;

use crate::trash::{Trash, Trashed};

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
        _ => e,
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
        _ => e,
    })?;
    Ok(target)
}

/// A rename that fails rather than replace what's at `to`, atomically where the filesystem
/// can; one that can't (some FUSE and network ones) gets a check first instead.
fn rename_no_replace(from: &Path, to: &Path) -> io::Result<()> {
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Copy,
    Move,
}

#[derive(Clone, Debug, Default)]
pub struct Progress {
    pub done: u64,
    pub total: u64,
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
    let mut state = Progress { done: 0, total: sources.iter().map(|s| tree_size(s)).sum() };
    progress(&state);
    for source in sources {
        if cancel.load(Ordering::Relaxed) {
            return (done, Some(io::Error::new(io::ErrorKind::Interrupted, "Stopped")));
        }
        let Some(name) = source.file_name().map(|n| n.to_string_lossy().into_owned()) else { continue };
        if dest.starts_with(source) {
            return (done, Some(invalid("A folder can't go inside itself")));
        }
        if mode == Mode::Move && source.parent() == Some(dest) {
            continue;
        }
        let target = free_name(dest, &name);
        let result = match mode {
            Mode::Copy => copy_tree(source, &target, &mut state, &mut done, cancel, progress),
            Mode::Move => match rename_no_replace(source, &target) {
                Ok(()) => {
                    state.done += tree_size(&target);
                    progress(&state);
                    Ok(())
                }
                Err(e) if e.kind() == io::ErrorKind::CrossesDevices => {
                    copy_tree(source, &target, &mut state, &mut done, cancel, progress).and_then(|()| {
                        let trash = Trash::for_path(source, home_trash)?;
                        done.trashed.push(trash.put(source, now)?);
                        Ok(())
                    })
                }
                Err(e) => Err(e),
            },
        };
        match result {
            Ok(()) => done.placed.push((source.clone(), target)),
            Err(e) => return (done, Some(e)),
        }
    }
    (done, None)
}

/// Bytes of the files under `path`, not following links.
fn tree_size(path: &Path) -> u64 {
    let Ok(meta) = fs::symlink_metadata(path) else { return 0 };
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
    } else if kind.is_file() {
        let mut from = fs::File::open(src)?;
        // create_new: even a race can't make this write over an existing file.
        let mut to = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(meta.permissions().mode() & 0o7777)
            .open(dst)?;
        // Between files, io::copy is copy_file_range, which btrfs turns into a reflink.
        io::copy(&mut from, &mut to)?;
        to.set_modified(meta.modified()?)?;
        state.done += meta.len();
        progress(state);
    } else {
        done.skipped += 1;
    }
    Ok(())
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
    fn moves_across_drives_trash_the_original() {
        // /dev/shm and the temp folder are separate mounts where both exist.
        let Ok(other) = tempfile::tempdir_in("/dev/shm") else { return };
        let here = tempfile::tempdir().unwrap();
        use std::os::unix::fs::MetadataExt;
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
    fn cancel_stops_before_starting() {
        let root = tempfile::tempdir().unwrap();
        let trash = Trash::at(&root.path().join("Trash"));
        let file = root.path().join("a.txt");
        fs::write(&file, "a").unwrap();
        let dest = root.path().join("d");
        fs::create_dir(&dest).unwrap();
        let (done, error) =
            transfer(Mode::Copy, &[file], &dest, &trash, &now(), &AtomicBool::new(true), &mut |_| {});
        assert!(done.placed.is_empty());
        assert_eq!(error.unwrap().kind(), io::ErrorKind::Interrupted);
    }
}
