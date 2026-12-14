//! A cloud account's trash, on a sheet over the window as the one adding an account sits: the
//! files in it, to pick and delete for good, or the whole trash to empty. Deleting asks first,
//! as nothing taken out of a trash comes back.

use std::{collections::BTreeSet, ops::Range};

use gpui::{
    App, Context, EventEmitter, FocusHandle, Focusable, KeyBinding, ScrollStrategy, SharedString, Task,
    UniformListScrollHandle, Window, actions, div, prelude::*, px, uniform_list,
};
use toca_core::{
    cloud::{self, Remote},
    cloud_trash::{self, Trashed},
    fmt, launch,
};

use crate::{
    activity::{self, Activity},
    icons,
    theme::Theme,
};

actions!(cloud_trash, [Dismiss, Confirm, Up, Down, Toggle, ChooseAll, DeleteChosen]);

pub enum Event {
    Dismissed,
}

enum Page {
    /// rclone is looking through the trash.
    Fetching,
    Listed,
    Failed(&'static str),
    /// rclone is deleting, as said.
    Working(String),
}

/// What the sheet asks before anything goes for good.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Asking {
    Chosen,
    Everything,
}

pub struct CloudTrash {
    focus: FocusHandle,
    remote: Remote,
    label: String,
    page: Page,
    items: Vec<Trashed>,
    /// The files picked, by where they are in `items`.
    chosen: BTreeSet<usize>,
    /// The file the keyboard is on.
    cursor: usize,
    asking: Option<Asking>,
    /// How the last deletion went, and whether it failed.
    said: Option<(String, bool)>,
    scroll: UniformListScrollHandle,
    _work: Option<Task<()>>,
}

impl CloudTrash {
    pub fn new(remote: Remote, label: String, cx: &mut Context<Self>) -> Self {
        let mut sheet = Self {
            focus: cx.focus_handle(),
            remote,
            label,
            page: Page::Fetching,
            items: Vec::new(),
            chosen: BTreeSet::new(),
            cursor: 0,
            asking: None,
            said: None,
            scroll: UniformListScrollHandle::new(),
            _work: None,
        };
        sheet.fetch(cx);
        sheet
    }

    fn fetch(&mut self, cx: &mut Context<Self>) {
        self.page = Page::Fetching;
        let remote = self.remote.clone();
        let listing = cx.background_spawn(async move { cloud_trash::list(&remote) });
        self._work = Some(cx.spawn(async move |this, cx| {
            let listed = listing.await;
            this.update(cx, |this, cx| {
                match listed {
                    Ok(items) => {
                        this.items = items;
                        this.page = Page::Listed;
                    }
                    Err(why) => this.page = Page::Failed(why),
                }
                this.chosen.clear();
                this.cursor = this.cursor.min(this.items.len().saturating_sub(1));
                cx.notify();
            })
            .ok();
        }));
        cx.notify();
    }

    fn busy(&self) -> bool {
        matches!(self.page, Page::Fetching | Page::Working(_))
    }

    /// Whether files can be deleted from here: listed, and the sign-in lets toca change them.
    fn deletable(&self) -> bool {
        matches!(self.page, Page::Listed) && !self.items.is_empty() && !cloud::read_only(&self.remote)
    }

    fn dismiss(&mut self, cx: &mut Context<Self>) {
        if self.asking.take().is_some() {
            return cx.notify();
        }
        // rclone deleting goes on whether the sheet is open or not, but closing would hide how it went.
        if !matches!(self.page, Page::Working(_)) {
            cx.emit(Event::Dismissed);
        }
    }

    fn step(&mut self, down: bool, cx: &mut Context<Self>) {
        if self.items.is_empty() || self.asking.is_some() {
            return;
        }
        self.cursor = if down { (self.cursor + 1).min(self.items.len() - 1) } else { self.cursor.saturating_sub(1) };
        self.scroll.scroll_to_item(self.cursor, ScrollStrategy::Center);
        cx.notify();
    }

