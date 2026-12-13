//! What a cloud account's trash holds, and taking it out of there for good, where rclone can
//! reach the trash: Google Drive's. The other services' trash is on their own site.
//!
//! Drive shows rclone its trash as its folders with only the trashed files in them, so what's
//! listed is the files alone, each by its path, and a file goes for good only by that path,
//! looked up among the trashed files: a folder is never removed from here, as Drive would put a
//! folder still in use in the trash rather than leave it.

use std::{fs, io::Write, time::Duration};

use serde::Deserialize;

use crate::cloud::{self, Remote, Status};

/// A file in an account's trash.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Trashed {
    /// Where it was, from the account's top: `Fotos/praia.jpg`.
    pub path: String,
    pub name: String,
    /// None for what the service makes rather than stores, as a Google Doc; all of them when
    /// there are copies.
    pub size: Option<u64>,
    /// How many files are at this path: Drive lets a folder hold several of one name, and
    /// deleting by the path deletes them all.
    pub copies: usize,
}

impl Trashed {
    /// The folder it was in, empty at the account's top.
    pub fn folder(&self) -> &str {
        self.path.rsplit_once('/').map_or("", |(folder, _)| folder)
    }
}

/// Whether toca can list `remote`'s trash and take files out of it.
pub fn lists(remote: &Remote) -> bool {
    remote.kind == "drive"
}

/// Whether toca can empty `remote`'s trash at once: Google Drive's own, not a shared drive's,
/// which rclone empties a file at a time and only in part.
pub fn empties(remote: &Remote) -> bool {
    lists(remote) && !remote.shared_drive
}

/// Where the service shows the account's trash on its site, and whether the page opens on the
/// trash itself rather than on the account, where the trash is a click away.
pub fn site(remote: &Remote) -> Option<(&'static str, bool)> {
    match remote.kind.as_str() {
        "drive" => Some(("https://drive.google.com/drive/trash", true)),
        "dropbox" => Some(("https://www.dropbox.com/deleted_files/all-files", true)),
        "box" => Some(("https://app.box.com/trash", true)),
        "onedrive" if remote.drive_type.as_deref().is_none_or(|kind| kind == "personal") => {
            Some(("https://onedrive.live.com/", false))
        }
        "pcloud" => Some(("https://my.pcloud.com/", false)),
        _ => None,
    }
}

/// What's in `remote`'s trash, by where each file was.
pub fn list(remote: &Remote) -> Result<Vec<Trashed>, &'static str> {
    if !lists(remote) {
        return Err("toca can't see this account's trash");
    }
    let target = format!("{}:", remote.name);
    let mut command = cloud::rclone(["lsjson", target.as_str(), "--recursive", "--files-only", "--fast-list"]);
    command.args(["--no-mimetype", "--drive-trashed-only"]);
    match cloud::run_for(&mut command, Duration::from_secs(600)) {
        Some((true, stdout, _)) => parse(&stdout).ok_or("rclone's answer made no sense"),
        Some((false, _, stderr)) => Err(failure(&stderr)),
        None => Err("rclone took too long to answer"),
    }
}

/// Deletes the files at `paths` in `remote`'s trash for good. Each is looked up among the
/// trashed files only, so a file still in use at the same path is left alone.
pub fn delete_forever(remote: &Remote, paths: &[String]) -> Result<(), &'static str> {
    if !lists(remote) {
        return Err("toca can't see this account's trash");
    }
    if cloud::read_only(remote) {
        return Err("its sign-in only lets toca see your files");
    }
    // rclone reads the paths a line each, so a name with a line break in it can't be named.
    if paths.is_empty() || paths.iter().any(|path| path.contains(['\n', '\r'])) {
        return Err("a name in it can't be passed on to rclone");
    }
    let list = cloud::mount_root().with_file_name(format!("trash-{}.list", remote.name));
    let written = fs::create_dir_all(list.parent().unwrap_or(&list))
        .and_then(|()| fs::File::create(&list))
        .and_then(|mut file| file.write_all(paths.join("\n").as_bytes()));
    if written.is_err() {
        let _ = fs::remove_file(&list);
        return Err("couldn't write down what to delete");
    }
    let target = format!("{}:", remote.name);
    // The list is named in the flag itself, so nothing put after the flag can be taken for it.
    let mut from = std::ffi::OsString::from("--files-from-raw=");
    from.push(&list);
    let mut command = cloud::rclone(["delete", target.as_str()]);
    command.arg(from).args(["--drive-trashed-only", "--drive-use-trash=false"]);
    let limit = Duration::from_secs(60 + 2 * paths.len() as u64);
    let ran = cloud::run_for(&mut command, limit);
    let _ = fs::remove_file(&list);
    match ran {
        Some((true, _, _)) => Ok(()),
        Some((false, _, stderr)) => Err(failure(&stderr)),
        None => Err("rclone took too long, and may have deleted some of them"),
    }
}

