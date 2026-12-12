//! What git says about the folder's files.

use super::*;

impl Browser {
    /// Asks git about the folder's repository, after every read of the folder: a file saved or
    /// a commit made in a terminal shows on the next change the folder sees.
    pub(super) fn refresh_git(&mut self, cx: &mut Context<Self>) {
        if !prefs::get(cx).git_status || self.in_cloud {
            self._git = None;
            self.git = None;
            self.git_states.clear();
            return;
        }
        let dir = self.dir.clone();
        self._git = Some(cx.spawn(async move |this, cx| {
            let status =
                cx.background_spawn(async move { git::find_root(&dir).and_then(|root| git::status(&root).ok()) }).await;
            this.update(cx, |this, cx| {
                this.git_states = status.as_ref().map(|s| s.children_of(&this.dir)).unwrap_or_default();
                this.git = status;
                cx.notify();
            })
            .ok();
        }));
    }

    pub(super) fn git_state(&self, name: &str) -> Option<FileState> {
        self.git_states.get("").or_else(|| self.git_states.get(name)).copied()
    }
}

pub(super) fn git_color(state: FileState, theme: &Theme) -> Hsla {
    match state {
        FileState::Conflicted | FileState::Deleted => theme.error,
        FileState::Modified => theme.hue(Hue::Yellow),
        FileState::Renamed => theme.hue(Hue::Blue),
        FileState::Added | FileState::Untracked => theme.hue(Hue::Green),
        FileState::Ignored => theme.muted,
    }
}
