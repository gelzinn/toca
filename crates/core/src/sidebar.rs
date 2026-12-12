//! What the sidebar lists beyond Places: the bookmarks and drives hidden from it, and whether it
//! lists the drives that aren't mounted. A hidden bookmark stays in GTK's file, for the other
//! programs that list it, and a hidden drive stays in the Computer view. Kept in the state
//! folder as lines of `bookmark <path>`, `drive <path or UUID>`, `cloud <account>` and
//! `unmounted`. A cloud account hidden from it isn't mounted.

use std::{
    ffi::{OsStr, OsString},
    fs, io,
    os::unix::ffi::OsStrExt,
    path::PathBuf,
};

use crate::store;

/// The sidebar's lists that can hide what they hold.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum List {
    Bookmarks,
    /// Named by where a drive is mounted, or by its filesystem's UUID while it isn't.
    Drives,
    /// Named by the account's name in rclone.
    Cloud,
}

impl List {
    fn word(self) -> &'static [u8] {
        match self {
            List::Bookmarks => b"bookmark",
            List::Drives => b"drive",
            List::Cloud => b"cloud",
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Sidebar {
    hidden: Vec<(List, OsString)>,
    /// Drives with a filesystem that isn't mounted are listed, to mount; off at first.
    pub unmounted: bool,
}

impl Sidebar {
    pub fn load() -> Self {
        Self::parse(&fs::read(file()).unwrap_or_default())
    }

    /// Reads the lines it knows, and skips the rest.
    pub fn parse(bytes: &[u8]) -> Self {
        let mut sidebar = Self::default();
        for line in bytes.split(|&byte| byte == b'\n') {
            if line == UNMOUNTED {
                sidebar.unmounted = true;
                continue;
            }
            let Some(space) = line.iter().position(|&byte| byte == b' ') else { continue };
            let (word, key) = line.split_at(space);
            let Some(list) = [List::Bookmarks, List::Drives, List::Cloud].into_iter().find(|list| list.word() == word)
            else {
                continue;
            };
            let key = OsStr::from_bytes(&key[1..]);
            if !key.is_empty() && !sidebar.hides(list, key) {
                sidebar.hidden.push((list, key.to_owned()));
            }
        }
        sidebar
    }

    pub fn to_bytes(&self) -> Vec<u8> {
        let mut bytes = Vec::new();
        if self.unmounted {
            bytes.extend_from_slice(UNMOUNTED);
            bytes.push(b'\n');
        }
        for (list, key) in &self.hidden {
            bytes.extend_from_slice(list.word());
            bytes.push(b' ');
            bytes.extend_from_slice(key.as_bytes());
            bytes.push(b'\n');
        }
        bytes
    }

    pub fn hides(&self, list: List, key: &OsStr) -> bool {
        self.hidden.iter().any(|(other, hidden)| *other == list && hidden == key)
    }

    /// Hides `key` if it's shown and shows it if it's hidden. A name with a line break in it
    /// can't be written down, so it stays shown.
    fn flip(&mut self, list: List, key: &OsStr) {
        if let Some(at) = self.hidden.iter().position(|(other, hidden)| *other == list && hidden == key) {
            self.hidden.remove(at);
        } else if !key.is_empty() && !key.as_bytes().contains(&b'\n') {
            self.hidden.push((list, key.to_owned()));
        }
    }
}

const UNMOUNTED: &[u8] = b"unmounted";

pub fn file() -> PathBuf {
    store::state_dir().join("sidebar")
}

/// Hides `key` from `list`, or shows it again.
pub fn toggle(list: List, key: &OsStr) -> io::Result<()> {
    change(|sidebar| sidebar.flip(list, key))
}

/// Hides `key` from `list`, if it isn't hidden already.
pub fn hide(list: List, key: &OsStr) -> io::Result<()> {
    change(|sidebar| {
        if !sidebar.hides(list, key) {
            sidebar.flip(list, key);
        }
    })
}

/// Lists the drives that aren't mounted, or stops.
pub fn toggle_unmounted() -> io::Result<()> {
    change(|sidebar| sidebar.unmounted = !sidebar.unmounted)
}

/// The file is read again before it's changed, so what another window changed meanwhile is kept.
fn change(change: impl FnOnce(&mut Sidebar)) -> io::Result<()> {
    let file = file();
    let mut sidebar = Sidebar::parse(&fs::read(&file).unwrap_or_default());
    change(&mut sidebar);
    store::replace(&file, sidebar.to_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_what_it_writes_and_skips_the_rest() {
        let text =
            b"bookmark /home/u/Guias\ndrive 1A2B-3C4D\nfolder /x\nbookmark\n\nunmounted\ndrive /run/media/u/HD\n";
        let sidebar = Sidebar::parse(text);
        assert!(sidebar.hides(List::Bookmarks, OsStr::new("/home/u/Guias")));
        assert!(sidebar.hides(List::Drives, OsStr::new("1A2B-3C4D")));
        assert!(!sidebar.hides(List::Drives, OsStr::new("/home/u/Guias")));
        assert!(sidebar.unmounted);
        assert_eq!(sidebar.to_bytes(), b"unmounted\nbookmark /home/u/Guias\ndrive 1A2B-3C4D\ndrive /run/media/u/HD\n");
    }

    #[test]
    fn flips_and_keeps_names_with_spaces() {
        let mut sidebar = Sidebar::default();
        sidebar.flip(List::Drives, OsStr::new("/run/media/u/My Disk"));
        sidebar.flip(List::Bookmarks, OsStr::new("/a\nb"));
        assert_eq!(Sidebar::parse(&sidebar.to_bytes()), sidebar);
        assert!(sidebar.hides(List::Drives, OsStr::new("/run/media/u/My Disk")));
        assert!(!sidebar.hides(List::Bookmarks, OsStr::new("/a\nb")));
        sidebar.flip(List::Drives, OsStr::new("/run/media/u/My Disk"));
        assert_eq!(sidebar, Sidebar::default());
    }
}
