//! The preview of the selection, beside the list.

use super::*;

/// Moving through a list with the arrow held down doesn't read every file it passes: the
/// preview waits for the selection to rest.
pub(super) const PREVIEW_DELAY: Duration = Duration::from_millis(70);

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
        let in_cloud = self.in_cloud;
        self._preview_load = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(PREVIEW_DELAY).await;
            let info = cx
                .background_spawn(async move {
                    match in_cloud {
                        true => toca_core::preview::listed(&entry),
                        false => toca_core::preview::read(&entry, mime.as_deref()),
                    }
                })
                .await;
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
        // A picture in a cloud account would be fetched whole to make its thumbnail.
        let thumb = if self.in_cloud {
            None
        } else {
            self.thumbs.update(cx, |thumbs, cx| thumbs.get(&entry, Size::XLarge, cx))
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
