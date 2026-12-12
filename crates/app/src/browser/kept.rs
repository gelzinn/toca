//! A folder's menu entries for keeping it in a cloud account, and what they do.

use toca_core::{
    cloud::{self, Status},
    keep::{self, Kept},
};

use super::{menus::MenuBuilder, *};
use crate::keeping;

impl Browser {
    /// One "Keep in" entry for each account `folder` can be kept in, or, once it's kept,
    /// entries to send it now and to stop keeping it.
    /// They're a block of their own in the menu.
    pub(super) fn keep_entries(menu: &mut MenuBuilder, folder: PathBuf, cx: &App) {
        menu.block(|menu| Self::keep_block(menu, folder, cx));
    }

    fn keep_block(menu: &mut MenuBuilder, folder: PathBuf, cx: &App) {
        // A folder inside a kept one names the kept folder the entries are for.
        if let Some(kept) = keeping::holding(&folder, cx) {
            let service = kept.service.clone();
            let named = match kept.folder == folder {
                true => String::new(),
                false => kept.folder.file_name().map(|name| format!("{} ", name.to_string_lossy())).unwrap_or_default(),
            };
            let sending = kept.clone();
            menu.entry(format!("Send {named}to {service} Now"), None, move |this, _, cx| {
                this.send_kept(sending.clone(), cx)
            });
            menu.entry(format!("Stop Keeping {named}in {service}"), None, move |this, _, cx| {
                this.stop_keeping(kept.clone(), cx)
            });
            return;
        }
        // The file chooser a program opened has no accounts to keep a folder in.
        let Some(known) = cx.try_global::<cloud_mounts::Known>() else { return };
        let Some(Some(rclone)) = &known.rclone else { return };
        let kept = cx.try_global::<keeping::Keeping>().map(|keeping| keeping.kept.clone()).unwrap_or_default();
        for remote in &rclone.remotes {
            let signed_in = matches!(known.statuses.get(&remote.name), Some(Status::SignedIn { .. }));
            if !signed_in || keep::refusal(&folder, remote, &kept).is_some() {
                continue;
            }
            let (remote, all, folder) = (remote.clone(), rclone.remotes.clone(), folder.clone());
            menu.entry(format!("Keep in {}", cloud::label(&remote, &all)), None, move |this, _, cx| {
                this.keep_in(folder.clone(), remote.clone(), all.clone(), cx)
            });
        }
    }

    fn keep_in(&mut self, folder: PathBuf, remote: cloud::Remote, all: Vec<cloud::Remote>, cx: &mut Context<Self>) {
        let name = folder.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
        self.flash(format!("Keeping {name} in {}…", cloud::label(&remote, &all)), cx);
        let said = keeping::keep(folder, remote, all, cx);
        self.say_when_done(said, cx);
    }

    fn send_kept(&mut self, kept: Kept, cx: &mut Context<Self>) {
        let said = keeping::send_now(kept, cx);
        self.say_when_done(said, cx);
    }

    fn stop_keeping(&mut self, kept: Kept, cx: &mut Context<Self>) {
        let said = keeping::stop(kept, cx);
        self.say_when_done(said, cx);
    }

    fn say_when_done(&mut self, said: Task<String>, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let said = said.await;
            this.update(cx, |this, cx| this.flash(said, cx)).ok();
        })
        .detach();
    }
}
