//! The freedesktop trash, the one file managers share: what toca deletes can be restored from
//! any of them, and nothing is ever deleted for good.

use std::{
    fs,
    io::{self, Write},
    os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt},
    path::{Path, PathBuf},
};

use jiff::Zoned;

/// One trash can: `files` holds what was deleted, `info` a note of where each came from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Trash {
    pub files: PathBuf,
    pub info: PathBuf,
    /// The top of the drive, for a trash kept there: its notes give paths from it, so the
    /// drive's trash still makes sense when the drive is mounted somewhere else.
    pub top: Option<PathBuf>,
}

/// Something put in the trash, with what's needed to take it back out.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Trashed {
    pub original: PathBuf,
    pub in_trash: PathBuf,
    pub info: PathBuf,
}

impl Trash {
    /// The trash in `dir`, as `$XDG_DATA_HOME/Trash` and the per-drive trashes are laid out.
    pub fn at(dir: &Path) -> Self {
        Self { files: dir.join("files"), info: dir.join("info"), top: None }
    }

    /// The user's own trash, in their data folder.
    pub fn home() -> Self {
        let data = std::env::var_os("XDG_DATA_HOME")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .unwrap_or_else(|| crate::places::home().join(".local/share"));
        Self::at(&data.join("Trash"))
    }

    /// The trash `path` goes to: the user's own when it's on the same drive, so trashing is a
    /// rename; otherwise one at the top of the file's own drive, as the spec has it, so a file
    /// on a USB stick isn't copied onto the system drive to be deleted.
    pub fn for_path(path: &Path, home: &Trash) -> io::Result<Self> {
        let device = fs::symlink_metadata(path)?.dev();
        home.create()?;
        if fs::metadata(&home.files)?.dev() == device {
            return Ok(home.clone());
        }
        let top = mount_top(path, device);
        let uid = rustix::process::getuid().as_raw();
        // An admin-made shared `.Trash` with the sticky bit, if the drive has one; never a
        // symlink, which could point the deleted files anywhere.
        let shared = top.join(".Trash");
        if let Ok(meta) = fs::symlink_metadata(&shared)
            && meta.is_dir()
            && meta.permissions().mode() & 0o1000 != 0
        {
            let trash = Self { top: Some(top.clone()), ..Self::at(&shared.join(uid.to_string())) };
            if trash.create().is_ok() {
                return Ok(trash);
            }
        }
        let trash = Self { top: Some(top.clone()), ..Self::at(&top.join(format!(".Trash-{uid}"))) };
        trash.create()?;
        Ok(trash)
    }

    fn create(&self) -> io::Result<()> {
        let mut builder = fs::DirBuilder::new();
        builder.recursive(true).mode(0o700);
        builder.create(&self.files)?;
        builder.create(&self.info)
    }

    /// Moves `path` into this trash. The note is written first, claiming the name, and removed
    /// again if the move fails, so the trash never lists something it doesn't hold.
    pub fn put(&self, path: &Path, now: &Zoned) -> io::Result<Trashed> {
        let original = std::path::absolute(path)?;
        let name = original
            .file_name()
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "nothing to trash at the root"))?
            .to_string_lossy()
            .into_owned();
        let shown = match &self.top {
            Some(top) => original.strip_prefix(top).unwrap_or(&original),
            None => &original,
        };
        let note =
            format!("[Trash Info]\nPath={}\nDeletionDate={}\n", escape(shown), now.strftime("%Y-%m-%dT%H:%M:%S"));
        for n in 1.. {
            let candidate = if n == 1 { name.clone() } else { format!("{name}.{n}") };
            let info = self.info.join(format!("{candidate}.trashinfo"));
            let file = fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&info);
            let mut file = match file {
                Ok(file) => file,
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e),
            };
            let in_trash = self.files.join(&candidate);
            let moved = file.write_all(note.as_bytes()).and_then(|_| {
                if in_trash.symlink_metadata().is_ok() {
                    return Err(io::Error::from(io::ErrorKind::AlreadyExists));
                }
                fs::rename(&original, &in_trash)
            });
            match moved {
                Ok(()) => {
                    return Ok(Trashed { original, in_trash, info });
                }
                Err(e) => {
                    let _ = fs::remove_file(&info);
                    if e.kind() == io::ErrorKind::AlreadyExists {
                        continue;
                    }
                    return Err(e);
                }
            }
        }
        unreachable!("the loop only ends by returning")
    }
}

/// Puts `trashed` back where it was, unless something has taken its place meanwhile.
pub fn restore(trashed: &Trashed) -> io::Result<()> {
    if trashed.original.symlink_metadata().is_ok() {
        return Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            format!("{} exists again", trashed.original.display()),
        ));
    }
    if let Some(parent) = trashed.original.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::rename(&trashed.in_trash, &trashed.original)?;
    let _ = fs::remove_file(&trashed.info);
    Ok(())
}

/// The folder at the top of the drive `path` is on: the highest ancestor still on `device`.
fn mount_top(path: &Path, device: u64) -> PathBuf {
    let mut top = path.to_path_buf();
    for dir in path.ancestors().skip(1) {
        match fs::metadata(dir) {
            Ok(meta) if meta.dev() == device => top = dir.to_path_buf(),
            _ => break,
        }
    }
    top
}

