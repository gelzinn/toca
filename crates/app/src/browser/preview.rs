//! The preview of the selection, beside the list.

use std::sync::atomic::AtomicU64;

use toca_core::cloud;

use super::*;

/// Moving through a list with the arrow held down doesn't read every file it passes: the
/// preview waits for the selection to rest.
pub(super) const PREVIEW_DELAY: Duration = Duration::from_millis(70);
/// Longer in a cloud account, where what's read comes from the service.
const CLOUD_PREVIEW_DELAY: Duration = Duration::from_millis(350);
/// The biggest file in a cloud account brought down whole for its picture.
const CLOUD_PREVIEW_MAX: u64 = 64 * 1024 * 1024;
/// How often the pane shows how far bringing a preview down has got.
const TICK: Duration = Duration::from_millis(120);

/// A cloud file's preview: what it needs is brought down through the account's mount into
/// rclone's cache, and read from there, so nothing is saved anywhere of the user's.
pub(super) enum CloudPreview {
    Bringing {
        path: PathBuf,
        total: u64,
        done: Arc<AtomicU64>,
    },
    /// Down whole, so its picture is made without asking the service.
    Down(PathBuf),
    Failed(PathBuf, String),
}

impl CloudPreview {
    fn path(&self) -> &Path {
        match self {
            Self::Bringing { path, .. } | Self::Down(path) | Self::Failed(path, _) => path,
        }
    }
}

/// What of a file in a cloud account its preview needs brought down: the start of a text, all
/// of a picture, a PDF or an Office document of a size that's quick to get, nothing of the rest.
fn cloud_needs(entry: &Entry, mime: Option<&str>, picture: bool) -> Option<Vec<Range<u64>>> {
    if entry.is_dir() || entry.size == 0 {
        return None;
    }
    if toca_core::preview::textual(mime, entry.size) {
        return Some(vec![0..entry.size.min(toca_core::preview::TEXT_BYTES as u64)]);
    }
    let played = mime.is_some_and(|mime| mime.starts_with("video/") || mime.starts_with("audio/"));
    (picture && !played && entry.size <= CLOUD_PREVIEW_MAX).then(|| vec![0..entry.size])
}

impl Browser {
    /// Starts reading what the preview shows for the selected entry, if it isn't already.
    pub(super) fn sync_preview(&mut self, cx: &mut Context<Self>) {
        let Some(entry) = self.selected_entry().cloned() else {
            self.stop_cloud_preview();
            self.preview_loading = None;
            self._preview_load = None;
            return;
        };
        let current = self.preview.as_ref().is_some_and(|p| p.path == entry.path && p.modified == entry.modified);
        if current || self.preview_loading.as_ref() == Some(&entry.path) {
            return;
        }
        self.stop_cloud_preview();
        self.preview_loading = Some(entry.path.clone());
        let mime = self.thumbs.read(cx).mime_for(&entry.name).map(str::to_string);
        let in_cloud = self.in_cloud;
        let parts = match in_cloud {
            true => cloud_needs(&entry, mime.as_deref(), self.thumbs.read(cx).can_thumbnail(&entry)),
            false => None,
        };
        let whole = parts.is_some() && !toca_core::preview::textual(mime.as_deref(), entry.size);
        let stop = Arc::new(AtomicBool::new(false));
        self.preview_stop = Some(stop.clone());
        self._preview_load = Some(cx.spawn(async move |this, cx| {
            let delay = if in_cloud { CLOUD_PREVIEW_DELAY } else { PREVIEW_DELAY };
            cx.background_executor().timer(delay).await;
            let brought = match parts {
                Some(parts) => {
                    let done = Arc::new(AtomicU64::new(0));
                    let total = parts.iter().map(|part| part.end - part.start).sum();
                    let (path, counted) = (entry.path.clone(), done.clone());
                    this.update(cx, |this, cx| this.bringing(path, total, counted, cx)).ok();
                    let path = entry.path.clone();
                    let fetched = cx.background_spawn(async move { cloud::fetch(&path, &parts, &done, &stop) }).await;
                    match fetched {
                        Ok(true) => Some(Ok(())),
                        // Stopped, as another file was selected.
                        Ok(false) => return,
                        Err(error) => Some(Err(error.to_string())),
                    }
                }
                None => None,
            };
            let readable = !in_cloud || matches!(brought, Some(Ok(())));
            let info = cx
                .background_spawn(async move {
                    match readable {
                        true => toca_core::preview::read(&entry, mime.as_deref()),
                        false => toca_core::preview::listed(&entry),
                    }
                })
                .await;
            this.update(cx, |this, cx| {
                this.preview_loading = None;
                this._preview_tick = None;
                this.cloud_preview = match brought {
                    Some(Err(error)) => Some(CloudPreview::Failed(info.path.clone(), error)),
                    Some(Ok(())) if whole => Some(CloudPreview::Down(info.path.clone())),
                    _ => None,
                };
                this.preview = Some(info);
                cx.notify();
            })
            .ok();
        }));
    }