    fn toggle(&mut self, at: usize, cx: &mut Context<Self>) {
        if at >= self.items.len() || self.asking.is_some() {
            return;
        }
        self.cursor = at;
        if !self.chosen.remove(&at) {
            self.chosen.insert(at);
        }
        cx.notify();
    }

    fn choose_all(&mut self, cx: &mut Context<Self>) {
        if self.asking.is_some() {
            return;
        }
        self.chosen =
            if self.chosen.len() == self.items.len() { BTreeSet::new() } else { (0..self.items.len()).collect() };
        cx.notify();
    }

    fn ask(&mut self, asking: Asking, cx: &mut Context<Self>) {
        if !self.deletable() {
            return;
        }
        if asking == Asking::Chosen && self.chosen.is_empty() {
            self.chosen.insert(self.cursor.min(self.items.len() - 1));
        }
        if asking == Asking::Everything && !cloud_trash::empties(&self.remote) {
            return;
        }
        self.asking = Some(asking);
        cx.notify();
    }

    fn confirm(&mut self, cx: &mut Context<Self>) {
        match self.asking.take() {
            Some(Asking::Chosen) => self.delete_chosen(cx),
            Some(Asking::Everything) => self.empty(cx),
            None => self.toggle(self.cursor, cx),
        }
    }

    fn delete_chosen(&mut self, cx: &mut Context<Self>) {
        let chosen: Vec<Trashed> = self.chosen.iter().filter_map(|&at| self.items.get(at)).cloned().collect();
        if chosen.is_empty() {
            return;
        }
        let asked: usize = chosen.iter().map(|trashed| trashed.copies).sum();
        self.page = Page::Working(format!("Deleting {} for good…", files(asked)));
        let key = format!("cloud-trash:{}", self.remote.name);
        let label = format!("Deleting {} from {}'s trash", files(asked), self.label);
        activity::set(&key, Activity::new(label), cx);
        let remote = self.remote.clone();
        let paths: Vec<String> = chosen.iter().map(|trashed| trashed.path.clone()).collect();
        // What's gone is told by looking in the trash again, not by what rclone said: a file it
        // didn't find is no error to it.
        let work = cx.background_spawn(async move {
            let deleted = cloud_trash::delete_forever(&remote, &paths);
            (deleted, cloud_trash::list(&remote))
        });
        self._work = Some(cx.spawn(async move |this, cx| {
            let (deleted, listed) = work.await;
            let _ = cx.update(|cx| activity::end(&key, cx));
            this.update(cx, |this, cx| {
                this.chosen.clear();
                match listed {
                    Ok(items) => {
                        let left: usize = chosen
                            .iter()
                            .filter_map(|asked| {
                                items
                                    .iter()
                                    .find(|item| item.path == asked.path)
                                    .map(|item| item.copies.min(asked.copies))
                            })
                            .sum();
                        this.said = Some(said(asked - left, asked, deleted.err()));
                        this.items = items;
                        this.page = Page::Listed;
                    }
                    Err(why) => {
                        this.said = Some(match deleted {
                            Ok(()) => {
                                ("rclone deleted them, but couldn't look in the trash again to be sure".into(), true)
                            }
                            Err(why) => (format!("Couldn't delete them: {why}"), true),
                        });
                        this.page = Page::Failed(why);
                    }
                }
                this.cursor = this.cursor.min(this.items.len().saturating_sub(1));
                cx.notify();
            })
            .ok();
        }));
        cx.notify();
    }

    fn empty(&mut self, cx: &mut Context<Self>) {
        self.page = Page::Working(format!("Emptying {}'s trash…", self.label));
        let key = format!("cloud-trash:{}", self.remote.name);
        activity::set(&key, Activity::new(format!("Emptying {}'s trash", self.label)), cx);
        let remote = self.remote.clone();
        let work = cx.background_spawn(async move { cloud_trash::empty(&remote) });
        self._work = Some(cx.spawn(async move |this, cx| {
            let done = work.await;
            let _ = cx.update(|cx| activity::end(&key, cx));
            this.update(cx, |this, cx| {
                this.page = Page::Listed;
                match done {
                    // The service empties it in its own time, so a look right away would still
                    // find what's going.
                    Ok(()) => {
                        this.items.clear();
                        this.chosen.clear();
                        this.said = Some((
                            format!("{} is emptying its trash: it can take a while to be gone from there", this.label),
                            false,
                        ));
                    }
                    Err(why) => this.said = Some((format!("Couldn't empty it: {why}"), true)),
                }
                cx.notify();
            })
            .ok();
        }));
        cx.notify();
    }

