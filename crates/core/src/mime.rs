//! File types by name, from the shared-mime-info database every Linux desktop installs.

use std::{
    collections::HashMap,
    fs,
    path::PathBuf,
    sync::{Mutex, PoisonError},
};

#[derive(Debug, Default)]
pub struct MimeDb {
    /// Lowercase extension ("tar.gz", "jpg") to type, keeping the highest-weight entry.
    extensions: HashMap<String, (u32, String)>,
    /// Whole file names ("Makefile") to type.
    names: HashMap<String, (u32, String)>,
    /// Each type's broader types: `text/x-rust` is a kind of `text/plain`.
    parents: HashMap<String, Vec<String>>,
    /// Old names of types to the names `globs2` uses: `application/x-pdf` is `application/pdf`.
    aliases: HashMap<String, String>,
}

impl MimeDb {
    /// Reads `globs2` from every data directory, the user's first.
    pub fn load() -> Self {
        let mut db = Self::default();
        for dir in data_dirs() {
            if let Ok(text) = fs::read_to_string(dir.join("mime/globs2")) {
                db.add(&text);
            }
            if let Ok(text) = fs::read_to_string(dir.join("mime/subclasses")) {
                db.add_subclasses(&text);
            }
            if let Ok(text) = fs::read_to_string(dir.join("mime/aliases")) {
                db.add_aliases(&text);
            }
        }
        db
    }

    /// Adds the lines of a `globs2` file: `weight:type:glob[:flags]`.
    pub fn add(&mut self, text: &str) {
        for line in text.lines().filter(|l| !l.starts_with('#')) {
            let mut fields = line.split(':');
            let (Some(weight), Some(mime), Some(glob)) = (fields.next(), fields.next(), fields.next()) else {
                continue;
            };
            let Ok(weight) = weight.parse::<u32>() else { continue };
            let (table, key) = match glob.strip_prefix("*.") {
                Some(ext) if !ext.contains(['*', '?', '[']) => (&mut self.extensions, ext.to_lowercase()),
                None if !glob.contains(['*', '?', '[']) => (&mut self.names, glob.to_string()),
                _ => continue,
            };
            let entry = table.entry(key).or_insert((0, String::new()));
            if entry.1.is_empty() || weight > entry.0 {
                *entry = (weight, mime.to_string());
            }
        }
    }

    /// Adds the lines of a `subclasses` file: `type broader-type`.
    pub fn add_subclasses(&mut self, text: &str) {
        for (child, parent) in text.lines().filter_map(|line| line.split_once(' ')) {
            let parents = self.parents.entry(child.to_string()).or_default();
            if !parents.iter().any(|p| p == parent) {
                parents.push(parent.trim().to_string());
            }
        }
    }

    /// Adds the lines of an `aliases` file: `alias type`.
    pub fn add_aliases(&mut self, text: &str) {
        for (alias, mime) in text.lines().filter_map(|line| line.split_once(' ')) {
            self.aliases.entry(alias.to_string()).or_insert_with(|| mime.trim().to_string());
        }
    }

    /// The name `globs2` gives a type that may be written under an older one.
    pub fn canonical<'a>(&'a self, mime: &'a str) -> &'a str {
        self.aliases.get(mime).map_or(mime, String::as_str)
    }

    /// Whether a file of type `mime` is one of `wanted`: the same type, a narrower one, or any
    /// type under a `image/*` pattern. Every text is plain text, and every file is a stream of
    /// bytes, as shared-mime-info has it.
    pub fn is_a(&self, mime: &str, wanted: &str) -> bool {
        let mime = self.canonical(mime);
        let wanted = self.canonical(wanted);
        if wanted == "application/octet-stream" || wanted == "*/*" || wanted == "*" {
            return true;
        }
        if let Some(group) = wanted.strip_suffix("/*") {
            return mime.split('/').next() == Some(group);
        }
        if wanted == "text/plain" && mime.starts_with("text/") {
            return true;
        }
        let mut seen = vec![mime];
        let mut at = 0;
        while let Some(&current) = seen.get(at) {
            if current == wanted {
                return true;
            }
            for parent in self.parents.get(current).into_iter().flatten() {
                let parent = self.canonical(parent);
                if !seen.contains(&parent) {
                    seen.push(parent);
                }
            }
            at += 1;
        }
        false
    }

    /// `mime`, then each broader type it's a kind of, nearest first, ending with plain text for
    /// any text: what to look for a program to open it with, in that order.
    pub fn lineage(&self, mime: &str) -> Vec<String> {
        let mut lineage = vec![self.canonical(mime).to_string()];
        let mut at = 0;
        while let Some(current) = lineage.get(at).cloned() {
            for parent in self.parents.get(&current).into_iter().flatten() {
                let parent = self.canonical(parent).to_string();
                if !lineage.contains(&parent) {
                    lineage.push(parent);
                }
            }
            at += 1;
        }
        if lineage[0].starts_with("text/") && !lineage.iter().any(|kind| kind == "text/plain") {
            lineage.push("text/plain".into());
        }
        lineage
    }

