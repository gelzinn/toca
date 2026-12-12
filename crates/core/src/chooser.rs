//! The file chooser other programs open through the desktop portal: what they ask for, which
//! files a filter admits, and what goes back. The portal service and the chooser window are
//! separate processes, and these types are what passes between them, as JSON.

use std::{
    io,
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};

use crate::{mime::MimeDb, ops, store};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Mode {
    /// Pick files, or folders when `directory` is set.
    Open,
    /// Name one file to write.
    Save,
    /// Pick the folder a program writes several named files into.
    SaveFiles,
}

/// A named set of types and name patterns, as a program offers them: "Images", or "PDF".
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct FileFilter {
    pub label: String,
    pub mimes: Vec<String>,
    pub globs: Vec<String>,
}

impl FileFilter {
    /// Whether a file called `name` is one this filter lets through. Folders are always shown:
    /// the way to a file runs through them.
    pub fn admits(&self, name: &str, db: &MimeDb) -> bool {
        if self.mimes.is_empty() && self.globs.is_empty() {
            return true;
        }
        self.globs.iter().any(|glob| glob_matches(glob, name))
            || db.for_name(name).is_some_and(|mime| self.mimes.iter().any(|wanted| db.is_a(mime, wanted)))
    }
}

/// An option a program adds to the dialog, whose value goes back with the files: a checkbox,
/// "Open read-only", or a value to pick from a list, "Encoding".
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Choice {
    pub id: String,
    pub label: String,
    /// The values to pick from, as an id and a label. A checkbox has none: its value is "true"
    /// or "false".
    pub options: Vec<(String, String)>,
    pub selected: String,
}

impl Choice {
    /// The choice as offered, with a value it can take: the program's, when it's one, or else
    /// the first in the list, or a checkbox left clear.
    pub fn new(id: &str, label: &str, options: Vec<(String, String)>, initial: &str) -> Self {
        let selected = match options.first() {
            None if initial == "true" => "true".to_string(),
            None => "false".to_string(),
            Some(_) if options.iter().any(|(id, _)| id == initial) => initial.to_string(),
            Some((first, _)) => first.clone(),
        };
        Self { id: id.to_string(), label: label.to_string(), options, selected }
    }

    pub fn is_checkbox(&self) -> bool {
        self.options.is_empty()
    }

    pub fn checked(&self) -> bool {
        self.selected == "true"
    }

    pub fn toggle(&mut self) {
        self.selected = (!self.checked()).to_string();
    }

