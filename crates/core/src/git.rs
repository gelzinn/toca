//! Git status for the folder on screen: the branch, and which entries have changes.

use std::{
    collections::HashMap,
    io,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{Duration, Instant},
};

/// How an entry stands in git, worst first: a folder takes the worst state inside it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum FileState {
    Conflicted,
    Deleted,
    Modified,
    Renamed,
    Added,
    Untracked,
    Ignored,
}

impl FileState {
    /// The letter `git status --short` would show.
    pub fn letter(self) -> &'static str {
        match self {
            FileState::Conflicted => "U",
            FileState::Deleted => "D",
            FileState::Modified => "M",
            FileState::Renamed => "R",
            FileState::Added => "A",
            FileState::Untracked => "?",
            FileState::Ignored => "!",
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RepoStatus {
    pub root: PathBuf,
    /// `None` on a detached HEAD.
    pub branch: Option<String>,
    pub ahead: u32,
    pub behind: u32,
    /// Paths relative to the root, with `/` at the end of folders git lists whole.
    pub files: Vec<(String, FileState)>,
}

impl RepoStatus {
    pub fn changed(&self) -> usize {
        self.files.iter().filter(|(_, s)| *s != FileState::Ignored).count()
    }

    /// The state of each entry of `dir` that has one, keyed by name. A folder gets the worst
    /// state of what's inside it; inside an ignored folder, everything is ignored.
    pub fn children_of(&self, dir: &Path) -> HashMap<String, FileState> {
        let mut states = HashMap::new();
        let Ok(rel) = dir.strip_prefix(&self.root) else { return states };
        let rel = rel.to_string_lossy();
        let prefix = if rel.is_empty() { String::new() } else { format!("{rel}/") };
        for (path, state) in &self.files {
            if *state == FileState::Ignored && path.ends_with('/') && prefix.starts_with(path.as_str()) {
                states.insert(String::new(), FileState::Ignored);
                continue;
            }
            let Some(inside) = path.strip_prefix(prefix.as_str()) else { continue };
            let Some(name) = inside.split('/').next().filter(|n| !n.is_empty()) else { continue };
            let entry = states.entry(name.to_string()).or_insert(*state);
            *entry = (*entry).min(*state);
        }
        states
    }
}

/// The repository `dir` is in: the nearest folder above it with a `.git`, which is a folder in
/// a clone and a file in a worktree.
pub fn find_root(dir: &Path) -> Option<PathBuf> {
    dir.ancestors().find(|d| d.join(".git").exists()).map(Path::to_path_buf)
}

/// A repository this slow to answer is left without status rather than holding the view up.
const TIMEOUT: Duration = Duration::from_secs(5);

/// Asks git for the status of the repository at `root`. `--no-optional-locks` keeps it from
/// taking the index lock, which would get in the way of a `git commit` running meanwhile.
pub fn status(root: &Path) -> io::Result<RepoStatus> {
    let mut child = Command::new("git")
        .arg("--no-optional-locks")
        .arg("-C")
        .arg(root)
        .args(["status", "--porcelain=v2", "--branch", "-z", "--untracked-files=normal", "--ignored=matching"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    let mut stdout = child.stdout.take().expect("piped");
    let reader = std::thread::spawn(move || {
        let mut out = Vec::new();
        io::Read::read_to_end(&mut stdout, &mut out).map(|_| out)
    });
    let started = Instant::now();
    let exit = loop {
        if let Some(exit) = child.try_wait()? {
            break exit;
        }
        if started.elapsed() > TIMEOUT {
            let _ = child.kill();
            let _ = child.wait();
            return Err(io::Error::new(io::ErrorKind::TimedOut, "git status took too long"));
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    let out = reader.join().map_err(|_| io::Error::other("reading git's output failed"))??;
    if !exit.success() {
        return Err(io::Error::other("git status failed"));
    }
    let mut status = parse(&out);
    status.root = root.to_path_buf();
    Ok(status)
}

/// Reads `git status --porcelain=v2 --branch -z`.
fn parse(out: &[u8]) -> RepoStatus {
    let mut status = RepoStatus::default();
    let mut records = out.split(|&b| b == 0).map(|r| String::from_utf8_lossy(r).into_owned());
    while let Some(record) = records.next() {
        if let Some(header) = record.strip_prefix("# ") {
            if let Some(head) = header.strip_prefix("branch.head ") {
                status.branch = (head != "(detached)").then(|| head.to_string());
            } else if let Some(ab) = header.strip_prefix("branch.ab ") {
                let mut parts = ab.split(' ');
                status.ahead = parts.next().and_then(|a| a.trim_start_matches('+').parse().ok()).unwrap_or(0);
                status.behind = parts.next().and_then(|b| b.trim_start_matches('-').parse().ok()).unwrap_or(0);
            }
            continue;
        }
        let kind = record.chars().next();
        // Fields before the path: "1" has 8, "2" has 9 (and the old path follows as its own
        // record), "u" has 10; "?" and "!" have only the path.
        let (fields, state) = match kind {
            Some('1') => (8, changed_state(&record)),
            Some('2') => {
                records.next();
                (9, FileState::Renamed)
            }
            Some('u') => (10, FileState::Conflicted),
            Some('?') => (1, FileState::Untracked),
            Some('!') => (1, FileState::Ignored),
            _ => continue,
        };
        if let Some(path) = record.splitn(fields + 1, ' ').nth(fields) {
            status.files.push((path.to_string(), state));
        }
    }
    status
}

/// The state of an ordinary changed entry from its two-letter code: staged, then unstaged.
fn changed_state(record: &str) -> FileState {
    let xy = record.get(2..4).unwrap_or("..");
    if xy.contains('D') {
        FileState::Deleted
    } else if xy.contains('M') || xy.contains('T') {
        FileState::Modified
    } else if xy.contains('A') {
        FileState::Added
    } else {
        FileState::Modified
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const OUT: &[u8] = b"# branch.oid 1a2b\0# branch.head main\0# branch.upstream origin/main\0# branch.ab +2 -1\0\
1 .M N... 100644 100644 100644 aaa bbb src/ui/botao.rs\0\
1 A. N... 000000 100644 100644 000 ccc docs/novo guia.md\0\
2 R. N... 100644 100644 100644 ddd eee R100 src/lista.rs\0src/old.rs\0\
u UU N... 100644 100644 100644 100644 f g h README.md\0\
? notas.txt\0\
! node_modules/\0\
! target/\0";

    #[test]
    fn parses_branch_and_files() {
        let status = parse(OUT);
        assert_eq!(status.branch.as_deref(), Some("main"));
        assert_eq!((status.ahead, status.behind), (2, 1));
        assert_eq!(
            status.files,
            [
                ("src/ui/botao.rs".to_string(), FileState::Modified),
                ("docs/novo guia.md".to_string(), FileState::Added),
                ("src/lista.rs".to_string(), FileState::Renamed),
                ("README.md".to_string(), FileState::Conflicted),
                ("notas.txt".to_string(), FileState::Untracked),
                ("node_modules/".to_string(), FileState::Ignored),
                ("target/".to_string(), FileState::Ignored),
            ]
        );
        assert_eq!(status.changed(), 5);
    }

    #[test]
    fn folders_take_the_worst_state_inside() {
        let mut status = parse(OUT);
        status.root = PathBuf::from("/r");
        let top = status.children_of(Path::new("/r"));
        assert_eq!(top["src"], FileState::Modified);
        assert_eq!(top["docs"], FileState::Added);
        assert_eq!(top["README.md"], FileState::Conflicted);
        assert_eq!(top["node_modules"], FileState::Ignored);
        let src = status.children_of(Path::new("/r/src"));
        assert_eq!(src["ui"], FileState::Modified);
        assert_eq!(src["lista.rs"], FileState::Renamed);
        // Inside an ignored folder, the folder itself is the answer for everything.
        let ignored = status.children_of(Path::new("/r/node_modules/left-pad"));
        assert_eq!(ignored.get(""), Some(&FileState::Ignored));
        assert!(status.children_of(Path::new("/elsewhere")).is_empty());
    }

    #[test]
    fn detached_head_has_no_branch() {
        assert_eq!(parse(b"# branch.head (detached)\0").branch, None);
    }

    #[test]
    fn reads_a_real_repository() {
        let dir = tempfile::tempdir().unwrap();
        let git = |args: &[&str]| {
            assert!(
                Command::new("git")
                    .arg("-C")
                    .arg(dir.path())
                    .args(args)
                    .env("GIT_CONFIG_GLOBAL", "/dev/null")
                    .env("GIT_CONFIG_NOSYSTEM", "1")
                    .stdout(Stdio::null())
                    .status()
                    .unwrap()
                    .success()
            )
        };
        git(&["init", "-q", "-b", "trunk"]);
        std::fs::write(dir.path().join("a.txt"), "a").unwrap();
        assert_eq!(find_root(&dir.path().join("sub/deeper")), Some(dir.path().to_path_buf()));
        let status = status(dir.path()).unwrap();
        assert_eq!(status.branch.as_deref(), Some("trunk"));
        assert_eq!(status.files, [("a.txt".to_string(), FileState::Untracked)]);
    }
}
