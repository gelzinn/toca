//! The address bar's paths: the folder as crumbs, its name for the tab, and what a typed path
//! means.

use std::path::{Component, Path, PathBuf};

/// Each folder from the top down to `dir`, labelled as the crumbs show it: in a cloud account
/// the trail starts at the account, below `home` at `~`, anywhere else at `/`.
pub fn breadcrumbs(dir: &Path, home: &Path) -> Vec<(String, PathBuf)> {
    let clouds = crate::cloud::mount_root();
    let account = dir.strip_prefix(&clouds).ok().and_then(|rest| rest.components().next());
    let (mut path, rest, first) = match (account, dir.strip_prefix(home)) {
        (Some(account), _) => {
            let top = clouds.join(account);
            let rest = dir.strip_prefix(&top).unwrap_or(Path::new("")).to_path_buf();
            (top, rest, account.as_os_str().to_string_lossy().into_owned())
        }
        (None, Ok(rest)) => (home.to_path_buf(), rest.to_path_buf(), "~".to_string()),
        (None, Err(_)) => (PathBuf::from("/"), dir.strip_prefix("/").unwrap_or(dir).to_path_buf(), "/".to_string()),
    };
    let mut crumbs = vec![(first, path.clone())];
    for part in rest.components() {
        path.push(part);
        crumbs.push((part.as_os_str().to_string_lossy().into_owned(), path.clone()));
    }
    crumbs
}

/// A path as people read it: below `home` it starts at `~`, as the address bar's trail does.
pub fn homely(path: &Path, home: &Path) -> String {
    match path.strip_prefix(home) {
        Ok(rest) if rest.as_os_str().is_empty() => "~".to_string(),
        Ok(rest) => format!("~/{}", rest.display()),
        Err(_) => path.display().to_string(),
    }
}

/// The folder's name as a tab shows it: home is "Home", and `/` has no name but its path.
pub fn folder_name(dir: &Path, home: &Path) -> String {
    if dir == home {
        return "Home".into();
    }
    dir.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| dir.display().to_string())
}

/// A path typed into the address bar: `~` is home, a `file://` URI is decoded, and a relative
/// path starts from `base`. `.` and `..` are resolved by name, as a shell's `cd` does.
pub fn resolve_typed(typed: &str, base: &Path, home: &Path) -> PathBuf {
    let typed = typed.trim();
    let raw = if let Some(uri) = typed.strip_prefix("file://") {
        crate::ops::percent_decode(uri).unwrap_or_else(|| PathBuf::from(typed))
    } else if typed == "~" {
        home.to_path_buf()
    } else if let Some(rest) = typed.strip_prefix("~/") {
        home.join(rest)
    } else {
        PathBuf::from(typed)
    };
    let joined = if raw.is_absolute() { raw } else { base.join(raw) };
    let mut resolved = PathBuf::new();
    for part in joined.components() {
        match part {
            Component::ParentDir => {
                resolved.pop();
            }
            Component::CurDir => {}
            other => resolved.push(other),
        }
    }
    resolved
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crumbs_start_at_home_or_root() {
        let home = Path::new("/home/u");
        let labels = |dir: &str| -> Vec<String> {
            breadcrumbs(Path::new(dir), home).into_iter().map(|(label, _)| label).collect()
        };
        assert_eq!(labels("/home/u/www/toca"), ["~", "www", "toca"]);
        assert_eq!(labels("/home/u"), ["~"]);
        assert_eq!(homely(Path::new("/home/u/www/toca"), Path::new("/home/u")), "~/www/toca");
        assert_eq!(homely(Path::new("/home/u"), Path::new("/home/u")), "~");
        assert_eq!(homely(Path::new("/home/user2"), Path::new("/home/u")), "/home/user2");
        assert_eq!(labels("/usr/share"), ["/", "usr", "share"]);
        assert_eq!(labels("/"), ["/"]);
        assert_eq!(labels("/home/user2"), ["/", "home", "user2"]);
        let last = breadcrumbs(Path::new("/home/u/www/toca"), home).pop().unwrap().1;
        assert_eq!(last, PathBuf::from("/home/u/www/toca"));

        let drive = crate::cloud::mount_root().join("Google Drive");
        let trail = breadcrumbs(&drive.join("Fotos/2024"), home);
        let got: Vec<_> = trail.iter().map(|(label, _)| label.as_str()).collect();
        assert_eq!(got, ["Google Drive", "Fotos", "2024"]);
        assert_eq!(trail[0].1, drive);
        assert_eq!(labels(drive.to_str().unwrap()), ["Google Drive"]);
    }

    #[test]
    fn folder_names() {
        let home = Path::new("/home/u");
        assert_eq!(folder_name(home, home), "Home");
        assert_eq!(folder_name(Path::new("/home/u/Música"), home), "Música");
        assert_eq!(folder_name(Path::new("/"), home), "/");
    }

    #[test]
    fn typed_paths() {
        let base = Path::new("/home/u/www/projeto");
        let home = Path::new("/home/u");
        let resolve = |typed| resolve_typed(typed, base, home);
        assert_eq!(resolve("~"), PathBuf::from("/home/u"));
        assert_eq!(resolve("~/Música/rock "), PathBuf::from("/home/u/Música/rock"));
        assert_eq!(resolve("src/ui"), PathBuf::from("/home/u/www/projeto/src/ui"));
        assert_eq!(resolve(".."), PathBuf::from("/home/u/www"));
        assert_eq!(resolve("/etc/../usr/./share"), PathBuf::from("/usr/share"));
        assert_eq!(resolve("/.."), PathBuf::from("/"));
        assert_eq!(resolve("file:///home/u/Meus%20Documentos"), PathBuf::from("/home/u/Meus Documentos"));
    }
}
