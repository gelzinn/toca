//! Handing files and folders to other programs.

use std::{
    ffi::{OsStr, OsString},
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

/// Opens the file at `path` in the program the desktop opens its type with: the first of
/// `kinds`, the type its name gives and then the broader ones it's a kind of, that
/// mimeapps.list names a program for, started from that program's desktop entry by
/// gtk-launch. xdg-open would read the type from what's in the file instead, and finding no
/// program for it, as for a file that came down empty from a cloud account, hands the file
/// to a web browser, which downloads it rather than show it: a type with no program is an
/// error here. xdg-open is left the files of no known type. An AppImage, which is a program
/// itself, runs when it's marked executable and no program is set for its type.
pub fn open_as(path: &Path, kinds: &[String]) -> io::Result<()> {
    let Some(first) = kinds.first() else { return open(path) };
    if !on_path("gtk-launch") {
        return open(path);
    }
    match program_for(kinds) {
        Some(program) => spawn_detached(Command::new("gtk-launch").arg(program).arg(path)),
        None if runs_itself(path, kinds) => run(path),
        None => {
            let named = crate::mime::describe(first).unwrap_or_else(|| first.clone());
            Err(io::Error::other(format!("no program is set to open {named} files")))
        }
    }
}

/// The types of a program packed in a single file, run by opening it.
const SELF_RUNNING: &[&str] = &["application/vnd.appimage", "application/x-iso9660-appimage"];

/// Whether `path`, of `kinds`, is a program in a file of its own that may run: an AppImage
/// marked executable. Other executables never run on opening, so a double click can't start
/// whatever binary or script it lands on. A cloud account's files are never executable, as
/// rclone mounts them, so none runs from there.
fn runs_itself(path: &Path, kinds: &[String]) -> bool {
    use std::os::unix::fs::PermissionsExt;
    kinds.iter().any(|kind| SELF_RUNNING.contains(&kind.as_str()))
        && std::fs::metadata(path).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
}

/// Runs the program at `path`, in its own folder.
fn run(path: &Path) -> io::Result<()> {
    let mut command = Command::new(path);
    if let Some(dir) = path.parent().filter(|dir| !dir.as_os_str().is_empty()) {
        command.current_dir(dir);
    }
    spawn_detached(&mut command)
}

/// The desktop entry of the program mimeapps.list opens the first of `kinds` it names one
/// for with, as [`open_as`] picks it.
pub fn program_for(kinds: &[String]) -> Option<String> {
    kinds.iter().find_map(|kind| default_program(kind))
}

/// The desktop entry of the program mimeapps.list opens `kind` with.
fn default_program(kind: &str) -> Option<String> {
    let output = Command::new("xdg-mime").args(["query", "default", kind]).stderr(Stdio::null()).output().ok()?;
    let program = String::from_utf8_lossy(&output.stdout).trim().to_string();
    (output.status.success() && program.ends_with(".desktop")).then_some(program)
}

/// Starts toca itself on `path`, a folder or a file to select in its folder, in a window of its
/// own, handing on the activation token the asking program gave, so the window comes to the front.
pub fn open_in_toca(path: &Path, token: &str) -> io::Result<()> {
    let mut command = Command::new(std::env::current_exe()?);
    command.arg(path);
    if !token.is_empty() {
        command.env("XDG_ACTIVATION_TOKEN", token).env("DESKTOP_STARTUP_ID", token);
    }
    spawn_detached(&mut command)
}

/// Opens a web address in the desktop's browser.
pub fn open_link(link: &str) -> io::Result<()> {
    spawn_detached(Command::new("xdg-open").arg(link))
}

/// Opens the user's terminal in `dir`: the one xdg-terminal-exec picks, which is where Omarchy
/// sets it.
pub fn open_terminal(dir: &Path) -> io::Result<()> {
    run_in_terminal(dir, &[])
}

/// Opens the user's terminal in `dir` running `command`, for what needs a person at a prompt,
/// like signing in to an account. The window stays when the command ends, until Enter, so what
/// it said last can be read. An empty `command` opens the shell.
pub fn run_in_terminal(dir: &Path, command: &[&OsStr]) -> io::Result<()> {
    let terminal = Command::new("xdg-terminal-exec").arg("--print-id").stderr(Stdio::null()).output();
    let id = terminal.ok().map(|output| String::from_utf8_lossy(&output.stdout).trim().to_string());
    let held = held(command);
    match ghostty_window(id.as_deref(), dir, &held) {
        Some(window) => spawn_or_else(window, terminal_command(dir, &held)),
        None => spawn_detached(&mut terminal_command(dir, &held)),
    }
}

/// `command` run by a shell that waits for Enter after it, its words passed as they are, never
/// read as shell.
fn held(command: &[&OsStr]) -> Vec<OsString> {
    if command.is_empty() {
        return Vec::new();
    }
    let hold = r#""$@"; printf '\n%s' 'Press Enter to close.'; read -r _"#;
    ["sh", "-c", hold, "sh"]
        .into_iter()
        .map(OsString::from)
        .chain(command.iter().map(|word| word.to_os_string()))
        .collect()
}

/// The terminal xdg-terminal-exec picks, in `dir`. Terminals that take no folder start where
/// they're started.
fn terminal_command(dir: &Path, command: &[OsString]) -> Command {
    let mut terminal = Command::new("xdg-terminal-exec");
    terminal.arg(with_path("--dir=", dir)).current_dir(dir);
    if !command.is_empty() {
        terminal.arg("--").args(command);
    }
    terminal
}

/// A window in `dir` of the Ghostty already running, when the desktop entry `id` is Ghostty's.
/// Ghostty keeps one instance for all its windows, and a window asked for on its command line,
/// as xdg-terminal-exec asks for one, opens where the instance started, whatever folder it's
/// given: only its own `+new-window` takes the folder along.
fn ghostty_window(id: Option<&str>, dir: &Path, command: &[OsString]) -> Option<Command> {
    let entry = id.and_then(|id| id.split(':').next())?;
    if !entry.ends_with("ghostty.desktop") {
        return None;
    }
    let mut window = Command::new("ghostty");
    window.arg("+new-window").arg(with_path("--working-directory=", dir)).current_dir(dir);
    if !command.is_empty() {
        window.arg("-e").args(command);
    }
    Some(window)
}

fn with_path(flag: &str, path: &Path) -> OsString {
    let mut flag = OsString::from(flag);
    flag.push(path);
    flag
}

/// Starts `first`, and `fallback` if `first` can't start or ends in failure, as
/// `ghostty +new-window` does when it can't reach Ghostty.
fn spawn_or_else(mut first: Command, mut fallback: Command) -> io::Result<()> {
    let started = first.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).process_group(0).spawn();
    let Ok(mut child) = started else { return spawn_detached(&mut fallback) };
    thread::spawn(move || {
        if !child.wait().is_ok_and(|status| status.success()) {
            let _ = spawn_detached(&mut fallback);
        }
    });
    Ok(())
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
const EDITORS: &[(&str, &[&str])] =
    &[("Cursor", &["cursor"]), ("Zed", &["zed", "zeditor"]), ("VS Code", &["code"]), ("VSCodium", &["codium"])];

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
/// Whether a program called `name` is on the PATH.
pub fn on_path(name: &str) -> bool {
    which_in(name, &std::env::var_os("PATH").unwrap_or_default()).is_some()
}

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
    let mut child =
        command.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).process_group(0).spawn()?;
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
    fn ghostty_gets_its_folder_through_a_new_window() {
        let argv = |command: Command| {
            std::iter::once(command.get_program().to_owned())
                .chain(command.get_args().map(|arg| arg.to_owned()))
                .collect::<Vec<_>>()
        };
        let dir = Path::new("/home/u/My Project");
        let ghostty = ghostty_window(Some("com.mitchellh.ghostty.desktop"), dir, &[]).unwrap();
        assert_eq!(ghostty.get_current_dir(), Some(dir));
        assert_eq!(argv(ghostty), ["ghostty", "+new-window", "--working-directory=/home/u/My Project"]);
        assert!(ghostty_window(Some("foot.desktop"), dir, &[]).is_none());
        assert!(ghostty_window(None, dir, &[]).is_none());
        let fallback = terminal_command(dir, &[]);
        assert_eq!(fallback.get_current_dir(), Some(dir));
        assert_eq!(argv(fallback), ["xdg-terminal-exec", "--dir=/home/u/My Project"]);
    }

    #[test]
    fn a_command_runs_held_open_with_its_words_as_they_are() {
        let argv = |command: Command| command.get_args().map(|arg| arg.to_owned()).collect::<Vec<_>>();
        let dir = Path::new("/home/u");
        let words = ["rclone", "config", "reconnect", "it's mine:"].map(OsStr::new);
        let held = held(&words);
        assert_eq!(&held[..2], ["sh", "-c"]);
        assert_eq!(&held[3..], ["sh", "rclone", "config", "reconnect", "it's mine:"]);
        let ghostty = argv(ghostty_window(Some("com.mitchellh.ghostty.desktop"), dir, &held).unwrap());
        assert_eq!(ghostty[2], "-e");
        assert_eq!(&ghostty[3..], &held[..]);
        let fallback = argv(terminal_command(dir, &held));
        assert_eq!(fallback[1], "--");
        assert_eq!(&fallback[2..], &held[..]);
        assert!(super::held(&[]).is_empty());
    }

    #[test]
    fn only_an_executable_appimage_runs_itself() {
        let dir = tempfile::tempdir().unwrap();
        let appimage = vec!["application/vnd.appimage".to_string(), "application/x-executable".to_string()];
        let binary = vec!["application/x-executable".to_string()];
        program(dir.path(), "app.AppImage", 0o755);
        program(dir.path(), "plain.AppImage", 0o644);
        program(dir.path(), "tool", 0o755);
        assert!(runs_itself(&dir.path().join("app.AppImage"), &appimage));
        assert!(!runs_itself(&dir.path().join("plain.AppImage"), &appimage));
        assert!(!runs_itself(&dir.path().join("tool"), &binary));
        assert!(!runs_itself(&dir.path().join("gone.AppImage"), &appimage));
        assert!(!runs_itself(dir.path(), &appimage));
    }

    #[test]
    fn an_appimage_runs_in_its_own_folder() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("app.AppImage");
        std::fs::write(&path, "#!/bin/sh\npwd > ran\n").unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        run(&path).unwrap();
        let ran = dir.path().join("ran");
        for _ in 0..100 {
            if std::fs::read_to_string(&ran).is_ok_and(|text| !text.is_empty()) {
                break;
            }
            thread::sleep(std::time::Duration::from_millis(20));
        }
        let ran = std::fs::read_to_string(&ran).unwrap();
        assert_eq!(Path::new(ran.trim()).canonicalize().unwrap(), dir.path().canonicalize().unwrap());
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