    /// Shows how far bringing down `total` bytes of `path` for its preview has got.
    fn bringing(&mut self, path: PathBuf, total: u64, done: Arc<AtomicU64>, cx: &mut Context<Self>) {
        self.cloud_preview = Some(CloudPreview::Bringing { path, total, done });
        self._preview_tick = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(TICK).await;
                let going = this.update(cx, |this, cx| {
                    cx.notify();
                    matches!(this.cloud_preview, Some(CloudPreview::Bringing { .. }))
                });
                if !going.unwrap_or(false) {
                    break;
                }
            }
        }));
        cx.notify();
    }

    /// Stops bringing down what the last selection's preview needed: it isn't wanted now.
    pub(super) fn stop_cloud_preview(&mut self) {
        if let Some(stop) = self.preview_stop.take() {
            stop.store(true, Ordering::Relaxed);
        }
        if matches!(self.cloud_preview, Some(CloudPreview::Bringing { .. })) {
            self.cloud_preview = None;
        }
        self._preview_tick = None;
    }

    /// What the preview pane shows for the selection. The window places it, beside the tabs, as a
    /// sidebar of its own.
    pub fn render_preview(&mut self, cx: &mut Context<Self>) -> AnyElement {
        self.sync_preview(cx);
        self.preview_contents(cx).into_any_element()
    }

    pub(super) fn preview_contents(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.global::<Theme>().clone();
        let width = layout::saved(cx).preview;
        let pane = div().id("preview").size_full().p_4().flex().flex_col().gap_3().overflow_y_scroll();
        let Some(entry) = self.selected_entry().cloned() else {
            return pane.child(div().text_color(theme.muted).child("Nothing selected"));
        };
        let info = self.preview.as_ref().filter(|p| p.path == entry.path);
        let cloud = self.cloud_preview.as_ref().filter(|state| self.in_cloud && state.path() == entry.path);
        // A picture in a cloud account is made only from a file that's been brought down whole:
        // made from the mount, it would fetch the file however big it is.
        let thumb = if !self.in_cloud || matches!(cloud, Some(CloudPreview::Down(_))) {
            self.thumbs.update(cx, |thumbs, cx| thumbs.get(&entry, Size::XLarge, cx))
        } else {
            None
        };
        let (glyph, tint) = icons::entry_in(&entry, &theme, cx);
        // The picture keeps a landscape shape as the pane is made wider or narrower.
        let frame = div()
            .w_full()
            .h(px(((width - 32.) * 0.72).clamp(140., 460.)))
            .flex_shrink_0()
            .rounded(theme.radius.max(px(4.)))
            .bg(theme.bg)
            .overflow_hidden()
            .flex();
        let visual = if let Some(image) = thumb {
            frame.p_2().child(img(image).size_full().object_fit(ObjectFit::Contain))
        } else if let Some(lines) = info.and_then(|i| i.text.as_ref()) {
            frame.p_3().child(
                div()
                    .flex()
                    .flex_col()
                    .text_size(px(11.))
                    .line_height(px(16.))
                    .text_color(theme.fg)
                    .children(lines.iter().map(|line| div().whitespace_nowrap().child(line.clone()))),
            )
        } else {
            let said = match cloud {
                Some(CloudPreview::Bringing { total, done, .. }) => Some(format!(
                    "Bringing down the preview: {} of {}",
                    fmt::size(done.load(Ordering::Relaxed).min(*total)),
                    fmt::size(*total)
                )),
                Some(CloudPreview::Failed(_, error)) => Some(format!("Couldn't bring down the preview: {error}")),
                _ if self.in_cloud && info.is_some() => self.no_cloud_preview(&entry, cloud, cx),
                _ => None,
            };
            frame
                .flex_col()
                .gap_3()
                .items_center()
                .justify_center()
                .text_color(tint)
                .child(icons::glyph(glyph, px(64.), &theme))
                .when_some(said, |frame, said| {
                    frame.child(div().px_4().text_size(px(11.)).text_center().text_color(theme.muted).child(said))
                })
        };

        // Every row is there from the first frame and filled in as what's read from the disk
        // arrives, so nothing below it moves when it does.
        let mime = self.thumbs.read(cx).mime_for(&entry.name).map(str::to_string);
        let later = |value: Option<String>| match (value, info) {
            (Some(value), _) => value,
            (None, Some(_)) => "—".to_string(),
            (None, None) => "\u{a0}".to_string(),
        };
        let mut facts: Vec<(&str, String)> = Vec::new();
        if let Some(kind) = toca_core::preview::describe_kind(&entry, mime.as_deref()) {
            facts.push(("Kind", kind));
        }
        if entry.is_dir() {
            let items = info.and_then(|i| i.items);
            facts.push(("Contains", later(items.map(|n| if n == 1 { "1 item".into() } else { format!("{n} items") }))));
            if let Some(size) = self.folder_size_text(&entry, cx) {
                facts.push(("Size", size));
            }
        } else {
            facts.push(("Size", fmt::size(entry.size)));
        }
        if toca_core::preview::is_image(mime.as_deref()) {
            facts.push(("Dimensions", later(info.and_then(|i| i.dimensions).map(|(w, h)| format!("{w} × {h}")))));
        }
        if let Some(modified) = entry.modified {
            facts.push(("Modified", fmt::modified(modified, &self.now)));
        }
        if let Some(folder) = entry.path.parent().filter(|p| *p != self.dir) {
            facts.push(("Folder", folder.display().to_string()));
        }
        let actions = (self.in_cloud && !entry.is_dir()).then(|| self.cloud_actions(&entry, &theme, cx));
        let visual = self.draggable_preview(visual.id("preview-picture"), &entry, glyph, cx);
        pane.child(visual)
            .child(div().font_weight(gpui::FontWeight::SEMIBOLD).child(entry.name.clone()))
            .child(div().flex().flex_col().gap_1p5().text_size(px(12.)).children(facts.into_iter().map(
                |(label, value)| {
                    div()
                        .flex()
                        .gap_3()
                        .child(div().w(px(76.)).flex_shrink_0().text_color(theme.muted).child(label))
                        .child(div().flex_1().min_w_0().child(value))
                },
            )))
            .children(actions)
    }

    /// Why a file in a cloud account shows only its icon, when that's worth saying.
    fn no_cloud_preview(&self, entry: &Entry, cloud: Option<&CloudPreview>, cx: &App) -> Option<String> {
        let elsewhere = if self.in_drive { "see it in Google Drive, or open it" } else { "open it to see it" };
        let down = matches!(cloud, Some(CloudPreview::Down(_)));
        if entry.is_dir() {
            None
        } else if down && self.thumbs.read(cx).has_failed(entry, Size::XLarge) {
            Some(format!("No preview of this file here: {elsewhere}"))
        } else if entry.size == 0 && self.in_drive {
            Some("Google Docs, Sheets and Slides are shown in Google Drive".into())
        } else if entry.size > CLOUD_PREVIEW_MAX && self.thumbs.read(cx).can_thumbnail(entry) {
            Some(format!("Too big to preview without bringing it all down: {elsewhere}"))
        } else {
            None
        }
    }

    /// What can be done with a file in a cloud account from its preview: open it in its
    /// program, keep a copy of it in Downloads, or see it on the service's site.
    fn cloud_actions(&self, entry: &Entry, theme: &Theme, cx: &mut Context<Self>) -> Div {
        let button = |id: &'static str, label: &'static str| {
            div()
                .id(id)
                .px_3()
                .py_1()
                .rounded(theme.small_radius())
                .border_1()
                .border_color(theme.border)
                .bg(theme.bg)
                .text_size(px(12.))
                .cursor_pointer()
                .hover(|button| button.bg(theme.hover))
                .child(label)
        };
        let (opened, downloaded, shown) = (entry.clone(), entry.clone(), entry.path.clone());
        div()
            .flex()
            .flex_wrap()
            .gap_2()
            .child(button("preview-open", "Open").on_click(cx.listener(move |this, _, _, cx| {
                this.fetch_and_open(opened.clone(), cx);
            })))
            .child(button("preview-download", "Download").on_click(cx.listener(move |this, _, _, cx| {
                this.download(downloaded.clone(), cx);
            })))
            .when(self.in_drive, |actions| {
                actions.child(
                    button("preview-site", "Open in Google Drive")
                        .on_click(cx.listener(move |this, _, _, cx| this.open_on_site(shown.clone(), cx))),
                )
            })
    }
}