    fn open_site(&mut self, cx: &mut Context<Self>) {
        let Some((page, straight)) = cloud_trash::site(&self.remote) else { return };
        self.said = Some(match launch::open_link(page) {
            Ok(()) if straight => (format!("Opened {}'s trash in your browser", self.label), false),
            Ok(()) => (format!("Opened {} in your browser: its trash is in the list on the left", self.label), false),
            Err(_) => ("Couldn't open your browser".into(), true),
        });
        cx.notify();
    }

    fn render_rows(&mut self, range: Range<usize>, _: &mut Window, cx: &mut Context<Self>) -> Vec<gpui::AnyElement> {
        let theme = cx.global::<Theme>().clone();
        range
            .filter_map(|at| {
                let item = self.items.get(at)?;
                let chosen = self.chosen.contains(&at);
                let mark = div()
                    .size(px(14.))
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(3.))
                    .border_1()
                    .text_size(px(9.))
                    .when(chosen, |mark| {
                        mark.bg(theme.accent).border_color(theme.accent).text_color(theme.on_accent).child(icons::CHECK)
                    })
                    .when(!chosen, |mark| mark.border_color(theme.muted));
                let folder = match item.folder() {
                    "" => "at the top".to_string(),
                    folder => folder.to_string(),
                };
                Some(
                    div()
                        .id(("trashed", at))
                        .w_full()
                        .h(px(28.))
                        .px_2()
                        .flex()
                        .items_center()
                        .gap_3()
                        .rounded(theme.small_radius())
                        .cursor_pointer()
                        .when(at == self.cursor, |row| row.bg(theme.selection))
                        .when(at != self.cursor, |row| row.hover(|row| row.bg(theme.hover)))
                        .on_click(cx.listener(move |this, _, _, cx| this.toggle(at, cx)))
                        .child(mark)
                        .child(div().flex_1().min_w_0().truncate().child(match item.copies {
                            1 => item.name.clone(),
                            copies => format!("{} ({copies} copies)", item.name),
                        }))
                        .child(div().w(px(200.)).flex_shrink_0().truncate().text_color(theme.muted).child(folder))
                        .child(
                            div()
                                .w(px(72.))
                                .flex_shrink_0()
                                .flex()
                                .justify_end()
                                .text_color(theme.muted)
                                .child(item.size.map(fmt::size).unwrap_or_default()),
                        )
                        .into_any_element(),
                )
            })
            .collect()
    }
}

/// What to say once `gone` of the `asked` files left the trash, and what went wrong, if rclone
/// said something did.
fn said(gone: usize, asked: usize, why: Option<&'static str>) -> (String, bool) {
    match (gone, why) {
        (0, Some(why)) => (format!("Couldn't delete them: {why}"), true),
        (0, None) => ("Nothing was deleted: they're still in the trash".into(), true),
        (gone, _) if gone == asked => (format!("Deleted {} for good", files(gone)), false),
        (gone, Some(why)) => (format!("Deleted {gone} of {asked} files for good: {why}"), true),
        (gone, None) => (format!("Deleted {gone} of {asked} files for good: the others are still in the trash"), true),
    }
}

/// "1 file", "3 files".
fn files(count: usize) -> String {
    if count == 1 { "1 file".into() } else { format!("{count} files") }
}

impl EventEmitter<Event> for CloudTrash {}

