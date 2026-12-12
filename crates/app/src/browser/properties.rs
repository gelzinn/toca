//! Properties: what's known about what's selected, or about the folder open when nothing is,
//! over the view, from Ctrl+I or the menus.

use toca_core::facts::{self, Facts};

use super::*;

actions!(properties, [CloseProperties]);

/// The sheet over the view.
pub(super) struct Properties {
    /// What it's about, read again from disk for names and kinds.
    entries: Vec<Entry>,
    focus: FocusHandle,
    /// What the filesystem says about the one entry, once read; nothing for several.
    facts: Option<Result<Facts, String>>,
    /// What each folder among them holds, through every folder inside, remembered or counted.
    sizes: HashMap<PathBuf, u64>,
    /// The folders still being counted.
    counting: HashSet<PathBuf>,
    stop: Arc<AtomicBool>,
    _read: Option<Task<()>>,
    _count: Option<Task<()>>,
}

impl Drop for Properties {
    /// Closing the sheet stops the counts; what was counted below the folders stays remembered.
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if !self.counting.is_empty() {
            sizes::save();
        }
    }
}

impl Browser {
    /// The properties of what's selected when `on_entry`, or else of the folder open. Not for
    /// drives, nor in a file chooser.
    pub(super) fn show_properties(&mut self, on_entry: bool, window: &mut Window, cx: &mut Context<Self>) {
        let selected = if on_entry { self.selected_paths() } else { Vec::new() };
        let paths = if selected.is_empty() { vec![self.dir.clone()] } else { selected };
        self.show_properties_of(paths, window, cx);
    }

    /// The properties of `paths`, as a folder the path bar names.
    pub(super) fn show_properties_of(&mut self, paths: Vec<PathBuf>, window: &mut Window, cx: &mut Context<Self>) {
        if self.computer.is_some() || self.picking.is_some() {
            return;
        }
        let entries: Vec<Entry> = paths
            .iter()
            .filter_map(|path| {
                let mut entry = Entry::from_path(path).ok()?;
                listing::name_type(&mut entry, &self.mimes.mime);
                Some(entry)
            })
            .collect();
        if entries.is_empty() {
            return self.flash("It's gone: there's nothing to show", cx);
        }
        let stop = Arc::new(AtomicBool::new(false));
        let read = match entries.as_slice() {
            [one] => {
                let path = one.path.clone();
                let work = cx.background_spawn(async move { facts::facts(&path).map_err(|e| e.to_string()) });
                Some(cx.spawn(async move |this, cx| {
                    let facts = work.await;
                    this.update(cx, |this, cx| {
                        if let Some(sheet) = &mut this.properties {
                            sheet.facts = Some(facts);
                            cx.notify();
                        }
                    })
                    .ok();
                }))
            }
            _ => None,
        };
        let folders: Vec<PathBuf> =
            entries.iter().filter(|e| e.is_dir() && !e.symlink).map(|e| e.path.clone()).collect();
        let mut known = HashMap::new();
        {
            let remembered = sizes::remembered();
            for folder in &folders {
                if let Some(size) = remembered.get(folder) {
                    known.insert(folder.clone(), size);
                }
            }
        }
        let count = (!folders.is_empty()).then(|| {
            let (counts, arriving) = smol::channel::unbounded::<(PathBuf, u64)>();
            sizes::spawn(folders.clone(), stop.clone(), move |folder, size| {
                let _ = counts.try_send((folder, size));
            });
            cx.spawn(async move |this, cx| {
                while let Ok((folder, size)) = arriving.recv().await {
                    let more = this.update(cx, |this, cx| {
                        let Some(sheet) = &mut this.properties else { return false };
                        sheet.counting.remove(&folder);
                        sheet.sizes.insert(folder, size);
                        cx.notify();
                        if sheet.counting.is_empty() {
                            sizes::save();
                        }
                        !sheet.counting.is_empty()
                    });
                    if !matches!(more, Ok(true)) {
                        return;
                    }
                }
            })
        });
        let focus = cx.focus_handle();
        focus.focus(window, cx);
        self.properties = Some(Properties {
            entries,
            focus,
            facts: None,
            sizes: known,
            counting: folders.into_iter().collect(),
            stop,
            _read: read,
            _count: count,
        });
        cx.notify();
    }

    fn close_properties(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.properties = None;
        self.restore_focus(window, cx);
        cx.notify();
    }

