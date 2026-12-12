//! The menu entries that reach a cloud account's trash: its files on a sheet, where toca can
//! list them, and the service's own page for it.

use toca_core::{
    cloud::{self, Remote},
    cloud_trash,
};

use super::{menus::MenuBuilder, *};
use crate::cloud_mounts;

impl Browser {
    /// The entries for the trash of the account mounted at `point`, as a block of their own.
    pub(super) fn cloud_trash_entries(menu: &mut MenuBuilder, point: &Path, cx: &App) {
        let Some(name) = cloud::mounted_at(point) else { return };
        let Some((remote, all)) = account(&name, cx) else { return };
        menu.block(|menu| Self::trash_entries(menu, &remote, &all, false));
    }

    /// In toca's own trash: an entry for each account's trash.
    pub(super) fn every_cloud_trash(menu: &mut MenuBuilder, cx: &App) {
        let Some(known) = cx.try_global::<cloud_mounts::Known>() else { return };
        let Some(Some(rclone)) = &known.rclone else { return };
        menu.block(|menu| {
            for remote in &rclone.remotes {
                Self::trash_entries(menu, remote, &rclone.remotes, true);
            }
        });
    }

    /// `named` says whose trash each entry is for, among the trash of several accounts.
    fn trash_entries(menu: &mut MenuBuilder, remote: &Remote, all: &[Remote], named: bool) {
        let label = cloud::label(remote, all);
        if cloud_trash::lists(remote) {
            let name = remote.name.clone();
            let entry = if named { format!("Show {label}'s Trash") } else { "Show Trash".into() };
            menu.entry(entry, None, move |_, _, cx| cx.emit(BrowserEvent::ShowCloudTrash(name.clone())));
        } else if let Some((page, straight)) = cloud_trash::site(remote) {
            let entry = if named { format!("Open {label}'s Trash in Browser") } else { "Open Trash in Browser".into() };
            menu.entry(entry, None, move |this, _, cx| match launch::open_link(page) {
                Ok(()) if !straight => {
                    this.flash(format!("Opened {label} in your browser: its trash is in the list on the left"), cx)
                }
                Ok(()) => {}
                Err(_) => this.flash("Couldn't open your browser", cx),
            });
        }
    }
}

impl Browser {
    /// Notes whether the folder is in a Google Drive account, as the accounts rclone has are
    /// known: on opening the folder, and once they are, when toca starts in one.
    pub(super) fn note_drive(&mut self, cx: &App) {
        self.in_drive = self.in_cloud
            && toca_core::cloud::holding(&self.dir)
                .and_then(|(name, _)| account(&name, cx))
                .is_some_and(|(remote, _)| remote.kind == "drive");
    }
}

/// The account rclone calls `name`, with all the others.
pub(super) fn account(name: &str, cx: &App) -> Option<(Remote, Vec<Remote>)> {
    let known = cx.try_global::<cloud_mounts::Known>()?;
    let rclone = known.rclone.as_ref()?.as_ref()?;
    let remote = rclone.remotes.iter().find(|remote| remote.name == name)?;
    Some((remote.clone(), rclone.remotes.clone()))
}
