//! Finding files by name under a folder, as you type.

use std::{
    fs,
    path::Path,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};

use ignore::{WalkBuilder, WalkState};

use crate::{
    listing::{self, Entry},
    mounts,
    natural::natural_cmp,
};

#[derive(Clone, Debug)]
pub struct Hit {
    pub entry: Entry,
    /// The folder the hit is in, relative to where the search started ("" for that folder).
    pub folder: String,
    pub score: i32,
}

/// What the user typed, split into words that must all appear.
#[derive(Clone, Debug)]
pub struct Query {
    words: Vec<String>,
    whole: String,
}

impl Query {
    pub fn new(text: &str) -> Option<Self> {
        let whole = text.trim().to_lowercase();
        let words: Vec<String> = whole.split_whitespace().map(str::to_string).collect();
        (!words.is_empty()).then_some(Self { words, whole })
    }

    /// Scores a file whose name is `name` in the folder `folder` (relative to the search root),
    /// or `None` when it doesn't match. Every word has to appear in the name or the folder; how
    /// much of the match falls in the name decides the order.
    pub fn score(&self, name: &str, folder: &str) -> Option<i32> {
        let name = name.to_lowercase();
        let folder = folder.to_lowercase();
        let mut score = 0;
        for word in &self.words {
            if name.contains(word.as_str()) {
                score += 20;
            } else if folder.contains(word.as_str()) {
                score += 2;
            } else {
                return None;
            }
        }
        if name == self.whole {
            score += 100;
        } else if name.starts_with(self.whole.as_str()) {
            score += 50;
        } else if name.contains(self.whole.as_str()) {
            score += 25;
        }
        // Closer to where the search started, and shorter names, read as better matches.
        let depth = if folder.is_empty() { 0 } else { folder.matches('/').count() as i32 + 1 };
        score -= depth * 3;
        score -= (name.chars().count() as i32 / 8).min(10);
        Some(score)
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Options {
    pub show_hidden: bool,
    /// Folders listed in `.gitignore` (`node_modules`, `target`) are skipped, which is both what
    /// a developer looking for a file wants and what keeps a search over a project fast.
    pub respect_gitignore: bool,
    pub limit: usize,
}

impl Default for Options {
    fn default() -> Self {
        Self { show_hidden: false, respect_gitignore: true, limit: 2000 }
    }
}

/// How often found hits are handed over while the walk goes on.
const BATCH_EVERY: Duration = Duration::from_millis(60);

/// Walks `root` on several threads and hands hits to `on_batch` as they're found, until the walk
/// ends, `cancel` is set, or `options.limit` hits have been found. The root itself is not a hit.
pub fn search(
    root: &Path,
    query: &Query,
    options: Options,
    cancel: &AtomicBool,
    on_batch: impl Fn(Vec<Hit>) + Send + Sync,
) {
    let pending = Mutex::new((Vec::new(), Instant::now()));
    let found = AtomicUsize::new(0);
    let flush = |force: bool| {
        let mut pending = pending.lock().unwrap_or_else(|e| e.into_inner());
        if !pending.0.is_empty() && (force || pending.1.elapsed() >= BATCH_EVERY) {
            let batch = std::mem::take(&mut pending.0);
            pending.1 = Instant::now();
            drop(pending);
            on_batch(batch);
        }
    };
    // On an NTFS drive, what Windows hides is hidden as a leading dot is: left out, and not
    // walked into, until hidden files are shown. Settled once for the walk: a search away from
    // any NTFS drive asks nothing more per entry.
    let windows = Windows::for_root(root);
    let on_ntfs = |path: &Path| windows.has(root, path);
    let walker = WalkBuilder::new(root)
        .hidden(!options.show_hidden)
        .git_ignore(options.respect_gitignore)
        .git_exclude(options.respect_gitignore)
        .git_global(false)
        .ignore(options.respect_gitignore)
        .parents(options.respect_gitignore)
        .require_git(false)
        .follow_links(false)
        .build_parallel();
    let root: Arc<Path> = root.into();
    walker.run(|| {
        let root = root.clone();
        let on_ntfs = &on_ntfs;
        let flush = &flush;
        let pending = &pending;
        let found = &found;
        Box::new(move |result| {
            if cancel.load(Ordering::Relaxed) || found.load(Ordering::Relaxed) >= options.limit {
                return WalkState::Quit;
            }
            let Ok(dirent) = result else { return WalkState::Continue };
            if dirent.depth() == 0 {
                return WalkState::Continue;
            }
            let path = dirent.path();
            let windows = on_ntfs(path);
            if windows && !options.show_hidden && listing::hidden_by_windows(path) {
                return WalkState::Skip;
            }
            let name = dirent.file_name().to_string_lossy();
            let folder = path
                .parent()
                .and_then(|p| p.strip_prefix(&*root).ok())
                .map(|p| p.to_string_lossy().into_owned())
                .unwrap_or_default();
            if let Some(score) = query.score(&name, &folder)
                && let Ok(entry) = Entry::from_path_on(path, windows)
            {
                found.fetch_add(1, Ordering::Relaxed);
                pending.lock().unwrap_or_else(|e| e.into_inner()).0.push(Hit { entry, folder, score });
                flush(false);
            }
            WalkState::Continue
        })
    });
    if !cancel.load(Ordering::Relaxed) {
        flush(true);
    }
}

/// Where a walk meets NTFS drives.
enum Windows {
    /// None below the root, nor holding it: nothing to ask.
    Nowhere,
    /// The root is on one, and so is all below it.
    Everywhere,
    /// Some are mounted below the root: what's under them is on one.
    Below { real_root: std::path::PathBuf, mounts: mounts::Table },
}

impl Windows {
    fn for_root(root: &Path) -> Self {
        let mounts = mounts::Table::read();
        if !mounts.has_ntfs() {
            return Windows::Nowhere;
        }
        let Ok(real_root) = fs::canonicalize(root) else { return Windows::Nowhere };
        if mounts.on_ntfs(&real_root) {
            Windows::Everywhere
        } else if mounts.ntfs_points().any(|point| point.starts_with(&real_root)) {
            Windows::Below { real_root, mounts }
        } else {
            Windows::Nowhere
        }
    }

    fn has(&self, root: &Path, path: &Path) -> bool {
        match self {
            Windows::Nowhere => false,
            Windows::Everywhere => true,
            Windows::Below { real_root, mounts } => {
                path.strip_prefix(root).is_ok_and(|rest| mounts.on_ntfs(&real_root.join(rest)))
            }
        }
    }
}

/// Best matches first; ties by name.
pub fn rank(hits: &mut [Hit]) {
    hits.sort_by(|a, b| {
        b.score
            .cmp(&a.score)
            .then_with(|| natural_cmp(&a.entry.name, &b.entry.name))
            .then_with(|| a.folder.cmp(&b.folder))
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn run(root: &Path, text: &str, options: Options) -> Vec<String> {
        let all = Mutex::new(Vec::new());
        search(root, &Query::new(text).unwrap(), options, &AtomicBool::new(false), |batch| {
            all.lock().unwrap().extend(batch)
        });
        let mut hits = all.into_inner().unwrap();
        rank(&mut hits);
        hits.into_iter()
            .map(|h| if h.folder.is_empty() { h.entry.name } else { format!("{}/{}", h.folder, h.entry.name) })
            .collect()
    }

    fn tree() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::create_dir_all(root.join("src/ui")).unwrap();
        fs::create_dir_all(root.join("node_modules/pkg")).unwrap();
        fs::create_dir_all(root.join(".cache")).unwrap();
        for file in [
            "main.rs",
            "src/main.rs",
            "src/ui/button.rs",
            "src/domain.rs",
            "node_modules/pkg/main.js",
            ".cache/main.bin",
        ] {
            fs::write(root.join(file), "").unwrap();
        }
        fs::write(root.join(".gitignore"), "node_modules\n").unwrap();
        dir
    }

    #[test]
    fn finds_by_name_shallow_first() {
        let dir = tree();
        // A name that starts with the query ranks above one that only contains it.
        assert_eq!(run(dir.path(), "main", Options::default()), ["main.rs", "src/main.rs", "src/domain.rs"]);
    }

    #[test]
    fn words_can_match_the_folder() {
        let dir = tree();
        assert_eq!(run(dir.path(), "ui button", Options::default()), ["src/ui/button.rs"]);
    }

    #[test]
    fn hidden_and_ignored_on_request() {
        let dir = tree();
        let options = Options { show_hidden: true, respect_gitignore: false, ..Options::default() };
        let hits = run(dir.path(), "main", options);
        assert!(hits.contains(&"node_modules/pkg/main.js".to_string()));
        assert!(hits.contains(&".cache/main.bin".to_string()));
    }

    #[test]
    fn limit_and_cancel_stop_the_walk() {
        let dir = tree();
        let options = Options { limit: 1, ..Options::default() };
        assert!(run(dir.path(), "rs", options).len() <= 2);
        let cancel = AtomicBool::new(true);
        let calls = Mutex::new(0);
        search(dir.path(), &Query::new("main").unwrap(), Options::default(), &cancel, |_| *calls.lock().unwrap() += 1);
        assert_eq!(*calls.lock().unwrap(), 0);
    }

    #[test]
    fn blank_query_is_none() {
        assert!(Query::new("   ").is_none());
    }
}
