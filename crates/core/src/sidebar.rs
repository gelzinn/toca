//! What the sidebar leaves out: bookmarks and drives hidden from it. A hidden bookmark stays in
//! GTK's file, for the other programs that list it, and a hidden drive stays in the Computer
//! view. Kept as lines of `bookmark <path>` and `drive <path or UUID>` in the state folder.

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
}

impl List {
    fn word(self) -> &'static [u8] {
        match self {
            List::Bookmarks => b"bookmark",
            List::Drives => b"drive",
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Hidden(Vec<(List, OsString)>);

impl Hidden {
    pub fn load() -> Self {
        Self::parse(&fs::read(file()).unwrap_or_default())
    }

    /// Reads the lines it knows, and skips the rest.
    pub fn parse(bytes: &[u8]) -> Self {
        let mut hidden = Self::default();
        for line in bytes.split(|&byte| byte == b'\n') {
            let Some(space) = line.iter().position(|&byte| byte == b' ') else { continue };
            let (word, key) = line.split_at(space);
            let Some(list) = [List::Bookmarks, List::Drives].into_iter().find(|list| list.word() == word) else {
                continue;
            };
            let key = OsStr::from_bytes(&key[1..]);
            if !key.is_empty() && !hidden.hides(list, key) {
                hidden.0.push((list, key.to_owned()));
            }
        }
        hidden
    }

    pub fn to_bytes(&self) -> Vec<u8> {
        let mut bytes = Vec::new();
        for (list, key) in &self.0 {
            bytes.extend_from_slice(list.word());
            bytes.push(b' ');
            bytes.extend_from_slice(key.as_bytes());
            bytes.push(b'\n');
        }
        bytes
    }

    pub fn hides(&self, list: List, key: &OsStr) -> bool {
        self.0.iter().any(|(other, hidden)| *other == list && hidden == key)
    }

    /// Hides `key` if it's shown and shows it if it's hidden. A name with a line break in it
    /// can't be written down, so it stays shown.
    fn flip(&mut self, list: List, key: &OsStr) {
        if let Some(at) = self.0.iter().position(|(other, hidden)| *other == list && hidden == key) {
            self.0.remove(at);
        } else if !key.is_empty() && !key.as_bytes().contains(&b'\n') {
            self.0.push((list, key.to_owned()));
        }
    }
}

pub fn file() -> PathBuf {
    store::state_dir().join("hidden")
}

/// Hides `key` from `list`, or shows it again. The file is read again first, so what another
/// window hid meanwhile is kept.
pub fn toggle(list: List, key: &OsStr) -> io::Result<()> {
    let file = file();
    let mut hidden = Hidden::parse(&fs::read(&file).unwrap_or_default());
    hidden.flip(list, key);
    store::replace(&file, hidden.to_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_what_it_writes_and_skips_the_rest() {
        let text = b"bookmark /home/u/Guias\ndrive 1A2B-3C4D\nfolder /x\nbookmark\n\ndrive /run/media/u/HD\n";
        let hidden = Hidden::parse(text);
        assert!(hidden.hides(List::Bookmarks, OsStr::new("/home/u/Guias")));
        assert!(hidden.hides(List::Drives, OsStr::new("1A2B-3C4D")));
        assert!(!hidden.hides(List::Drives, OsStr::new("/home/u/Guias")));
        assert_eq!(hidden.to_bytes(), b"bookmark /home/u/Guias\ndrive 1A2B-3C4D\ndrive /run/media/u/HD\n");
    }

    #[test]
    fn flips_and_keeps_names_with_spaces() {
        let mut hidden = Hidden::default();
        hidden.flip(List::Drives, OsStr::new("/run/media/u/My Disk"));
        hidden.flip(List::Bookmarks, OsStr::new("/a\nb"));
        assert_eq!(Hidden::parse(&hidden.to_bytes()), hidden);
        assert!(hidden.hides(List::Drives, OsStr::new("/run/media/u/My Disk")));
        assert!(!hidden.hides(List::Bookmarks, OsStr::new("/a\nb")));
        hidden.flip(List::Drives, OsStr::new("/run/media/u/My Disk"));
        assert_eq!(hidden, Hidden::default());
    }
}