    /// The type of a file called `name`, trying the longest extension first, so
    /// `backup.tar.gz` is a compressed tarball and not just gzip.
    pub fn for_name(&self, name: &str) -> Option<&str> {
        if let Some((_, mime)) = self.names.get(name) {
            return Some(mime);
        }
        let lower = name.to_lowercase();
        lower
            .match_indices('.')
            .filter(|(i, _)| *i > 0)
            .find_map(|(i, _)| self.extensions.get(&lower[i + 1..]))
            .map(|(_, mime)| mime.as_str())
    }
}

/// What a type is called, in English ("JPEG image"), from its shared-mime-info definition.
/// Each type's file is read once, and the answer kept for every list after.
pub fn describe(mime: &str) -> Option<String> {
    static KNOWN: Mutex<Option<HashMap<String, Option<String>>>> = Mutex::new(None);
    if let Some(known) = KNOWN.lock().unwrap_or_else(PoisonError::into_inner).get_or_insert_default().get(mime) {
        return known.clone();
    }
    let described = read_description(mime);
    KNOWN.lock().unwrap_or_else(PoisonError::into_inner).get_or_insert_default().insert(mime.into(), described.clone());
    described
}

fn read_description(mime: &str) -> Option<String> {
    if mime.contains("..") || mime.matches('/').count() != 1 {
        return None;
    }
    data_dirs()
        .into_iter()
        .find_map(|dir| fs::read_to_string(dir.join("mime").join(format!("{mime}.xml"))).ok())
        .and_then(|xml| comment(&xml))
}

/// The first `<comment>` without a language: the English one.
fn comment(xml: &str) -> Option<String> {
    let start = xml.find("<comment>")? + "<comment>".len();
    let end = start + xml[start..].find("</comment>")?;
    let text = &xml[start..end];
    Some(
        text.replace("&lt;", "<")
            .replace("&gt;", ">")
            .replace("&quot;", "\"")
            .replace("&apos;", "'")
            .replace("&amp;", "&"),
    )
}

/// `$XDG_DATA_HOME` and then `$XDG_DATA_DIRS`, as the base directory spec lists them.
pub fn data_dirs() -> Vec<PathBuf> {
    let home = std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .unwrap_or_else(|| crate::places::home().join(".local/share"));
    let system = std::env::var("XDG_DATA_DIRS")
        .ok()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "/usr/local/share:/usr/share".into());
    std::iter::once(home).chain(system.split(':').map(PathBuf::from).filter(|p| p.is_absolute())).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn db() -> MimeDb {
        let mut db = MimeDb::default();
        db.add(
            "# comment\n\
             50:application/gzip:*.gz\n\
             50:application/x-compressed-tar:*.tar.gz\n\
             50:image/jpeg:*.jpg\n\
             50:image/jpeg:*.JPG:cs\n\
             10:text/x-csrc:*.c\n\
             50:text/x-makefile:Makefile\n\
             50:text/x-readme:README*\n",
        );
        db
    }

    #[test]
    fn longest_extension_wins() {
        let db = db();
        assert_eq!(db.for_name("backup.tar.gz"), Some("application/x-compressed-tar"));
        assert_eq!(db.for_name("log.gz"), Some("application/gzip"));
    }

    #[test]
    fn comment_is_the_english_one() {
        let xml = "<mime-type type=\"image/jpeg\">\n  <comment xml:lang=\"pt\">imagem JPEG</comment>\n  \
                   <comment>JPEG image</comment>\n</mime-type>";
        // The language-tagged one comes first in some files; the bare tag is still found.
        assert_eq!(comment(xml), Some("JPEG image".into()));
        assert_eq!(comment("<comment>R&amp;D notes</comment>"), Some("R&D notes".into()));
        assert_eq!(describe("../../etc/passwd"), None);
    }

    #[test]
    fn names_and_case() {
        let db = db();
        assert_eq!(db.for_name("FOTO.JPG"), Some("image/jpeg"));
        assert_eq!(db.for_name("Makefile"), Some("text/x-makefile"));
        assert_eq!(db.for_name(".gz"), None);
        assert_eq!(db.for_name("noext"), None);
    }

    #[test]
    fn kinds_of_types() {
        let mut db = db();
        db.add_subclasses("text/x-csrc text/plain\napplication/x-compressed-tar application/gzip\n");
        db.add_aliases("application/x-gzip application/gzip\n");
        assert!(db.is_a("application/x-compressed-tar", "application/gzip"));
        assert!(db.is_a("application/x-compressed-tar", "application/x-gzip"));
        assert!(!db.is_a("application/gzip", "application/x-compressed-tar"));
        assert!(db.is_a("text/x-makefile", "text/plain"));
        assert!(db.is_a("image/jpeg", "image/*"));
        assert!(!db.is_a("video/mp4", "image/*"));
        assert!(db.is_a("video/mp4", "application/octet-stream"));
        assert_eq!(db.lineage("application/x-gzip"), ["application/gzip"]);
        assert_eq!(db.lineage("application/x-compressed-tar"), ["application/x-compressed-tar", "application/gzip"]);
        assert_eq!(db.lineage("text/x-csrc"), ["text/x-csrc", "text/plain"]);
        assert_eq!(db.lineage("text/x-makefile"), ["text/x-makefile", "text/plain"]);
    }
}