/// Whether `path` is inside a trash can, where deleting again would only nest the trash.
pub fn is_in_trash(path: &Path) -> bool {
    path.ancestors().any(|dir| {
        dir.file_name().is_some_and(|n| n == "files")
            && dir.parent().and_then(Path::file_name).is_some_and(|n| {
                let n = n.to_string_lossy();
                n == "Trash"
                    || n.starts_with(".Trash-")
                    || dir.parent().and_then(Path::parent).and_then(Path::file_name).is_some_and(|p| p == ".Trash")
            })
    })
}

/// The path as the trash's notes write it: escaped like a URI, without the scheme.
fn escape(path: &Path) -> String {
    crate::thumbnails::uri(path).trim_start_matches("file://").to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn now() -> Zoned {
        "2026-12-11T15:30:00-03:00[America/Sao_Paulo]".parse().unwrap()
    }

    #[test]
    fn trashes_and_restores() {
        let home = tempfile::tempdir().unwrap();
        let work = tempfile::tempdir().unwrap();
        let trash = Trash::at(&home.path().join("Trash"));
        trash.create().unwrap();
        let file = work.path().join("relatório final.txt");
        fs::write(&file, "conteúdo").unwrap();

        let trashed = trash.put(&file, &now()).unwrap();
        assert!(!file.exists());
        assert_eq!(fs::read_to_string(&trashed.in_trash).unwrap(), "conteúdo");
        let note = fs::read_to_string(&trashed.info).unwrap();
        assert!(note.starts_with("[Trash Info]\n"));
        assert!(note.contains("relat%C3%B3rio%20final.txt\n"));
        assert!(note.contains("DeletionDate=2026-12-11T15:30:00\n"));

        restore(&trashed).unwrap();
        assert_eq!(fs::read_to_string(&file).unwrap(), "conteúdo");
        assert!(!trashed.info.exists() && !trashed.in_trash.exists());
    }

    #[test]
    fn same_names_dont_collide() {
        let home = tempfile::tempdir().unwrap();
        let work = tempfile::tempdir().unwrap();
        let trash = Trash::at(&home.path().join("Trash"));
        trash.create().unwrap();
        let mut trashed = Vec::new();
        for content in ["first", "second"] {
            let file = work.path().join("notes.txt");
            fs::write(&file, content).unwrap();
            trashed.push(trash.put(&file, &now()).unwrap());
        }
        assert_eq!(trashed[0].in_trash.file_name().unwrap(), "notes.txt");
        assert_eq!(trashed[1].in_trash.file_name().unwrap(), "notes.txt.2");
        assert_eq!(fs::read_to_string(&trashed[1].in_trash).unwrap(), "second");
    }

    #[test]
    fn folders_go_whole() {
        let home = tempfile::tempdir().unwrap();
        let work = tempfile::tempdir().unwrap();
        let trash = Trash::at(&home.path().join("Trash"));
        trash.create().unwrap();
        let dir = work.path().join("projeto");
        fs::create_dir_all(dir.join("src")).unwrap();
        fs::write(dir.join("src/main.rs"), "fn main() {}").unwrap();
        let trashed = trash.put(&dir, &now()).unwrap();
        assert!(trashed.in_trash.join("src/main.rs").exists());
    }

    #[test]
    fn restore_refuses_to_overwrite() {
        let home = tempfile::tempdir().unwrap();
        let work = tempfile::tempdir().unwrap();
        let trash = Trash::at(&home.path().join("Trash"));
        trash.create().unwrap();
        let file = work.path().join("a.txt");
        fs::write(&file, "old").unwrap();
        let trashed = trash.put(&file, &now()).unwrap();
        fs::write(&file, "new").unwrap();
        assert!(restore(&trashed).is_err());
        assert_eq!(fs::read_to_string(&file).unwrap(), "new");
        assert!(trashed.in_trash.exists());
    }

    #[test]
    fn drive_trashes_note_paths_from_the_top() {
        let top = tempfile::tempdir().unwrap();
        let trash = Trash { top: Some(top.path().to_path_buf()), ..Trash::at(&top.path().join(".Trash-1000")) };
        trash.create().unwrap();
        fs::create_dir(top.path().join("fotos")).unwrap();
        let file = top.path().join("fotos/praia.jpg");
        fs::write(&file, "").unwrap();
        let trashed = trash.put(&file, &now()).unwrap();
        assert!(fs::read_to_string(&trashed.info).unwrap().contains("\nPath=fotos/praia.jpg\n"));
        assert_eq!(trashed.original, file);
    }

    #[test]
    fn knows_trash_folders() {
        assert!(is_in_trash(Path::new("/home/u/.local/share/Trash/files/a.txt")));
        assert!(is_in_trash(Path::new("/run/media/u/HD/.Trash-1000/files")));
        assert!(is_in_trash(Path::new("/mnt/x/.Trash/1000/files/b")));
        assert!(!is_in_trash(Path::new("/home/u/files/a.txt")));
        assert!(!is_in_trash(Path::new("/home/u/.local/share/Trash")));
    }

    #[test]
    fn same_drive_uses_the_home_trash() {
        let base = tempfile::tempdir().unwrap();
        let home = Trash::at(&base.path().join("Trash"));
        let file = base.path().join("x");
        fs::write(&file, "").unwrap();
        assert_eq!(Trash::for_path(&file, &home).unwrap(), home);
    }
}
