//! Mounting and unmounting drives from the sidebar, and the drives it lists that aren't mounted.

use std::{
    path::{Path, PathBuf},
    process::Command,
    time::Duration,
};

use gpui::{AppContext, Context, SharedString, Task};
use toca_core::drives::{self, Unmounted};

use super::Workspace;

/// Long enough for the folder views that left a drive to let go of it before it's unmounted.
const LET_GO: Duration = Duration::from_millis(300);

#[derive(Default)]
pub(super) struct DriveWork {
    /// The drives with a filesystem that aren't mounted, while the sidebar lists them.
    pub unmounted: Vec<Unmounted>,
    /// The drive being mounted, so another click on it doesn't mount it again.
    mounting: Option<PathBuf>,
    _list: Option<Task<()>>,
}

impl Workspace {
    /// Lists the drives that aren't mounted again, off the window's thread: for Settings, which
    /// always shows them, and the sidebar, when asked to.
    pub(super) fn load_unmounted(&mut self, cx: &mut Context<Self>) {
        let found = cx.background_spawn(async { drives::unmounted() });
        self.drives._list = Some(cx.spawn(async move |this, cx| {
            let found = found.await;
            this.update(cx, |this, cx| {
                this.drives.unmounted = found;
                this.share_lists(cx);
                cx.notify();
            })
            .ok();
        }));
    }

    /// Mounts a drive, and opens it in the tab in front when `open`. An encrypted one is
    /// unlocked first, with the passphrase it asks for.
    pub(super) fn mount(&mut self, drive: Unmounted, open: bool, cx: &mut Context<Self>) {
        if self.drives.mounting.is_some() || self.unlock.is_some() {
            return;
        }
        if drive.locked {
            return self.ask_passphrase(drive, open, false, cx);
        }
        self.drives.mounting = Some(drive.device.clone());
        let label = drive.label;
        self.flash(format!("Mounting {label}…"), cx);
        let device = drive.device;
        let run = cx.background_spawn({
            let device = device.clone();
            async move { run(drives::mount_command(&device)) }
        });
        cx.spawn(async move |this, cx| {
            let result = run.await;
            this.update(cx, |this, cx| {
                this.drives.mounting = None;
                match result.map(|()| drives::mounted_at(&device)) {
                    Ok(Some(point)) if open => this.open_in_front(point, cx),
                    Ok(_) => this.flash(format!("Mounted {label}"), cx),
                    Err(why) => this.flash(format!("Couldn't mount {label}: {why}"), cx),
                }
            })
            .ok();
        })
        .detach();
    }

    /// Unmounts the drive at `point`, and locks it again when it was an encrypted one unlocked.
    /// The views inside it go to the Computer view first, as an open folder keeps a drive busy.
    pub(super) fn unmount(&mut self, point: PathBuf, label: String, cx: &mut Context<Self>) {
        for tab in &self.tabs {
            tab.browser.update(cx, |browser, cx| {
                if !browser.showing_computer() && browser.dir().starts_with(&point) {
                    browser.show_computer(cx);
                }
            });
        }
        self.flash(format!("Unmounting {label}…"), cx);
        let timer = cx.background_executor().timer(LET_GO);
        let run = cx.background_spawn(async move {
            let lock = drives::lock_after_unmount(&point);
            timer.await;
            run(drives::unmount_command(&point))?;
            // Unmounted, it can't be locked only when something else still holds it open; it's
            // unmounted either way, as asked.
            if let Some(lock) = lock
                && let Err(why) = run(lock)
            {
                log::warn!("couldn't lock {} again: {why}", point.display());
            }
            Ok::<(), String>(())
        });
        cx.spawn(async move |this, cx| {
            let result = run.await;
            this.update(cx, |this, cx| match result {
                Ok(()) => this.flash(format!("Unmounted {label}"), cx),
                Err(why) => this.flash(format!("Couldn't unmount {label}: {why}"), cx),
            })
            .ok();
        })
        .detach();
    }

    fn open_in_front(&mut self, dir: PathBuf, cx: &mut Context<Self>) {
        self.close_settings(cx);
        self.active_browser().update(cx, |browser, cx| browser.navigate(dir, cx));
        self.focus_active = true;
        cx.notify();
    }

    /// A line in the status bar of the tab in front.
    pub(super) fn flash(&self, text: impl Into<SharedString>, cx: &mut Context<Self>) {
        let text = text.into();
        self.active_browser().update(cx, |browser, cx| browser.flash(text, cx));
    }
}

/// Runs a mount or unmount to its end: udisks returns once the drive is mounted or let go, or
/// once the desktop's password prompt is answered.
fn run(mut command: Command) -> Result<(), String> {
    let program = Path::new(command.get_program()).to_path_buf();
    match command.output() {
        Ok(output) if output.status.success() => Ok(()),
        Ok(output) => Err(drives::failure(&String::from_utf8_lossy(&output.stderr))),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            Err(format!("{} isn't installed", program.display()))
        }
        Err(error) => Err(error.to_string()),
    }
}
