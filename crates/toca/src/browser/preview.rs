//! The preview of the selection, beside the list.

use super::*;

/// Moving through a list with the arrow held down doesn't read every file it passes: the
/// preview waits for the selection to rest.
pub(super) const PREVIEW_DELAY: Duration = Duration::from_millis(70);
/// How much of a text file the preview reads and shows.
pub(super) const PREVIEW_BYTES: usize = 8 * 1024;
pub(super) const PREVIEW_LINES: usize = 60;

/// What the preview pane knows about the selected entry beyond its listing: read from disk off
/// the UI thread.
pub(super) struct PreviewInfo {
    path: PathBuf,
    modified: Option<std::time::SystemTime>,
    dimensions: Option<(u32, u32)>,
    text: Option<Vec<String>>,
    items: Option<usize>,
}

impl Browser {
    /// Starts reading what the preview shows for the selected entry, if it isn't already.
    pub(super) fn sync_preview(&mut self, cx: &mut Context<Self>) {
        let Some(entry) = self.selected_entry().cloned() else {
            self.preview_loading = None;
            self._preview_load = None;
            return;
        };
        let current = self.preview.as_ref().is_some_and(|p| p.path == entry.path && p.modified == entry.modified);
        if current || self.preview_loading.as_ref() == Some(&entry.path) {
            return;
        }
        self.preview_loading = Some(entry.path.clone());
        let mime = self.thumbs.read(cx).mime_for(&entry.name).map(str::to_string);
        self._preview_load = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(PREVIEW_DELAY).await;
            let info = cx.background_spawn(async move { read_preview(&entry, mime) }).await;
            this.update(cx, |this, cx| {
                this.preview_loading = None;
                this.preview = Some(info);
                cx.notify();
            })
            .ok();
        }));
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
        let thumb = self.thumbs.update(cx, |thumbs, cx| thumbs.get(&entry, Size::XLarge, cx));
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
            frame.items_center().justify_center().text_color(tint).child(icons::glyph(glyph, px(64.), &theme))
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
        if let Some(kind) = describe_kind(&entry, mime.as_deref()) {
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
        if is_image(mime.as_deref()) {
            facts.push(("Dimensions", later(info.and_then(|i| i.dimensions).map(|(w, h)| format!("{w} × {h}")))));
        }
        if let Some(modified) = entry.modified {
            facts.push(("Modified", fmt::modified(modified, &self.now)));
        }
        if let Some(folder) = entry.path.parent().filter(|p| *p != self.dir) {
            facts.push(("Folder", folder.display().to_string()));
        }
        pane.child(visual).child(div().font_weight(gpui::FontWeight::SEMIBOLD).child(entry.name.clone())).child(
            div().flex().flex_col().gap_1p5().text_size(px(12.)).children(facts.into_iter().map(|(label, value)| {
                div()
                    .flex()
                    .gap_3()
                    .child(div().w(px(76.)).flex_shrink_0().text_color(theme.muted).child(label))
                    .child(div().flex_1().min_w_0().child(value))
            })),
        )
    }
}

/// Reads what the preview pane shows about `entry`. Runs off the UI thread: a folder's items
/// are counted and a text file's start is read.
/// What sort of thing an entry is, in words, from its name alone.
pub(super) fn describe_kind(entry: &Entry, mime: Option<&str>) -> Option<String> {
    if entry.is_dir() {
        return Some("Folder".to_string());
    }
    mime.map(|m| toca_core::mime::describe(m).unwrap_or_else(|| m.to_string()))
}

pub(super) fn is_image(mime: Option<&str>) -> bool {
    mime.is_some_and(|m| m.starts_with("image/"))
}

pub(super) fn read_preview(entry: &Entry, mime: Option<String>) -> PreviewInfo {
    PreviewInfo {
        path: entry.path.clone(),
        modified: entry.modified,
        dimensions: is_image(mime.as_deref()).then(|| thumbnails::image_size(&entry.path)).flatten(),
        text: (!entry.is_dir() && textual(mime.as_deref(), entry.size)).then(|| read_text(&entry.path)).flatten(),
        items: entry.is_dir().then(|| std::fs::read_dir(&entry.path).map(|d| d.count()).ok()).flatten(),
    }
}

/// Types worth showing as text. A file of no known type gets a look too, if it's small: a
/// dotfile or a `LICENSE` is text more often than not, and a NUL byte gives a binary away.
pub(super) fn textual(mime: Option<&str>, size: u64) -> bool {
    match mime {
        Some(m) => {
            m.starts_with("text/")
                || matches!(
                    m,
                    "application/json"
                        | "application/xml"
                        | "application/toml"
                        | "application/x-shellscript"
                        | "application/x-yaml"
                        | "application/yaml"
                        | "application/javascript"
                        | "application/sql"
                        | "application/x-desktop"
                        | "application/x-wine-extension-ini"
                )
        }
        None => size <= 1024 * 1024,
    }
}

pub(super) fn read_text(path: &Path) -> Option<Vec<String>> {
    use std::io::Read;
    let mut bytes = Vec::with_capacity(PREVIEW_BYTES);
    std::fs::File::open(path).ok()?.take(PREVIEW_BYTES as u64).read_to_end(&mut bytes).ok()?;
    if bytes.contains(&0) {
        return None;
    }
    // The read may have cut a character in two at the end; what's before it is shown.
    let text = match std::str::from_utf8(&bytes) {
        Ok(text) => text,
        Err(error) if error.error_len().is_none() => std::str::from_utf8(&bytes[..error.valid_up_to()]).ok()?,
        Err(_) => return None,
    };
    Some(text.lines().take(PREVIEW_LINES).map(|line| line.replace('\t', "    ").chars().take(200).collect()).collect())
}