    /// The label of the value in effect, from the list.
    pub fn selected_label(&self) -> &str {
        self.options.iter().find(|(id, _)| *id == self.selected).map_or("", |(_, label)| label)
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Request {
    pub mode: Mode,
    /// The window's title, chosen by the program asking.
    pub title: String,
    pub accept_label: Option<String>,
    pub directory: bool,
    pub multiple: bool,
    pub filters: Vec<FileFilter>,
    /// Index into `filters` of the one shown first.
    pub current_filter: Option<usize>,
    pub folder: Option<PathBuf>,
    /// The name a save starts with.
    pub name: Option<String>,
    /// The names a `SaveFiles` writes into the folder picked.
    pub files: Vec<String>,
    #[serde(default)]
    pub choices: Vec<Choice>,
}

impl Request {
    pub fn new(mode: Mode, title: &str) -> Self {
        Self {
            mode,
            title: title.to_string(),
            accept_label: None,
            directory: false,
            multiple: false,
            filters: Vec::new(),
            current_filter: None,
            folder: None,
            name: None,
            files: Vec::new(),
            choices: Vec::new(),
        }
    }

    /// Selects `filter` first, adding it to the list if the program didn't offer it there.
    pub fn choose_filter(&mut self, filter: FileFilter) {
        let at = match self.filters.iter().position(|f| *f == filter) {
            Some(at) => at,
            None => {
                self.filters.push(filter);
                self.filters.len() - 1
            }
        };
        self.current_filter = Some(at);
    }

    /// Whether only folders can be picked.
    pub fn picks_folders(&self) -> bool {
        self.directory || self.mode == Mode::SaveFiles
    }

    /// The button that finishes the dialog, in the program's words if it gave some.
    pub fn accept_label(&self) -> String {
        if let Some(label) = self.accept_label.as_deref().map(|l| l.replace('_', "")).filter(|l| !l.is_empty()) {
            return label;
        }
        match self.mode {
            Mode::Open if self.directory => "Select".into(),
            Mode::Open => "Open".into(),
            Mode::Save | Mode::SaveFiles => "Save".into(),
        }
    }

    /// Where the dialog opens: the folder asked for, if it's there, or `fallback`.
    pub fn start_folder(&self, fallback: &Path) -> PathBuf {
        self.folder.clone().filter(|f| f.is_absolute() && f.is_dir()).unwrap_or_else(|| fallback.to_path_buf())
    }

    /// What goes back for the paths picked, with the filter and each choice as they were left:
    /// for `SaveFiles`, the program's names in that folder.
    pub fn reply(&self, picked: &[PathBuf], filter: Option<usize>, choices: &[Choice]) -> Reply {
        let uris = match (self.mode, picked) {
            (Mode::SaveFiles, [folder]) => self.files.iter().map(|name| ops::file_uri(&folder.join(name))).collect(),
            _ => picked.iter().map(|path| ops::file_uri(path)).collect(),
        };
        Reply {
            uris,
            filter: filter.filter(|&f| f < self.filters.len()),
            choices: choices.iter().map(|c| (c.id.clone(), c.selected.clone())).collect(),
        }
    }
}

/// What the chooser answers with. A chooser that closes without one was cancelled.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Reply {
    pub uris: Vec<String>,
    pub filter: Option<usize>,
    /// Each choice's id and its value.
    #[serde(default)]
    pub choices: Vec<(String, String)>,
}

/// The two files between the service and the chooser, in a folder the service makes for one
/// request: the request it writes before starting the chooser, and the reply the chooser
/// writes whole, by renaming, before it exits.
pub fn request_file(dir: &Path) -> PathBuf {
    dir.join("request.json")
}

pub fn reply_file(dir: &Path) -> PathBuf {
    dir.join("reply.json")
}

pub fn write<T: Serialize>(path: &Path, value: &T) -> io::Result<()> {
    store::replace(path, &serde_json::to_string(value)?)
}

pub fn read<T: for<'de> Deserialize<'de>>(path: &Path) -> io::Result<T> {
    Ok(serde_json::from_str(&std::fs::read_to_string(path)?)?)
}

/// The file a save writes, from the name typed in `dir`: `None` for a name that isn't one,
/// such as an empty one or one with a slash.
pub fn save_target(dir: &Path, name: &str) -> Option<PathBuf> {
    let name = name.trim_end_matches(['\n', '\r']);
    let usable = !name.trim().is_empty() && !name.contains(['/', '\0']) && name != "." && name != "..";
    usable.then(|| dir.join(name))
}

/// Shell-style matching, `*`, `?` and `[abc]`, ignoring case, as GTK matches its patterns.
pub fn glob_matches(pattern: &str, name: &str) -> bool {
    let pattern: Vec<char> = pattern.to_lowercase().chars().collect();
    let name: Vec<char> = name.to_lowercase().chars().collect();
    let (mut p, mut n) = (0, 0);
    let mut star: Option<(usize, usize)> = None;
    while n < name.len() {
        match pattern.get(p) {
            Some('*') => {
                star = Some((p, n));
                p += 1;
                continue;
            }
            Some('?') => {
                p += 1;
                n += 1;
                continue;
            }
            Some('[') => {
                if let Some((matched, next)) = class_matches(&pattern[p..], name[n])
                    && matched
                {
                    p += next;
                    n += 1;
                    continue;
                }
            }
            Some(&c) if c == name[n] => {
                p += 1;
                n += 1;
                continue;
            }
            _ => {}
        }
        match star {
            Some((star_p, star_n)) => {
                p = star_p + 1;
                n = star_n + 1;
                star = Some((star_p, star_n + 1));
            }
            None => return false,
        }
    }
    pattern[p..].iter().all(|&c| c == '*')
}

/// A `[...]` class at the start of `pattern`: whether `c` is in it, and its length.
fn class_matches(pattern: &[char], c: char) -> Option<(bool, usize)> {
    let end = pattern.iter().skip(1).position(|&p| p == ']')? + 1;
    let class = &pattern[1..end];
    let (negated, class) = match class.first() {
        Some('!' | '^') => (true, &class[1..]),
        _ => (false, class),
    };
    let mut found = false;
    let mut i = 0;
    while i < class.len() {
        if i + 2 < class.len() && class[i + 1] == '-' {
            found |= (class[i]..=class[i + 2]).contains(&c);
            i += 3;
        } else {
            found |= class[i] == c;
            i += 1;
        }
    }
    Some((found != negated, end + 1))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn globs() {
        assert!(glob_matches("*.png", "Foto.PNG"));
        assert!(glob_matches("*.tar.*", "a.tar.gz"));
        assert!(!glob_matches("*.png", "a.png.txt"));
        assert!(glob_matches("img_??.jpg", "IMG_01.jpg"));
        assert!(!glob_matches("img_??.jpg", "img_1.jpg"));
        assert!(glob_matches("*.[ch]", "main.c"));
        assert!(!glob_matches("*.[!ch]", "main.c"));
        assert!(glob_matches("[a-c]*", "beta"));
        assert!(glob_matches("*", ""));
        assert!(glob_matches("*a*b*", "xxaxxbxx"));
    }

    #[test]
    fn filters_admit_by_type_or_name() {
        let mut db = MimeDb::default();
        db.add("50:image/png:*.png\n50:image/jpeg:*.jpg\n50:application/pdf:*.pdf\n50:text/x-csrc:*.c\n");
        db.add_aliases("image/jpg image/jpeg\n");
        let images = FileFilter { label: "Images".into(), mimes: vec!["image/*".into()], globs: vec![] };
        assert!(images.admits("a.png", &db));
        assert!(!images.admits("a.pdf", &db));
        let jpeg = FileFilter { label: "JPEG".into(), mimes: vec!["image/jpg".into()], globs: vec![] };
        assert!(jpeg.admits("a.jpg", &db));
        let text = FileFilter { label: "Text".into(), mimes: vec!["text/plain".into()], globs: vec!["*.log".into()] };
        assert!(text.admits("main.c", &db));
        assert!(text.admits("build.LOG", &db));
        assert!(!text.admits("unknown.xyz", &db));
        assert!(FileFilter::default().admits("anything", &db));
    }

    #[test]
    fn the_filter_asked_for_comes_first() {
        let pdf = FileFilter { label: "PDF".into(), mimes: vec!["application/pdf".into()], globs: vec![] };
        let all = FileFilter { label: "All".into(), mimes: vec![], globs: vec!["*".into()] };
        let mut request = Request::new(Mode::Open, "Open");
        request.filters = vec![all.clone(), pdf.clone()];
        request.choose_filter(pdf);
        assert_eq!(request.current_filter, Some(1));
        let other = FileFilter { label: "Text".into(), mimes: vec!["text/plain".into()], globs: vec![] };
        request.choose_filter(other);
        assert_eq!((request.filters.len(), request.current_filter), (3, Some(2)));
    }

    #[test]
    fn labels_and_folders() {
        let mut request = Request::new(Mode::Open, "Open");
        assert_eq!(request.accept_label(), "Open");
        request.directory = true;
        assert_eq!(request.accept_label(), "Select");
        assert!(request.picks_folders());
        request.accept_label = Some("_Upload".into());
        assert_eq!(request.accept_label(), "Upload");
        assert!(Request::new(Mode::SaveFiles, "Save").picks_folders());

        let dir = tempfile::tempdir().unwrap();
        let mut request = Request::new(Mode::Save, "Save");
        request.folder = Some(dir.path().join("gone"));
        assert_eq!(request.start_folder(dir.path()), dir.path());
        request.folder = Some(dir.path().to_path_buf());
        assert_eq!(request.start_folder(Path::new("/")), dir.path());
    }

    #[test]
    fn replies() {
        let mut request = Request::new(Mode::SaveFiles, "Save");
        request.files = vec!["a b.txt".into(), "c.txt".into()];
        let reply = request.reply(&[PathBuf::from("/tmp/out")], Some(3), &[]);
        assert_eq!(reply.uris, ["file:///tmp/out/a%20b.txt", "file:///tmp/out/c.txt"]);
        assert_eq!(reply.filter, None);
        let open = Request::new(Mode::Open, "Open");
        assert_eq!(open.reply(&[PathBuf::from("/tmp/x.png")], None, &[]).uris, ["file:///tmp/x.png"]);
        let dir = tempfile::tempdir().unwrap();
        write(&request_file(dir.path()), &request).unwrap();
        assert_eq!(read::<Request>(&request_file(dir.path())).unwrap(), request);
        assert!(read::<Reply>(&reply_file(dir.path())).is_err());
    }

    #[test]
    fn choices_take_a_value_they_can_have() {
        let utf = ("utf8".to_string(), "UTF-8".to_string());
        let latin = ("latin1".to_string(), "Latin-1".to_string());
        let encoding = Choice::new("encoding", "Encoding", vec![utf.clone(), latin.clone()], "latin1");
        assert_eq!((encoding.selected.as_str(), encoding.selected_label()), ("latin1", "Latin-1"));
        assert_eq!(Choice::new("encoding", "Encoding", vec![utf, latin], "").selected, "utf8");

        let mut read_only = Choice::new("ro", "Open read-only", vec![], "");
        assert!(read_only.is_checkbox() && !read_only.checked());
        read_only.toggle();
        assert_eq!(read_only.selected, "true");
        assert!(Choice::new("ro", "Open read-only", vec![], "true").checked());

        let mut request = Request::new(Mode::Open, "Open");
        request.choices = vec![encoding.clone(), read_only.clone()];
        let reply = request.reply(&[PathBuf::from("/tmp/x.txt")], None, &request.choices);
        assert_eq!(reply.choices, [("encoding".into(), "latin1".into()), ("ro".into(), "true".into())]);
        // A request written without choices reads as one with none.
        let old: Request = serde_json::from_str(
            &serde_json::to_string(&Request::new(Mode::Open, "Open")).unwrap().replace(",\"choices\":[]", ""),
        )
        .unwrap();
        assert!(old.choices.is_empty());
    }

    #[test]
    fn save_names() {
        let dir = Path::new("/tmp/out");
        assert_eq!(save_target(dir, "notes.txt"), Some(dir.join("notes.txt")));
        assert_eq!(save_target(dir, " leading space"), Some(dir.join(" leading space")));
        for bad in ["", "   ", "a/b", ".", ".."] {
            assert_eq!(save_target(dir, bad), None, "{bad:?}");
        }
    }
}
