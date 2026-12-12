//! What the properties sheet says about a file or folder: what the filesystem knows of it, and
//! for a folder, what it holds right inside.

use std::{
    fs, io,
    os::unix::fs::{MetadataExt, PermissionsExt},
    path::{Path, PathBuf},
    time::SystemTime,
};

#[derive(Clone, Debug)]
pub struct Facts {
    /// A file's bytes. A folder's own is nothing: what it holds is counted apart.
    pub size: u64,
    pub modified: Option<SystemTime>,
    pub created: Option<SystemTime>,
    pub accessed: Option<SystemTime>,
    pub mode: u32,
    pub owner: String,
    pub group: String,
    /// Where a link points, as written in it.
    pub link: Option<PathBuf>,
    /// For a folder whose entries can be read, what's right inside it.
    pub inside: Option<Inside>,
}

/// What a folder holds right inside it, not counting what's in the folders there.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Inside {
    pub folders: usize,
    pub files: usize,
}

/// Reads what's known about `path`. A link shows what it points to, or itself when that's gone.
pub fn facts(path: &Path) -> io::Result<Facts> {
    let link = fs::read_link(path).ok();
    let metadata = fs::metadata(path).or_else(|_| fs::symlink_metadata(path))?;
    let inside = if metadata.is_dir() { inside(path).ok() } else { None };
    Ok(Facts {
        size: if metadata.is_dir() { 0 } else { metadata.len() },
        modified: metadata.modified().ok(),
        created: metadata.created().ok(),
        accessed: metadata.accessed().ok(),
        mode: metadata.permissions().mode(),
        owner: name_in("/etc/passwd", metadata.uid()),
        group: name_in("/etc/group", metadata.gid()),
        link,
        inside,
    })
}

fn inside(dir: &Path) -> io::Result<Inside> {
    let mut inside = Inside::default();
    for entry in fs::read_dir(dir)? {
        let Ok(entry) = entry else { continue };
        // A link to a folder opens like a folder, so it counts as one.
        let folder = entry.file_type().is_ok_and(|kind| kind.is_dir() || (kind.is_symlink() && entry.path().is_dir()));
        if folder {
            inside.folders += 1;
        } else {
            inside.files += 1;
        }
    }
    Ok(inside)
}

/// The name for a user or group id from `/etc/passwd` or `/etc/group`, or the number where
/// the file doesn't have it, as for an id from another system.
fn name_in(file: &str, id: u32) -> String {
    fs::read_to_string(file)
        .ok()
        .and_then(|text| lookup(&text, id).map(str::to_string))
        .unwrap_or_else(|| id.to_string())
}

/// Finds `id` in lines of `name:password:id:…`, as both files have them.
fn lookup(text: &str, id: u32) -> Option<&str> {
    text.lines().find_map(|line| {
        let mut fields = line.split(':');
        let name = fields.next()?;
        let found = fields.nth(1)?.parse::<u32>().ok()?;
        (found == id && !name.is_empty()).then_some(name)
    })
}

/// The permissions as `ls -l` shows them, for the owner, the group and everyone else, with
/// the octal after: `rwxr-xr-x (755)`.
pub fn permissions(mode: u32) -> String {
    let bit = |mask: u32, letter: char| if mode & mask != 0 { letter } else { '-' };
    // The special bits take the place of the execute letter, in capitals when it isn't set.
    let special = |special: u32, exec: u32, on: char| match (mode & special != 0, mode & exec != 0) {
        (true, true) => on,
        (true, false) => on.to_ascii_uppercase(),
        (false, true) => 'x',
        (false, false) => '-',
    };
    let letters: String = [
        bit(0o400, 'r'),
        bit(0o200, 'w'),
        special(0o4000, 0o100, 's'),
        bit(0o040, 'r'),
        bit(0o020, 'w'),
        special(0o2000, 0o010, 's'),
        bit(0o004, 'r'),
        bit(0o002, 'w'),
        special(0o1000, 0o001, 't'),
    ]
    .into_iter()
    .collect();
    format!("{letters} ({:o})", mode & 0o7777)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    #[test]
    fn reads_permissions_as_ls_does() {
        assert_eq!(permissions(0o100644), "rw-r--r-- (644)");
        assert_eq!(permissions(0o40755), "rwxr-xr-x (755)");
        assert_eq!(permissions(0o4755), "rwsr-xr-x (4755)");
        assert_eq!(permissions(0o2644), "rw-r-Sr-- (2644)");
        assert_eq!(permissions(0o1777), "rwxrwxrwt (1777)");
    }

    #[test]
    fn finds_names_by_id() {
        let passwd = "root:x:0:0::/root:/bin/bash\n\nbroken\ngelzin:x:1000:1000::/home/gelzin:/bin/zsh\n";
        assert_eq!(lookup(passwd, 1000), Some("gelzin"));
        assert_eq!(lookup(passwd, 0), Some("root"));
        assert_eq!(lookup(passwd, 42), None);
        assert_eq!(lookup("wheel:x:998:gelzin\n", 998), Some("wheel"));
    }

    #[test]
    fn counts_what_a_folder_holds_right_inside() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir(dir.path().join("a")).unwrap();
        fs::create_dir_all(dir.path().join("b/deeper")).unwrap();
        fs::write(dir.path().join("one.txt"), "1").unwrap();
        fs::write(dir.path().join("b/not counted.txt"), "1").unwrap();
        symlink(dir.path().join("a"), dir.path().join("to a")).unwrap();
        symlink(dir.path().join("gone"), dir.path().join("broken")).unwrap();
        let facts = facts(dir.path()).unwrap();
        assert_eq!(facts.inside, Some(Inside { folders: 3, files: 2 }), "links go with what they point to");
        assert_eq!(facts.size, 0);
        assert!(facts.link.is_none());
    }

    #[test]
    fn says_where_a_link_points() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("file"), "hello").unwrap();
        symlink("file", dir.path().join("link")).unwrap();
        let facts = facts(&dir.path().join("link")).unwrap();
        assert_eq!(facts.link.as_deref(), Some(Path::new("file")));
        assert_eq!((facts.size, facts.inside), (5, None), "what it points to");
        symlink("nowhere", dir.path().join("broken")).unwrap();
        assert_eq!(super::facts(&dir.path().join("broken")).unwrap().link.as_deref(), Some(Path::new("nowhere")));
    }
}
