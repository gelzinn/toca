//! Counting what folders hold, when the preference for it is on.

use super::*;

/// The counts started for the folder open now. Dropping it, as leaving the folder does, stops
/// them midway and lets their results go; the folders below them counted by then are saved.
pub(super) struct SizeJob {
    stop: Arc<AtomicBool>,
    counts: smol::channel::Sender<(PathBuf, Option<u64>)>,
    _task: Task<()>,
}

impl Drop for SizeJob {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        sizes::save();
    }
}

impl Browser {
    /// A preference changed, perhaps in another tab: what it governs starts or stops here too.
    pub(super) fn apply_prefs(&mut self, cx: &mut Context<Self>) {
        if !prefs::get(cx).folder_sizes {
            self.forget_sizes();
        }
        self.count_folders(cx);
        self.refresh_git(cx);
        cx.notify();
    }

    /// Gives each folder on screen what it held last time at once, and counts again, all at
    /// the same time, those not counted since this folder was opened. A new listing of the same
    /// folder only adds the folders that are new, so one that keeps changing doesn't keep a big
    /// count from finishing.
    pub(super) fn count_folders(&mut self, cx: &mut Context<Self>) {
        if !prefs::get(cx).folder_sizes || self.computer.is_some() {
            self.forget_sizes();
            return;
        }
        let mut wanted = Vec::new();
        let mut recalled = false;
        {
            let remembered = sizes::remembered();
            for &ix in &self.visible {
                let entry = &self.entries[ix];
                if !entry.is_dir()
                    || entry.symlink
                    || self.counted.contains(&entry.path)
                    || self.counting.contains(&entry.path)
                {
                    continue;
                }
                if !self.folder_sizes.contains_key(&entry.path)
                    && let Some(size) = remembered.get(&entry.path)
                {
                    self.folder_sizes.insert(entry.path.clone(), size);
                    recalled = true;
                }
                // A folder in a cloud account counted a little while ago isn't listed again:
                // that asks the service for every file below it.
                if self.in_cloud && remembered.fresh_in_cloud(&entry.path) {
                    self.counted.insert(entry.path.clone());
                    continue;
                }
                wanted.push(entry.path.clone());
            }
        }
        // Ordered by size, the list takes the remembered sizes now and moves once more, when
        // the counts are all in, rather than with each.
        if recalled && layout::saved(cx).sort.key == SortKey::Size {
            self.resort(cx);
        }
        if wanted.is_empty() {
            return;
        }
        self.counting.extend(wanted.iter().cloned());
        let job = match &self.sizing {
            Some(job) => job,
            None => self.sizing.insert(Self::size_job(cx)),
        };
        let counts = job.counts.clone();
        let hand = move |folder, size| {
            let _ = counts.try_send((folder, size));
        };
        if self.in_cloud {
            sizes::spawn_cloud(self.dir.clone(), wanted, job.stop.clone(), hand);
        } else {
            sizes::spawn(wanted, job.stop.clone(), move |folder, size| hand(folder, Some(size)));
        }
    }

    /// Takes the counts in as they come, all those that came in together at once, so a hundred
    /// small folders counted in the same moment redraw the list once.
    fn size_job(cx: &mut Context<Self>) -> SizeJob {
        let (counts, arriving) = smol::channel::unbounded::<(PathBuf, Option<u64>)>();
        let task = cx.spawn(async move |this, cx| {
            while let Ok(first) = arriving.recv().await {
                let mut batch = vec![first];
                while let Ok(next) = arriving.try_recv() {
                    batch.push(next);
                }
                if this.update(cx, |this, cx| this.take_counts(batch, cx)).is_err() {
                    return;
                }
            }
        });
        SizeJob { stop: Arc::new(AtomicBool::new(false)), counts, _task: task }
    }

    /// Takes the counts in; a folder whose count failed, as a cloud account's listing can, keeps
    /// what it held last time, or shows nothing.
    fn take_counts(&mut self, batch: Vec<(PathBuf, Option<u64>)>, cx: &mut Context<Self>) {
        for (folder, size) in batch {
            self.counting.remove(&folder);
            if let Some(size) = size {
                self.folder_sizes.insert(folder.clone(), size);
            }
            self.counted.insert(folder);
        }
        if self.counting.is_empty() {
            sizes::save();
            if layout::saved(cx).sort.key == SortKey::Size {
                self.resort(cx);
            }
        }
        cx.notify();
    }

    /// Stops the counts midway and forgets the sizes shown, for another folder or with the
    /// preference off. What was counted stays remembered for next time.
    pub(super) fn forget_sizes(&mut self) {
        self.sizing = None;
        self.counting.clear();
        self.counted.clear();
        self.folder_sizes.clear();
    }

    /// What a folder holds, for the list: nothing with the preference off or when it couldn't be
    /// counted, and an ellipsis until it's known.
    pub(super) fn folder_size_text(&self, entry: &Entry, cx: &App) -> Option<String> {
        if !prefs::get(cx).folder_sizes || entry.symlink {
            return None;
        }
        match self.folder_sizes.get(&entry.path) {
            Some(size) => Some(fmt::size(*size)),
            None if self.counted.contains(&entry.path) => None,
            None => Some("…".to_string()),
        }
    }
}
