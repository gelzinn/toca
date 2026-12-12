//! Folders put in the sidebar's Bookmarks, and taken out: from the menu, Ctrl+D, or a drag onto
//! the sidebar. They're GTK's bookmarks, so other file managers and file choosers list them too.

use toca_core::places;

use super::{menus::MenuBuilder, *};

impl Browser {
    /// Ctrl+D: the folders selected go in Bookmarks, or with none selected, the open folder.
    pub(super) fn bookmark_selected(&mut self, cx: &mut Context<Self>) {
        if self.computer.is_some() {
            return;
        }
        let folders: Vec<PathBuf> = self.selected_paths().into_iter().filter(|path| path.is_dir()).collect();
        let folders = if folders.is_empty() { vec![self.dir.clone()] } else { folders };
        self.bookmark(folders, cx);
    }

    /// Puts `paths` in Bookmarks, those that are folders, and says how it went.
    pub fn bookmark(&mut self, paths: Vec<PathBuf>, cx: &mut Context<Self>) {
        let folders: Vec<PathBuf> = paths.into_iter().filter(|path| path.is_dir()).collect();
        if folders.is_empty() {
            return self.flash("Only folders go in Bookmarks", cx);
        }
        // The folders under Places show there; a bookmark for one would only be left out.
        let placed = cx.global::<icons::PlaceFolders>().0.iter().map(|(path, _)| path.clone()).collect::<Vec<_>>();
        let (in_places, folders): (Vec<PathBuf>, Vec<PathBuf>) =
            folders.into_iter().partition(|dir| placed.contains(dir) || *dir == places::home());
        let mut added = Vec::new();
        for dir in &folders {
            match places::add_bookmark(dir) {
                Ok(true) => added.push(dir.clone()),
                Ok(false) => {}
                Err(error) => return self.flash(format!("Couldn't change the bookmarks: {error}"), cx),
            }
        }
        let message = match (added.as_slice(), folders.as_slice(), in_places.as_slice()) {
            ([one], _, _) => format!("Added {} to Bookmarks", name_of(one)),
            ([_, ..], _, _) => format!("Added {} folders to Bookmarks", added.len()),
            ([], [one], _) => format!("{} is in Bookmarks already", name_of(one)),
            ([], [_, ..], _) => "They're in Bookmarks already".to_string(),
            ([], [], [one]) => format!("{} is in Places already", name_of(one)),
            ([], [], _) => "They're in Places already".to_string(),
        };
        self.flash(message, cx);
    }

    pub(super) fn unbookmark(&mut self, dir: PathBuf, cx: &mut Context<Self>) {
        match places::remove_bookmark(&dir) {
            Ok(_) => self.flash(format!("Took {} out of Bookmarks", name_of(&dir)), cx),
            Err(error) => self.flash(format!("Couldn't change the bookmarks: {error}"), cx),
        }
    }

    /// The menu's entry that puts `dir` in Bookmarks, or takes it out when it's there.
    pub(super) fn bookmark_entry(menu: &mut MenuBuilder, dir: PathBuf) {
        if places::is_bookmarked(&dir) {
            menu.entry("Remove from Bookmarks", None, move |this, _, cx| this.unbookmark(dir.clone(), cx));
        } else {
            menu.entry("Add to Bookmarks", Some("Ctrl+D"), move |this, _, cx| this.bookmark(vec![dir.clone()], cx));
        }
    }
}

fn name_of(path: &Path) -> String {
    path.file_name().map_or_else(|| path.display().to_string(), |name| name.to_string_lossy().into_owned())
}
