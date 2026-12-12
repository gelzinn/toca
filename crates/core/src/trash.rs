//! The freedesktop trash, the one file managers share: what toca deletes can be restored from
//! any of them. Only [`delete_forever`], which the window asks about first, deletes for good.
//! In a cloud account the service's own trash takes what's deleted instead, as a trash folder
//! there would be one more folder in the account.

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
    /// For a cloud account, its name in the sidebar ("Google Drive"): what's deleted through
    /// its mount goes to the service's trash, and is restored from there.
    pub service: Option<String>,
}

/// Something put in the trash, with what's needed to take it back out.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Trashed {
    pub original: PathBuf,
    pub in_trash: PathBuf,
    pub info: PathBuf,
    /// The cloud account whose own trash it went to, which toca can't take it back out of.
    pub service: Option<String>,
}

impl Trash {
    /// The trash in `dir`, as `$XDG_DATA_HOME/Trash` and the per-drive trashes are laid out.
    pub fn at(dir: &Path) -> Self {
        Self { files: dir.join("files"), info: dir.join("info"), top: None, service: None }
    }

    /// A cloud account's own trash, the service's: `service` is the account's name.
    pub fn of_service(service: String) -> Self {
        Self { files: PathBuf::new(), info: PathBuf::new(), top: None, service: Some(service) }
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
    ///
    /// In a cloud account, it's the service's own trash, when the account keeps what's deleted;
    /// one that doesn't is refused, as the file would be gone for good.
    pub fn for_path(path: &Path, home: &Trash) -> io::Result<Self> {
        if let Some((name, point)) = crate::cloud::holding(path) {
            let service = point.file_name().map_or(name.clone(), |n| n.to_string_lossy().into_owned());
            if !crate::cloud::keeps_deleted_from(&name) {
                let why = format!("{service} doesn't keep what's deleted; Shift+Delete deletes it for good");
                return Err(io::Error::new(io::ErrorKind::Unsupported, why));
            }
            return Ok(Self::of_service(service));
        }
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
        if let Some(service) = &self.service {
            // Deleted through the mount, rclone has the service put it in its trash.
            delete_forever(&original)?;
            let service = Some(service.clone());
            return Ok(Trashed { original, in_trash: PathBuf::new(), info: PathBuf::new(), service });
        }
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
                    return Ok(Trashed { original, in_trash, info, service: None });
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
    if let Some(service) = &trashed.service {
        let name = trashed.original.file_name().unwrap_or_default().to_string_lossy();
        let why = format!("{name} is in {service}'s trash: restore it from there");
        return Err(io::Error::new(io::ErrorKind::Unsupported, why));
    }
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

/// Deletes `path` for good, a folder with all it holds. A link is removed, not what it points
/// to. Something straight in a trash takes its note of where it came from with it, so the trash
/// doesn't list what it no longer holds.
pub fn delete_forever(path: &Path) -> io::Result<()> {
    let metadata = fs::symlink_metadata(path)?;
    let removed = if metadata.is_dir() { fs::remove_dir_all(path) } else { fs::remove_file(path) };
    removed.map_err(|e| crate::cloud::explained(path, e))?;
    if let (Some(files), Some(name)) = (path.parent(), path.file_name())
        && files.file_name().is_some_and(|n| n == "files")
        && is_in_trash(path)
        && let Some(can) = files.parent()
    {
        let mut note = name.to_os_string();
        note.push(".trashinfo");
        match fs::remove_file(can.join("info").join(note)) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
            _ => {}
        }
    }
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
    fn leaves_a_cloud_accounts_deleted_files_to_its_own_trash() {
        let work = tempfile::tempdir().unwrap();
        let folder = work.path().join("Contratos");
        fs::create_dir_all(&folder).unwrap();
        fs::write(folder.join("lista.txt"), "itens").unwrap();
        let trash = Trash::of_service("Google Drive".into());

        let trashed = trash.put(&folder, &now()).unwrap();
        // Gone from the mount, which has the service keep it, and no trash folder made there.
        assert!(!folder.exists());
        assert_eq!(fs::read_dir(work.path()).unwrap().count(), 0);
        assert_eq!(trashed.service.as_deref(), Some("Google Drive"));
        let refused = restore(&trashed).unwrap_err();
        assert!(refused.to_string().contains("Google Drive's trash"));
    }

    #[test]
    fn deletes_forever_with_the_note() {
        let home = tempfile::tempdir().unwrap();
        let work = tempfile::tempdir().unwrap();
        let trash = Trash::at(&home.path().join("Trash"));
        trash.create().unwrap();
        fs::create_dir_all(work.path().join("pasta/dentro")).unwrap();
        fs::write(work.path().join("pasta/dentro/a.txt"), "a").unwrap();
        fs::write(work.path().join("b.txt"), "b").unwrap();
        let folder = trash.put(&work.path().join("pasta"), &now()).unwrap();
        let file = trash.put(&work.path().join("b.txt"), &now()).unwrap();

        // Inside a folder in the trash: only that file goes, and the folder's note stays.
        delete_forever(&folder.in_trash.join("dentro/a.txt")).unwrap();
        assert!(folder.in_trash.join("dentro").exists() && folder.info.exists());
        delete_forever(&folder.in_trash).unwrap();
        assert!(!folder.in_trash.exists() && !folder.info.exists());
        delete_forever(&file.in_trash).unwrap();
        assert!(!file.info.exists());

        // Outside a trash, a link goes and what it points to stays.
        let target = work.path().join("kept.txt");
        fs::write(&target, "kept").unwrap();
        std::os::unix::fs::symlink(&target, work.path().join("link")).unwrap();
        delete_forever(&work.path().join("link")).unwrap();
        assert!(target.exists());
        delete_forever(&target).unwrap();
        assert!(!target.exists());
        assert!(delete_forever(&target).is_err(), "gone already");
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