    pub(super) fn render_properties(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let sheet = self.properties.as_ref()?;
        let theme = cx.global::<Theme>().clone();
        let (glyph, tint, title, about) = match sheet.entries.as_slice() {
            [one] => {
                let (glyph, tint) = icons::entry_in(one, &theme, cx);
                (glyph, tint, one.name.clone(), one.type_name.clone())
            }
            several => {
                let folders = several.iter().filter(|e| e.is_dir()).count();
                let about = match (folders, several.len() - folders) {
                    (0, files) => counted(files, "file"),
                    (folders, 0) => counted(folders, "folder"),
                    (folders, files) => format!("{}, {}", counted(folders, "folder"), counted(files, "file")),
                };
                (icons::FILE, theme.muted, format!("{} items", several.len()), about)
            }
        };
        let rows = self.property_rows(sheet);
        let row = |label: &'static str, value: String| {
            div()
                .flex()
                .gap_4()
                .child(div().w(px(96.)).flex_shrink_0().text_color(theme.muted).child(label))
                .child(div().flex_1().min_w_0().child(value))
        };
        Some(
            div()
                .key_context("Properties Overlay")
                .track_focus(&sheet.focus)
                .on_action(cx.listener(|this, _: &CloseProperties, window, cx| this.close_properties(window, cx)))
                .id("properties")
                .absolute()
                .inset_0()
                .flex()
                .items_center()
                .justify_center()
                .bg(theme.bg.opacity(0.6))
                .on_click(cx.listener(|this, _, window, cx| this.close_properties(window, cx)))
                .child(
                    div()
                        .id("properties-card")
                        .on_click(|_, _, cx| cx.stop_propagation())
                        .w(px(460.))
                        .max_h(relative(0.9))
                        .overflow_y_scroll()
                        .p_5()
                        .flex()
                        .flex_col()
                        .gap_3()
                        .bg(theme.surface)
                        .text_color(theme.fg)
                        .border_1()
                        .border_color(theme.border)
                        .rounded(theme.radius.max(px(4.)))
                        .shadow_lg()
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_3()
                                .child(
                                    div()
                                        .size(px(44.))
                                        .flex_shrink_0()
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .text_color(tint)
                                        .child(icons::glyph(glyph, px(32.), &theme)),
                                )
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .flex()
                                        .flex_col()
                                        .child(div().truncate().font_weight(gpui::FontWeight::BOLD).child(title))
                                        .child(div().truncate().text_color(theme.muted).child(about)),
                                ),
                        )
                        .child(div().h(px(1.)).bg(theme.border))
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .gap_1p5()
                                .children(rows.into_iter().map(|(label, value)| row(label, value))),
                        )
                        .child(
                            div().mt_2().flex().justify_end().child(
                                div()
                                    .id("properties-close")
                                    .h(px(30.))
                                    .px_4()
                                    .flex()
                                    .items_center()
                                    .rounded(theme.small_radius())
                                    .border_1()
                                    .border_color(theme.border)
                                    .cursor_pointer()
                                    .hover(|s| s.bg(theme.hover))
                                    .on_click(cx.listener(|this, _, window, cx| this.close_properties(window, cx)))
                                    .child("Close  Esc"),
                            ),
                        ),
                )
                .into_any_element(),
        )
    }

    /// The lines of the sheet, a label and what it says, for the one entry or the several.
    fn property_rows(&self, sheet: &Properties) -> Vec<(&'static str, String)> {
        let mut rows = Vec::new();
        let parents: HashSet<&Path> = sheet.entries.iter().filter_map(|e| e.path.parent()).collect();
        let location = match parents.into_iter().collect::<Vec<_>>().as_slice() {
            [parent] => homely(parent),
            [] => "The top of the filesystem".to_string(),
            _ => "Several folders".to_string(),
        };
        rows.push(("Location", location));
        let counting = !sheet.counting.is_empty();
        let [one] = sheet.entries.as_slice() else {
            let files: u64 = sheet.entries.iter().filter(|e| !e.is_dir()).map(|e| e.size).sum();
            let folders: u64 = sheet.sizes.values().sum();
            rows.push(("Size", with_counting(fmt::size(files + folders), counting)));
            return rows;
        };
        let facts = match &sheet.facts {
            None => {
                rows.push(("Size", "Reading…".to_string()));
                return rows;
            }
            Some(Err(error)) => {
                rows.push(("Couldn't read", error.clone()));
                return rows;
            }
            Some(Ok(facts)) => facts,
        };
        if let Some(target) = &facts.link {
            rows.push(("Link to", target.display().to_string()));
        }
        if one.is_dir() {
            let size = match sheet.sizes.get(&one.path) {
                Some(size) => with_counting(fmt::size(*size), counting),
                None if counting => "Counting…".to_string(),
                None => String::new(),
            };
            rows.push(("Size", size));
            if let Some(inside) = facts.inside {
                let contents = match (inside.folders, inside.files) {
                    (0, 0) => "Nothing".to_string(),
                    (folders, files) => format!("{}, {}", counted(folders, "folder"), counted(files, "file")),
                };
                rows.push(("Contents", contents));
            }
        } else {
            let size = match facts.size {
                bytes if bytes < 1000 => counted(bytes as usize, "byte"),
                bytes => format!("{} ({} bytes)", fmt::size(bytes), grouped(bytes)),
            };
            rows.push(("Size", size));
        }
        for (label, time) in [("Modified", facts.modified), ("Created", facts.created), ("Accessed", facts.accessed)] {
            if let Some(time) = time {
                rows.push((label, fmt::date_time(time, &self.now)));
            }
        }
        rows.push(("Permissions", facts::permissions(facts.mode)));
        rows.push(("Owner", facts.owner.clone()));
        rows.push(("Group", facts.group.clone()));
        rows
    }
}

/// "1 folder", "3 files".
fn counted(n: usize, what: &str) -> String {
    if n == 1 { format!("1 {what}") } else { format!("{} {what}s", grouped(n as u64)) }
}

/// A number with its thousands apart: `1,342,177`.
fn grouped(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (i, digit) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(digit);
    }
    out
}

fn with_counting(size: String, counting: bool) -> String {
    if counting { format!("{size}, counting…") } else { size }
}

/// A path under home as `~/…`, as the address bar starts it.
fn homely(path: &Path) -> String {
    toca_core::address::homely(path, &places::home())
}

pub fn bind_keys(cx: &mut App) {
    let context = Some("Properties");
    cx.bind_keys([
        KeyBinding::new("escape", CloseProperties, context),
        KeyBinding::new("enter", CloseProperties, context),
        KeyBinding::new("ctrl-i", CloseProperties, context),
    ]);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn groups_thousands() {
        assert_eq!(grouped(0), "0");
        assert_eq!(grouped(999), "999");
        assert_eq!(grouped(1000), "1,000");
        assert_eq!(grouped(1_342_177), "1,342,177");
        assert_eq!(counted(1, "file"), "1 file");
        assert_eq!(counted(1200, "file"), "1,200 files");
    }
}
