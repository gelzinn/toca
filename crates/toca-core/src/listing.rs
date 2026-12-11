//! Reading one folder and putting its entries in order.

use std::{
    cmp::Ordering,
    fs, io,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    time::SystemTime,
};

use crate::natural::natural_cmp;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Dir,
    File,
    /// A socket, a device, a FIFO, or a symlink whose target is gone.
    Other,
}

#[derive(Clone, Debug)]
pub struct Entry {
    /// What the list shows. A name that isn't UTF-8 shows with replacement characters, while
    /// `path` keeps the exact bytes, so opening or renaming it still reaches the right file.
    pub name: String,
    pub path: PathBuf,
    pub kind: Kind,
    pub size: u64,
    pub modified: Option<SystemTime>,
    pub hidden: bool,
    pub symlink: bool,
    pub executable: bool,
}

impl Entry {
    pub fn is_dir(&self) -> bool {
        self.kind == Kind::Dir
    }

    /// The extension in lowercase, for icons and the type sort. Dotfiles like `.bashrc` have
    /// none: the dot marks them hidden, it doesn't start an extension.
    pub fn extension(&self) -> Option<String> {
        let stem_start = usize::from(self.name.starts_with('.'));
        let name = &self.name[stem_start..];
        let dot = name.rfind('.')?;
        let ext = &name[dot + 1..];
        (dot > 0 && !ext.is_empty()).then(|| ext.to_lowercase())
    }

    fn from_dir_entry(dirent: &fs::DirEntry) -> io::Result<Self> {
        let symlink = dirent.file_type()?.is_symlink();
        let metadata = if symlink { None } else { Some(dirent.metadata()?) };
        Self::build(dirent.path(), symlink, metadata)
    }

    /// The entry for one path, for results that don't come from reading a whole folder.
    pub fn from_path(path: &Path) -> io::Result<Self> {
        let symlink = fs::symlink_metadata(path)?.file_type().is_symlink();
        Self::build(path.to_path_buf(), symlink, None)
    }

    fn build(path: PathBuf, symlink: bool, metadata: Option<fs::Metadata>) -> io::Result<Self> {
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| path.display().to_string());
        // A symlink shows what it points to: a link to a folder opens like a folder. A broken
        // link falls back to the link itself, so it still lists and can be deleted.
        let metadata = match metadata {
            Some(metadata) => metadata,
            None => fs::metadata(&path).or_else(|_| fs::symlink_metadata(&path))?,
        };
        let kind = if metadata.is_dir() {
            Kind::Dir
        } else if metadata.is_file() {
            Kind::File
        } else {
            Kind::Other
        };
        Ok(Self {
            hidden: name.starts_with('.'),
            name,
            path,
            kind,
            size: metadata.len(),
            modified: metadata.modified().ok(),
            symlink,
            executable: kind == Kind::File && metadata.permissions().mode() & 0o111 != 0,
        })
    }
}

/// Reads every entry of `dir`. An entry that vanishes or can't be read while the folder is
/// being read is left out rather than failing the whole folder.
pub fn read_dir(dir: &Path) -> io::Result<Vec<Entry>> {
    let mut entries = Vec::new();
    for dirent in fs::read_dir(dir)? {
        let Ok(dirent) = dirent else { continue };
        if let Ok(entry) = Entry::from_dir_entry(&dirent) {
            entries.push(entry);
        }
    }
    Ok(entries)
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SortKey {
    #[default]
    Name,
    Size,
    Modified,
    Type,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Sort {
    pub key: SortKey,
    pub descending: bool,
}

/// Folders always come first, whatever the key and direction: flipping the order of files
/// shouldn't send the folders to the bottom of a long list.
pub fn sort_entries(entries: &mut [Entry], sort: Sort) {
    entries.sort_by(|a, b| {
        b.is_dir().cmp(&a.is_dir()).then_with(|| {
            let order = match sort.key {
                SortKey::Name => Ordering::Equal,
                SortKey::Size => a.size.cmp(&b.size),
                SortKey::Modified => a.modified.cmp(&b.modified),
                SortKey::Type => a.extension().cmp(&b.extension()),
            }
            .then_with(|| natural_cmp(&a.name, &b.name));
            if sort.descending { order.reverse() } else { order }
        })
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    fn names(entries: &[Entry]) -> Vec<&str> {
        entries.iter().map(|e| e.name.as_str()).collect()
    }

    #[test]
    fn reads_kinds_sizes_and_hidden() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir(dir.path().join("src")).unwrap();
        fs::write(dir.path().join("a.txt"), "hello").unwrap();
        fs::write(dir.path().join(".env"), "").unwrap();
        symlink(dir.path().join("src"), dir.path().join("link")).unwrap();
        symlink(dir.path().join("gone"), dir.path().join("broken")).unwrap();

        let mut entries = read_dir(dir.path()).unwrap();
        sort_entries(&mut entries, Sort::default());

        assert_eq!(names(&entries), ["link", "src", ".env", "a.txt", "broken"]);
        let by = |n: &str| entries.iter().find(|e| e.name == n).unwrap();
        assert!(by("link").is_dir() && by("link").symlink);
        assert_eq!(by("a.txt").size, 5);
        assert!(by(".env").hidden);
        assert_eq!(by("broken").kind, Kind::Other);
    }

    #[test]
    fn folders_stay_first_when_descending() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir(dir.path().join("b")).unwrap();
        fs::write(dir.path().join("small"), "1").unwrap();
        fs::write(dir.path().join("big"), "1234567").unwrap();
        let mut entries = read_dir(dir.path()).unwrap();
        sort_entries(&mut entries, Sort { key: SortKey::Size, descending: true });
        assert_eq!(names(&entries), ["b", "big", "small"]);
    }

    #[test]
    fn extensions() {
        let entry = |name: &str| Entry {
            name: name.into(),
            path: name.into(),
            kind: Kind::File,
            size: 0,
            modified: None,
            hidden: false,
            symlink: false,
            executable: false,
        };
        assert_eq!(entry("Photo.JPG").extension().as_deref(), Some("jpg"));
        assert_eq!(entry(".bashrc").extension(), None);
        assert_eq!(entry(".config.toml").extension().as_deref(), Some("toml"));
        assert_eq!(entry("Makefile").extension(), None);
        assert_eq!(entry("trailing.").extension(), None);
    }

    #[test]
    fn executable_bit() {
        let dir = tempfile::tempdir().unwrap();
        let script = dir.path().join("run.sh");
        fs::write(&script, "#!/bin/sh").unwrap();
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
        let entries = read_dir(dir.path()).unwrap();
        assert!(entries[0].executable);
    }
}