impl Focusable for CloudTrash {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

fn button(id: &'static str, label: impl Into<SharedString>, main: bool, theme: &Theme) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .flex_shrink_0()
        .px_3()
        .py_1()
        .rounded(theme.small_radius())
        .border_1()
        .text_size(px(12.))
        .cursor_pointer()
        .when(main, |button| button.bg(theme.error).border_color(theme.error).text_color(theme.bg))
        .when(!main, |button| button.bg(theme.bg).border_color(theme.border).hover(|button| button.bg(theme.hover)))
        .child(label.into())
}

impl Render for CloudTrash {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.global::<Theme>().clone();
        let label = self.label.clone();
        let muted = |text: String| div().text_color(theme.muted).child(text);
        let total: u64 = self.items.iter().filter_map(|item| item.size).sum();
        let count: usize = self.items.iter().map(|item| item.copies).sum();
        let summary = match (&self.page, count) {
            (Page::Listed, 0) => String::new(),
            (Page::Listed, count) => format!("{} · {}", files(count), fmt::size(total)),
            _ => String::new(),
        };

        let body = match &self.page {
            Page::Fetching => muted(format!("Looking through {label}'s trash… In a large account this takes a while."))
                .into_any_element(),
            Page::Failed(why) => div()
                .flex()
                .flex_col()
                .gap_3()
                .child(div().text_color(theme.error).child(format!("Couldn't look in the trash: {why}.")))
                .child(div().flex().child(
                    button("again", "Try again", false, &theme).on_click(cx.listener(|this, _, _, cx| this.fetch(cx))),
                ))
                .into_any_element(),
            Page::Listed if self.items.is_empty() => muted("The trash is empty.".into()).into_any_element(),
            Page::Listed | Page::Working(_) => div()
                .h(px(340.))
                .flex()
                .flex_col()
                .child(
                    div()
                        .px_2()
                        .pb_1()
                        .flex()
                        .gap_3()
                        .text_size(px(11.))
                        .text_color(theme.muted)
                        .child(div().w(px(14.)))
                        .child(div().flex_1().child("Name"))
                        .child(div().w(px(200.)).child("Was in"))
                        .child(div().w(px(72.)).flex().justify_end().child("Size")),
                )
                .child(
                    uniform_list(
                        "trashed",
                        self.items.len(),
                        cx.processor(|this, range: Range<usize>, window, cx| this.render_rows(range, window, cx)),
                    )
                    .track_scroll(&self.scroll)
                    .w_full()
                    .flex_1(),
                )
                .into_any_element(),
        };

        let mut notes: Vec<gpui::AnyElement> = Vec::new();
        if let Page::Working(doing) = &self.page {
            notes.push(muted(doing.clone()).into_any_element());
        } else if let Some((said, failed)) = &self.said {
            let color = if *failed { theme.error } else { theme.muted };
            notes.push(div().text_color(color).child(format!("{said}.")).into_any_element());
        }
        if matches!(self.page, Page::Listed) && !self.items.is_empty() && cloud::read_only(&self.remote) {
            notes.push(
                muted(format!(
                    "{label}'s sign-in only lets toca see your files: sign in again in Settings to delete from here."
                ))
                .into_any_element(),
            );
        }

        let question = self.asking.map(|asking| {
            let what = match asking {
                Asking::Chosen => match self.chosen.iter().filter_map(|&at| self.items.get(at)).map(|t| t.copies).sum()
                {
                    1 => {
                        let name = self.chosen.first().and_then(|&at| self.items.get(at)).map(|t| t.name.clone());
                        format!("Delete “{}” for good?", name.unwrap_or_default())
                    }
                    count => format!("Delete {count} files for good?"),
                },
                Asking::Everything => format!("Empty {label}'s trash?"),
            };
            let detail = match asking {
                Asking::Chosen => "They leave the trash, and can't be restored.".to_string(),
                Asking::Everything => {
                    format!(
                        "Everything in it leaves for good, {} and any folders, and can't be restored.",
                        files(count)
                    )
                }
            };
            let yes = if asking == Asking::Chosen { "Delete Forever" } else { "Empty Trash" };
            div()
                .p_3()
                .flex()
                .items_center()
                .gap_3()
                .rounded(theme.small_radius())
                .border_1()
                .border_color(theme.error)
                .child(div().flex_1().min_w_0().flex().flex_col().gap_1().child(what).child(muted(detail)))
                .child(button("no", "Cancel", false, &theme).on_click(cx.listener(|this, _, _, cx| this.dismiss(cx))))
                .child(button("yes", yes, true, &theme).on_click(cx.listener(|this, _, _, cx| this.confirm(cx))))
                .into_any_element()
        });