/// Empties `remote`'s trash: everything in it goes for good.
pub fn empty(remote: &Remote) -> Result<(), &'static str> {
    if !empties(remote) {
        return Err("toca can't empty this account's trash");
    }
    if cloud::read_only(remote) {
        return Err("its sign-in only lets toca see your files");
    }
    let target = format!("{}:", remote.name);
    match cloud::run_for(&mut cloud::rclone(["cleanup", target.as_str()]), Duration::from_secs(120)) {
        Some((true, _, _)) => Ok(()),
        Some((false, _, stderr)) => Err(failure(&stderr)),
        None => Err("rclone took too long to answer"),
    }
}

fn parse(json: &str) -> Option<Vec<Trashed>> {
    #[derive(Deserialize)]
    #[serde(rename_all = "PascalCase")]
    struct Item {
        path: String,
        name: String,
        size: i64,
        #[serde(default)]
        is_dir: bool,
    }
    let items: Vec<Item> = serde_json::from_str(json).ok()?;
    let mut trashed: Vec<Trashed> = Vec::new();
    let mut at_path: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
    for item in items.into_iter().filter(|item| !item.is_dir) {
        let size = u64::try_from(item.size).ok();
        match at_path.get(&item.path) {
            Some(&at) => {
                let same = &mut trashed[at];
                same.copies += 1;
                same.size = same.size.zip(size).map(|(a, b)| a + b);
            }
            None => {
                at_path.insert(item.path.clone(), trashed.len());
                trashed.push(Trashed { path: item.path, name: item.name, size, copies: 1 });
            }
        }
    }
    trashed.sort_by(|a, b| crate::natural::natural_cmp(&a.path, &b.path));
    Some(trashed)
}

/// Why rclone couldn't, from the words it used; the words go no further.
fn failure(stderr: &str) -> &'static str {
    let said = stderr.to_lowercase();
    if said.contains("insufficient") && said.contains("permission") {
        return "its sign-in only lets toca see your files";
    }
    match cloud::classify_failure(stderr) {
        Status::SignedOut => "the sign-in expired: sign in again in Settings",
        Status::Unreachable => "couldn't reach the service",
        Status::Limited => "the service turned toca away for now: try again in a while",
        _ => "rclone couldn't",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn drive() -> Remote {
        Remote {
            name: "gdrive".into(),
            kind: "drive".into(),
            scope: None,
            drive_type: None,
            provider: None,
            keeps_deleted: true,
            shared_drive: false,
        }
    }

    #[test]
    fn lists_the_files_in_the_trash_and_not_the_folders_around_them() {
        let json = r#"[
            {"Path":"Fotos/praia.jpg","Name":"praia.jpg","Size":2048,"ModTime":"2025-01-02T03:04:05Z","IsDir":false},
            {"Path":"Fotos","Name":"Fotos","Size":-1,"IsDir":true},
            {"Path":"Notas de reunião","Name":"Notas de reunião","Size":-1,"IsDir":false},
            {"Path":"a.txt","Name":"a.txt","Size":3,"IsDir":false},
            {"Path":"a.txt","Name":"a.txt","Size":4,"IsDir":false}
        ]"#;
        let trashed = parse(json).unwrap();
        assert_eq!(
            trashed.iter().map(|t| t.path.as_str()).collect::<Vec<_>>(),
            ["a.txt", "Fotos/praia.jpg", "Notas de reunião"]
        );
        assert_eq!(trashed[1].folder(), "Fotos");
        assert_eq!(trashed[0].folder(), "");
        assert_eq!(trashed[2].size, None);
        assert_eq!((trashed[0].copies, trashed[0].size), (2, Some(7)));
        assert_eq!(trashed[1].copies, 1);
        assert!(parse("not json").is_none());
    }

    #[test]
    fn reaches_only_drives_trash_and_empties_only_its_own() {
        assert!(lists(&drive()) && empties(&drive()));
        assert!(!empties(&Remote { shared_drive: true, ..drive() }));
        let dropbox = Remote { name: "dropbox".into(), kind: "dropbox".into(), ..drive() };
        assert!(!lists(&dropbox));
        assert_eq!(site(&dropbox), Some(("https://www.dropbox.com/deleted_files/all-files", true)));
        let work = Remote { kind: "onedrive".into(), drive_type: Some("business".into()), ..drive() };
        assert_eq!(site(&work), None);
        assert_eq!(delete_forever(&dropbox, &["a".into()]), Err("toca can't see this account's trash"));
        let seeing = Remote { scope: Some("drive.readonly".into()), ..drive() };
        assert_eq!(delete_forever(&seeing, &["a".into()]), Err("its sign-in only lets toca see your files"));
        assert_eq!(delete_forever(&drive(), &["a\nb".into()]), Err("a name in it can't be passed on to rclone"));
    }

    #[test]
    fn says_why_in_words_of_its_own() {
        assert_eq!(failure("couldn't fetch token: invalid_grant"), "the sign-in expired: sign in again in Settings");
        assert_eq!(
            failure("googleapi: Error 403: Insufficient Permission: Request had insufficient authentication scopes."),
            "its sign-in only lets toca see your files"
        );
        assert_eq!(failure("something else entirely"), "rclone couldn't");
    }
}
