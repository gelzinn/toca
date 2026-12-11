//! Handing files and folders to other programs.

use std::{
    ffi::OsStr,
    io,
    os::unix::process::CommandExt,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    thread,
};

/// Opens a file with the desktop's default application for its type.
pub fn open(path: &Path) -> io::Result<()> {
    spawn_detached(Command::new("xdg-open").arg(path))
}

/// Opens the user's terminal in `dir`, through Omarchy's own launcher for it.
pub fn open_terminal(dir: &Path) -> io::Result<()> {
    spawn_detached(Command::new("xdg-terminal-exec").arg(format!("--dir={}", dir.display())))
}

/// Runs `program` with `path` as its only argument, for editors like `cursor` or `zed`.
pub fn open_with(program: &Path, path: &Path) -> io::Result<()> {
    spawn_detached(Command::new(program).arg(path))
}

/// An editor that can open a folder as a project, found on this machine.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Editor {
    pub name: &'static str,
    pub program: PathBuf,
}

/// Window editors a developer opens a project in, in order of preference: the first one
/// installed is the one the keyboard shortcut uses.
const EDITORS: &[(&str, &[&str])] = &[
    ("Cursor", &["cursor"]),
    ("Zed", &["zed", "zeditor"]),
    ("VS Code", &["code"]),
    ("VSCodium", &["codium"]),
];

/// The editors from [`EDITORS`] found on `$PATH`.
pub fn editors() -> Vec<Editor> {
    let path = std::env::var_os("PATH").unwrap_or_default();
    editors_in(&path)
}

fn editors_in(path: &OsStr) -> Vec<Editor> {
    EDITORS
        .iter()
        .filter_map(|(name, programs)| {
            let program = programs.iter().find_map(|p| which_in(p, path))?;
            Some(Editor { name, program })
        })
        .collect()
}

/// The first executable called `name` in the directories of `path`.
fn which_in(name: &str, path: &OsStr) -> Option<PathBuf> {
    use std::os::unix::fs::PermissionsExt;
    std::env::split_paths(path).map(|dir| dir.join(name)).find(|candidate| {
        std::fs::metadata(candidate).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
    })
}

/// Opens `path` in the editor picked in Omarchy's settings, which may be a terminal editor
/// like nvim: Omarchy's launcher knows to give that one a terminal.
pub fn open_in_omarchy_editor(path: &Path) -> io::Result<()> {
    spawn_detached(Command::new("omarchy-launch-editor").arg(path))
}

/// The editor picked in Omarchy's settings, by name, when there is one.
pub fn omarchy_editor() -> Option<String> {
    let path = std::env::var_os("PATH").unwrap_or_default();
    which_in("omarchy-launch-editor", &path)?;
    let state = std::env::var_os("XDG_STATE_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .unwrap_or_else(|| crate::places::home().join(".local/state"));
    let name = std::fs::read_to_string(state.join("omarchy/defaults/editor")).ok()?;
    let name = name.lines().next()?.trim().to_string();
    (!name.is_empty()).then_some(name)
}

/// Starts a program that outlives nothing of ours: its own process group, so a Ctrl+C in the
/// terminal that launched toca doesn't reach it, and no inherited stdio. A thread waits for it,
/// or every program opened would stay a zombie until toca exits.
fn spawn_detached(command: &mut Command) -> io::Result<()> {
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0)
        .spawn()?;
    thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn program(dir: &Path, name: &str, mode: u32) {
        let path = dir.join(name);
        std::fs::write(&path, "#!/bin/sh\n").unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(mode)).unwrap();
    }

    #[test]
    fn finds_installed_editors_in_preference_order() {
        let a = tempfile::tempdir().unwrap();
        let b = tempfile::tempdir().unwrap();
        program(a.path(), "zeditor", 0o755);
        program(b.path(), "code", 0o755);
        // Not executable, so not an editor that can be run.
        program(b.path(), "cursor", 0o644);
        let path = std::env::join_paths([a.path(), b.path()]).unwrap();
        let found = editors_in(&path);
        let names: Vec<_> = found.iter().map(|e| e.name).collect();
        assert_eq!(names, ["Zed", "VS Code"]);
        assert_eq!(found[0].program, a.path().join("zeditor"));
    }
}
