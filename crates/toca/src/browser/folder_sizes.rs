//! Counting what folders hold, when the preference for it is on.

use super::*;

/// Folders being counted. Dropping it, as leaving the folder does, stops the count midway.
pub(super) struct SizeJob {
    stop: Arc<AtomicBool>,
    _task: Task<()>,
}

impl Drop for SizeJob {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

impl Browser {
    /// A preference changed, perhaps in another tab: what it governs starts or stops here too.
    pub(super) fn apply_prefs(&mut self, cx: &mut Context<Self>) {
        if !prefs::get(cx).folder_sizes {
            self.folder_sizes.clear();
        }
        self.count_folders(cx);
        self.refresh_git(cx);
        cx.notify();
    }

    /// Queues the folders on screen that aren't counted yet, and counts the queue one folder
    /// after another. A new listing of the same folder adds to the queue rather than starting
    /// over, so a folder that keeps changing doesn't keep a big count from finishing.
    pub(super) fn count_folders(&mut self, cx: &mut Context<Self>) {
        if !prefs::get(cx).folder_sizes || self.computer.is_some() {
            self.stop_counting();
            return;
        }
        for &ix in &self.visible {
            let entry = &self.entries[ix];
            if entry.is_dir()
                && !entry.symlink
                && !self.folder_sizes.contains_key(&entry.path)
                && self.counting.as_ref() != Some(&entry.path)
                && !self.size_queue.contains(&entry.path)
            {
                self.size_queue.push_back(entry.path.clone());
            }
        }
        if self.sizing.is_some() || self.size_queue.is_empty() {
            return;
        }
        let stop = Arc::new(AtomicBool::new(false));
        let task = cx.spawn({
            let stop = stop.clone();
            async move |this, cx| {
                loop {
                    let next = this.update(cx, |this, cx| {
                        this.counting = this.size_queue.pop_front();
                        if this.counting.is_none() {
                            this.sizing = None;
                            // The order by size waits for the counts rather than moving with each.
                            if layout::saved(cx).sort.key == SortKey::Size {
                                this.resort(cx);
                            }
                        }
                        this.counting.clone()
                    });
                    let Ok(Some(folder)) = next else { return };
                    let size = cx
                        .background_spawn({
                            let (folder, stop) = (folder.clone(), stop.clone());
                            async move { listing::folder_size(&folder, &stop) }
                        })
                        .await;
                    let Some(size) = size else { return };
                    let counted = this.update(cx, |this, cx| {
                        this.counting = None;
                        this.folder_sizes.insert(folder, size);
                        cx.notify();
                    });
                    if counted.is_err() {
                        return;
                    }
                }
            }
        });
        self.sizing = Some(SizeJob { stop, _task: task });
    }

    /// Stops the count midway and forgets what was waiting for it.
    pub(super) fn stop_counting(&mut self) {
        self.sizing = None;
        self.counting = None;
        self.size_queue.clear();
    }

    /// What a folder holds, for the list: nothing with the preference off, an ellipsis until
    /// it's counted.
    pub(super) fn folder_size_text(&self, entry: &Entry, cx: &App) -> Option<String> {
        if !prefs::get(cx).folder_sizes || entry.symlink {
            return None;
        }
        Some(self.folder_sizes.get(&entry.path).map_or_else(|| "…".to_string(), |size| fmt::size(*size)))
    }
}