        let mut left: Vec<gpui::AnyElement> = Vec::new();
        if cloud_trash::site(&self.remote).is_some() {
            left.push(
                button("site", "Open on the Site", false, &theme)
                    .on_click(cx.listener(|this, _, _, cx| this.open_site(cx)))
                    .into_any_element(),
            );
        }
        let mut right: Vec<gpui::AnyElement> = Vec::new();
        if self.deletable() && self.asking.is_none() {
            if cloud_trash::empties(&self.remote) {
                right.push(
                    button("empty", "Empty Trash…", false, &theme)
                        .on_click(cx.listener(|this, _, _, cx| this.ask(Asking::Everything, cx)))
                        .into_any_element(),
                );
            }
            let chosen = self.chosen.len();
            let label = if chosen > 1 { format!("Delete {chosen} Forever…") } else { "Delete Forever…".into() };
            right.push(
                button("delete", label, false, &theme)
                    .on_click(cx.listener(|this, _, _, cx| this.ask(Asking::Chosen, cx)))
                    .into_any_element(),
            );
        }
        if !matches!(self.page, Page::Working(_)) {
            right.push(
                button("close", "Close", false, &theme)
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(Event::Dismissed)))
                    .into_any_element(),
            );
        }

        div()
            .key_context("CloudTrash Overlay")
            .track_focus(&self.focus)
            .on_action(cx.listener(|this, _: &Dismiss, _, cx| this.dismiss(cx)))
            .on_action(cx.listener(|this, _: &Confirm, _, cx| this.confirm(cx)))
            .on_action(cx.listener(|this, _: &Up, _, cx| this.step(false, cx)))
            .on_action(cx.listener(|this, _: &Down, _, cx| this.step(true, cx)))
            .on_action(cx.listener(|this, _: &Toggle, _, cx| this.toggle(this.cursor, cx)))
            .on_action(cx.listener(|this, _: &ChooseAll, _, cx| this.choose_all(cx)))
            .on_action(cx.listener(|this, _: &DeleteChosen, _, cx| this.ask(Asking::Chosen, cx)))
            .id("cloud-trash")
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .bg(theme.bg.opacity(0.75))
            .when(!self.busy() && self.asking.is_none(), |backdrop| {
                backdrop.on_click(cx.listener(|_, _, _, cx| cx.emit(Event::Dismissed)))
            })
            .child(
                div()
                    .id("trash-sheet")
                    .on_click(|_, _, cx| cx.stop_propagation())
                    .w(px(720.))
                    .p_6()
                    .flex()
                    .flex_col()
                    .gap_4()
                    .bg(theme.surface)
                    .text_color(theme.fg)
                    .text_size(px(13.))
                    .font_family(theme.font.clone())
                    .border_1()
                    .border_color(theme.border)
                    .rounded(theme.radius.max(px(4.)))
                    .shadow_lg()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_3()
                            .text_size(px(15.))
                            .child(icons::service_mark(icons::mark(&self.remote), px(16.), &theme))
                            .child(div().flex_1().child(format!("{label}'s trash")))
                            .child(div().text_size(px(12.)).text_color(theme.muted).child(summary)),
                    )
                    .child(body)
                    .children(notes)
                    .children(question)
                    .child(div().flex().items_center().gap_2().children(left).child(div().flex_1()).children(right)),
            )
    }
}

pub fn bind_keys(cx: &mut App) {
    let context = Some("CloudTrash");
    cx.bind_keys([
        KeyBinding::new("escape", Dismiss, context),
        KeyBinding::new("enter", Confirm, context),
        KeyBinding::new("up", Up, context),
        KeyBinding::new("down", Down, context),
        KeyBinding::new("space", Toggle, context),
        KeyBinding::new("ctrl-a", ChooseAll, context),
        KeyBinding::new("delete", DeleteChosen, context),
        KeyBinding::new("shift-delete", DeleteChosen, context),
    ]);
}
