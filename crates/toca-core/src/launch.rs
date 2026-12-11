//! Handing files and folders to other programs.

use std::{
    io,
    os::unix::process::CommandExt,
    path::Path,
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
pub fn open_with(program: &str, path: &Path) -> io::Result<()> {
    spawn_detached(Command::new(program).arg(path))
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
