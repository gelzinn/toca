//! The status bar: what's in the folder or selected, and what a copy is doing.

use gpui::{Animation, AnimationExt, ease_in_out};

use super::*;

impl Browser {
    /// What the list is narrowed to beyond hidden files: the type picked in the toolbar, or
    /// the chooser's filter.
    fn narrowing(&self) -> Option<String> {
        (self.filter != Filter::All).then(|| self.filter.label().to_string()).or_else(|| self.pick_narrowing())
    }

    /// With several selected, how many and what they hold: files by their size, and folders
    /// once counted.
    fn several_line(&self) -> Option<String> {
        if self.chosen.is_empty() {
            return None;
        }
        let chosen: HashSet<&Path> = self.chosen.iter().map(PathBuf::as_path).collect();
        let size: u64 = (0..self.row_count())
            .filter_map(|row| self.row_entry(row))
            .filter(|e| chosen.contains(e.path.as_path()))
            .map(|e| if e.is_dir() { self.folder_sizes.get(&e.path).copied().unwrap_or(0) } else { e.size })
            .sum();
        Some(format!("{} selected  ·  {}", self.chosen.len(), fmt::size(size)))
    }

    pub(super) fn render_status(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.global::<Theme>();
        let left = match self.results() {
            _ if let Some(computer) = &self.computer => match computer.drives.len() {
                _ if computer.loading => "Loading…".to_string(),
                1 => "1 drive".to_string(),
                n => format!("{n} drives"),
            },
            Some(search) => {
                let mut left = match search.hits.len() {
                    1 => "1 result".to_string(),
                    n => format!("{n} results"),
                };
                if search.hits.len() >= search::Options::default().limit {
                    left.push_str(" (showing the first)");
                }
                if search.running {
                    left = format!("Searching…  {left}");
                }
                left
            }
            None if self.loading => "Loading…".to_string(),
            None if let Some(label) = self.narrowing() => {
                let shown = self.entries.iter().filter(|e| self.show_hidden || !e.hidden).count();
                format!("{} of {shown}  ·  {label}", self.visible.len())
            }
            None => {
                let hidden = self.entries.len() - self.visible.len();
                let mut left = match self.visible.len() {
                    1 => "1 item".to_string(),
                    n => format!("{n} items"),
                };
                if hidden > 0 {
                    left.push_str(&format!(", {hidden} hidden"));
                }
                left
            }
        };
        let listing = self.computer.is_none() && self.results().is_none();
        let kept = listing.then(|| crate::keeping::of(&self.dir, cx)).flatten().map(|(kept, report)| {
            let (state, alarm) = crate::keeping::state(&report);
            let color = if alarm { theme.error } else { theme.muted };
            div().flex_shrink_0().text_color(color).child(format!("Kept in {}  ·  {state}", kept.service))
        });
        let drive = self.selected_drive().map(|drive| {
            let place = drive.mount.display().to_string();
            match drive.space {
                Some(space) => format!("{place}  ·  {} used ({:.0}%)", fmt::size(space.used), space.fraction() * 100.),
                None => place,
            }
        });
        let ops = self.ops.read(cx);
        let job = ops.job_line().or_else(|| self.fetch_line());
        let notice = ops.notice.clone();
        let stop = job.is_some().then(|| {
            div()
                .id("stop-job")
                .flex_shrink_0()
                .px_1p5()
                .rounded(theme.small_radius())
                .border_1()
                .border_color(theme.border)
                .text_color(theme.fg)
                .cursor_pointer()
                .hover(|s| s.bg(theme.hover))
                .on_click(cx.listener(|this, _, _, cx| this.stop_job(cx)))
                .child("Stop  Esc")
        });
        let right =
            job.as_ref().map(|(line, _)| line.clone().into()).or(notice).or(drive.map(Into::into)).unwrap_or_else(
                || {
                    if let Some(several) = self.several_line() {
                        return several.into();
                    }
                    self.selected_entry()
                        .map(|e| match self.results() {
                            Some(_) => e.path.strip_prefix(&self.dir).unwrap_or(&e.path).display().to_string(),
                            None if e.is_dir() => e.name.clone(),
                            None => format!("{}  ·  {}", e.name, fmt::size(e.size)),
                        })
                        .unwrap_or_default()
                        .into()
                },
            );
        // While the folder, the drives or a search are still coming, or a job whose size isn't
        // known goes on, a short bar runs along the edge of the list: a copy's own bar, which
        // says how far it is, takes its place.
        let busy = match (&self.computer, self.results()) {
            (Some(computer), _) => computer.loading,
            (None, Some(search)) => search.running,
            (None, None) => self.loading,
        };
        let sweep = job.as_ref().map_or(busy, |(_, fraction)| fraction.is_none()).then(|| {
            let run = Animation::new(Duration::from_millis(1100)).repeat().with_easing(ease_in_out);
            div().absolute().top_0().left_0().right_0().h(px(2.)).overflow_hidden().child(
                div().absolute().top_0().h_full().w(relative(0.25)).bg(theme.accent).with_animation(
                    "loading",
                    run,
                    |bar, done| bar.left(relative(-0.25 + 1.25 * done)),
                ),
            )
        });
        let bar = job
            .and_then(|(_, fraction)| fraction)
            .map(|fraction| div().absolute().top_0().left_0().h(px(2.)).w(relative(fraction)).bg(theme.accent));
        div()
            .relative()
            .h(px(28.))
            .px_3()
            .flex()
            .items_center()
            .justify_between()
            .gap_4()
            .flex_shrink_0()
            .text_size(px(12.))
            .text_color(theme.muted)
            .children(bar)
            .children(sweep)
            .child(div().flex_shrink_0().flex().gap_4().child(left).children(kept))
            .child(
                div()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(div().min_w_0().truncate().child(right))
                    .children(stop),
            )
    }
}
