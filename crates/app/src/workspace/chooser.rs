//! The file chooser that `toca --choose` opens for the portal service: the folder view, picking,
//! over a bar with the name to save as, the program's filters, and the buttons that finish it.
//! The answer goes in a file beside the request, and the process ends with the window.

use std::path::PathBuf;

use gpui::{
    AnyElement, App, Bounds, ClickEvent, Context, Entity, Focusable, MouseButton, Subscription, WindowBounds,
    WindowOptions, div, prelude::*, px, size,
};
use toca_core::{
    address,
    chooser::{self, Mode, Request},
    ops, places,
};

use super::Workspace;
use crate::{
    browser::Picking,
    icons,
    text_input::{InputEvent, TextInput},
    theme::Theme,
};

pub(super) struct Chooser {
    request: Request,
    /// The service's folder for this request, where the reply goes.
    exchange: PathBuf,
    /// The name a save writes, in Save mode.
    name: Option<Entity<TextInput>>,
    /// A save over this file, waiting for a yes.
    replacing: Option<PathBuf>,
    _subscriptions: Vec<Subscription>,
}

/// Opens the chooser for the request in `exchange`. Without one there's nothing to choose,
/// and the process ends, which the service takes as a chooser that failed.
pub fn open_window(exchange: PathBuf, cx: &mut App) {
    let request = match chooser::read::<Request>(&chooser::request_file(&exchange)) {
        Ok(request) => request,
        Err(error) => {
            eprintln!("toca: no request in {}: {error}", exchange.display());
            std::process::exit(2);
        }
    };
    let bounds = Bounds::centered(None, size(px(980.), px(640.)), cx);
    let opening = cx.open_window(
        WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            app_id: Some("toca-chooser".into()),
            ..Default::default()
        },
        |window, cx| {
            // Closing the window cancels: the process ends without an answer.
            window.on_window_should_close(cx, |_, _| leave());
            let workspace = cx.new(|cx| Workspace::chooser(exchange, request, cx));
            let focus = match workspace.read(cx).chooser.as_ref().and_then(|c| c.name.clone()) {
                Some(name) => name.read(cx).focus_handle(cx),
                None => workspace.read(cx).active_browser().read(cx).focus_handle(cx),
            };
            focus.focus(window, cx);
            workspace
        },
    );
    // A window that can't open leaves nothing to choose with: the process ends with a failure,
    // and the service hands the request on.
    cx.spawn(async move |_| {
        if let Err(error) = opening.await {
            eprintln!("toca: the chooser's window couldn't open: {error}");
            std::process::exit(2);
        }
    })
    .detach();
    // An answer or a cancel ends the process before the window goes (`leave`), so a window
    // that closes on its own is one that couldn't be drawn, opened before the GPU was ready:
    // that's a failure too.
    cx.on_window_closed(|_, _| {
        eprintln!("toca: the chooser's window couldn't be drawn");
        std::process::exit(2);
    })
    .detach();
}

/// Ends the chooser's process at once, once any answer is on disk: the service waits on the
/// process, so the dialog is over as soon as it's gone, with nothing left for GPUI to put away.
pub(super) fn leave() -> ! {
    std::process::exit(0)
}

impl Workspace {
    fn chooser(exchange: PathBuf, request: Request, cx: &mut Context<Self>) -> Self {
        let mut this = Self::new(request.start_folder(&places::home()), None, cx);
        let picking = Picking {
            folders: request.picks_folders(),
            // Several files or folders to open; a save names one.
            multiple: request.multiple && request.mode == Mode::Open,
            filters: request.filters.clone(),
            filter: request.current_filter.or((!request.filters.is_empty()).then_some(0)),
            choices: request.choices.clone(),
        };
        this.active_browser().update(cx, |browser, cx| browser.set_picking(picking, cx));
        let mut subscriptions = Vec::new();
        let name = (request.mode == Mode::Save).then(|| {
            let input = cx.new(|cx| TextInput::new("Name", cx));
            this.set_name(&input, request.name.clone().unwrap_or_default(), cx);
            subscriptions.push(cx.subscribe(&input, |this, _, event: &InputEvent, cx| match event {
                InputEvent::Submit => this.accept(cx),
                InputEvent::Cancel => this.cancel(cx),
                InputEvent::Changed => {
                    if let Some(chooser) = &mut this.chooser {
                        chooser.replacing = None;
                    }
                    cx.notify();
                }
            }));
            input
        });
        this.chooser = Some(Chooser { request, exchange, name, replacing: None, _subscriptions: subscriptions });
        this
    }

    pub(super) fn choosing(&self) -> bool {
        self.chooser.is_some()
    }

    pub(super) fn chooser_title(&self) -> Option<String> {
        self.chooser.as_ref().map(|c| c.request.title.clone())
    }

    /// The name field shows `name`, with the part before the extension selected, so typing
    /// replaces only that.
    fn set_name(&self, input: &Entity<TextInput>, name: String, cx: &mut Context<Self>) {
        let stem = ops::split_extension(&name).0.len();
        input.update(cx, |input, cx| input.set_text(name, 0..stem, cx));
    }

    /// A file selected in the list: a save takes its name.
    pub(super) fn chooser_selected(&mut self, path: &std::path::Path, cx: &mut Context<Self>) {
        let Some(input) = self.chooser.as_ref().and_then(|c| c.name.clone()) else { return };
        let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        self.set_name(&input, name, cx);
    }

    /// A file opened in the list: picked, or for a save, the one to write over.
    pub(super) fn chooser_chosen(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        let Some(chooser) = &self.chooser else { return };
        match chooser.request.mode {
            Mode::Open => {
                let chosen = self.active_browser().read(cx).chosen().to_vec();
                self.finish(if chosen.is_empty() { vec![path] } else { chosen }, cx)
            }
            Mode::Save => {
                self.chooser_selected(&path, cx);
                self.accept(cx);
            }
            Mode::SaveFiles => {}
        }
    }

    /// The accept button, Enter in the name field, or Ctrl+Enter anywhere.
    pub(super) fn accept(&mut self, cx: &mut Context<Self>) {
        let Some(chooser) = &self.chooser else { return };
        let browser = self.active_browser().read(cx);
        if chooser.request.mode == Mode::Save {
            let typed = chooser.name.as_ref().map(|n| n.read(cx).text().to_string()).unwrap_or_default();
            let dir = browser.save_folder(&typed);
            self.save_as(dir, &typed, cx);
        } else if !browser.chosen().is_empty() {
            let chosen = browser.chosen().to_vec();
            self.finish(chosen, cx);
        } else if chooser.request.picks_folders() {
            // The open folder is the one picked, or one a search found; opening a folder in the
            // list goes into it.
            self.finish(vec![browser.picked_folder()], cx);
        } else if let Some(entry) = browser.selected().cloned() {
            if entry.is_dir() {
                self.go(entry.path, cx);
            } else {
                self.finish(vec![entry.path], cx);
            }
        }
    }

    fn save_as(&mut self, dir: PathBuf, typed: &str, cx: &mut Context<Self>) {
        // A path typed whole goes where it says: "~/Documents/notes.txt", "../notes.txt".
        let target = if typed.contains('/') {
            Some(address::resolve_typed(typed, &dir, &places::home())).filter(|t| t.file_name().is_some())
        } else {
            chooser::save_target(&dir, typed)
        };
        let Some(target) = target else {
            self.say("Type a name for the file", cx);
            return;
        };
        if target.is_dir() {
            if let Some(input) = self.chooser.as_ref().and_then(|c| c.name.clone()) {
                self.set_name(&input, String::new(), cx);
            }
            self.go(target, cx);
            return;
        }
        if !target.parent().is_some_and(|p| p.is_dir()) {
            self.say("That folder doesn't exist", cx);
            return;
        }
        let Some(chooser) = &mut self.chooser else { return };
        if target.exists() && chooser.replacing.as_ref() != Some(&target) {
            chooser.replacing = Some(target);
            cx.notify();
            return;
        }
        self.finish(vec![target], cx);
    }

    /// Opens `dir` in the view, leaving the keyboard where it is: in the name field, typing on.
    fn go(&self, dir: PathBuf, cx: &mut Context<Self>) {
        self.active_browser().update(cx, |browser, cx| browser.navigate(dir, cx));
    }

    fn say(&self, text: &'static str, cx: &mut Context<Self>) {
        self.active_browser().update(cx, |browser, cx| browser.say(text, cx));
    }

    /// Steps back: from a question about replacing a file to the dialog, and from the dialog
    /// out, which ends the process without an answer.
    pub(super) fn cancel(&mut self, cx: &mut Context<Self>) {
        match &mut self.chooser {
            Some(chooser) if chooser.replacing.is_some() => {
                chooser.replacing = None;
                cx.notify();
            }
            _ => leave(),
        }
    }

    /// Writes the answer and ends the process; the service reads it once the process is gone.
    fn finish(&mut self, picked: Vec<PathBuf>, cx: &mut Context<Self>) -> ! {
        let Some(chooser) = &self.chooser else { leave() };
        let browser = self.active_browser().read(cx);
        let reply = chooser.request.reply(&picked, browser.pick_filter(), browser.choices());
        if let Err(error) = chooser::write(&chooser::reply_file(&chooser.exchange), &reply) {
            eprintln!("toca: couldn't write the answer: {error}");
        }
        leave();
    }

    /// The bar under the folder view, and the program's own options above it, when it adds some.
    pub(super) fn render_chooser_bar(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let bar = self.render_chooser_buttons(cx)?;
        let choices = self.active_browser().read(cx).choices();
        if choices.is_empty() {
            return Some(bar);
        }
        let theme = cx.global::<Theme>().clone();
        let mut strip = div()
            .min_h(px(40.))
            .px_3()
            .py_1()
            .gap_x_4()
            .flex()
            .flex_wrap()
            .flex_shrink_0()
            .items_center()
            .border_t_1()
            .border_color(theme.border)
            .bg(theme.surface);
        for (ix, choice) in choices.iter().enumerate() {
            let control = div()
                .id(("chooser-choice", ix))
                .h(px(28.))
                .px_1p5()
                .gap_2()
                .flex()
                .flex_shrink_0()
                .items_center()
                .rounded(theme.small_radius())
                .cursor_pointer()
                .hover(|b| b.bg(theme.hover));
            strip = strip.child(if choice.is_checkbox() {
                let checked = choice.checked();
                let tick = div()
                    .size(px(16.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(3.))
                    .border_1()
                    .text_size(px(10.))
                    .map(|b| match checked {
                        true => b
                            .bg(theme.accent)
                            .border_color(theme.accent)
                            .text_color(theme.on_accent)
                            .child(icons::CHECK),
                        false => b.border_color(theme.muted),
                    });
                control
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.active_browser().update(cx, |browser, cx| browser.toggle_choice(ix, cx));
                    }))
                    .child(tick)
                    .child(choice.label.clone())
            } else {
                control
                    .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                        this.active_browser()
                            .update(cx, |browser, cx| browser.open_choice_menu(ix, event.position(), window, cx));
                    }))
                    .child(div().text_color(theme.muted).child(format!("{}:", choice.label)))
                    .child(choice.selected_label().to_string())
                    .child(div().text_color(theme.muted).child(icons::DROPDOWN))
            });
        }
        Some(div().flex().flex_col().flex_shrink_0().child(strip).child(bar).into_any_element())
    }

    fn render_chooser_buttons(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let chooser = self.chooser.as_ref()?;
        let theme = cx.global::<Theme>().clone();
        let browser = self.active_browser().read(cx);
        let button = |id: &'static str, label: String, primary: bool| {
            div()
                .id(id)
                .h(px(30.))
                .px_4()
                .flex()
                .flex_shrink_0()
                .items_center()
                .rounded(theme.small_radius())
                .cursor_pointer()
                .when(primary, |b| b.bg(theme.accent).text_color(theme.on_accent).hover(|b| b.opacity(0.9)))
                .when(!primary, |b| b.border_1().border_color(theme.border).hover(|b| b.bg(theme.hover)))
                .child(label)
        };
        let cancel = button("chooser-cancel", "Cancel".into(), false);
        let mut bar = div()
            .h(px(52.))
            .px_3()
            .gap_2()
            .flex()
            .flex_shrink_0()
            .items_center()
            .border_t_1()
            .border_color(theme.border)
            .bg(theme.surface);

        let about = match (&chooser.name, chooser.request.picks_folders()) {
            (Some(name), _) => div()
                .flex_1()
                .min_w_0()
                .flex()
                .items_center()
                .gap_2()
                .child(div().text_color(theme.muted).child("Name"))
                .child(
                    div()
                        .w(px(380.))
                        .min_w_0()
                        .h(px(30.))
                        .px_2()
                        .flex()
                        .items_center()
                        .rounded(theme.small_radius())
                        .border_1()
                        .border_color(theme.border)
                        .bg(theme.bg)
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .child(name.clone()),
                ),
            (None, folders) => {
                let text = match (browser.chosen(), folders) {
                    ([], true) => {
                        format!("Folder: {}", address::folder_name(&browser.picked_folder(), &places::home()))
                    }
                    ([], false) => {
                        browser.selected().filter(|e| !e.is_dir()).map(|e| e.name.clone()).unwrap_or_default()
                    }
                    ([one], _) => one.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(),
                    (many, true) => format!("{} folders", many.len()),
                    (many, false) => format!("{} files", many.len()),
                };
                div().flex_1().min_w_0().truncate().text_color(theme.muted).child(text)
            }
        };
        bar = bar.child(about);

        // The name field stays, with the keyboard in it: Enter again replaces, Escape goes back,
        // and typing another name drops the question.
        if let Some(target) = &chooser.replacing {
            let name = target.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            // A file a search found is somewhere else than the folder on screen: say where.
            let question = match target.parent().filter(|parent| *parent != browser.dir()) {
                Some(parent) => {
                    let folder = address::folder_name(parent, &places::home());
                    format!("“{name}” already exists in {folder}. Replace it?")
                }
                None => format!("“{name}” already exists. Replace it?"),
            };
            return Some(
                bar.child(div().flex_shrink_0().child(question))
                    .child(cancel.on_click(cx.listener(|this, _, _, cx| this.cancel(cx))))
                    .child(button("chooser-replace", "Replace".into(), true).on_click(cx.listener(|this, _, _, cx| {
                        let target = this.chooser.as_ref().and_then(|c| c.replacing.clone());
                        this.finish(target.into_iter().collect(), cx);
                    })))
                    .into_any_element(),
            );
        }

        let filters = &chooser.request.filters;
        if !filters.is_empty() {
            let label =
                browser.pick_filter().and_then(|f| filters.get(f)).map_or("All Files".into(), |f| f.label.clone());
            bar = bar.child(
                div()
                    .id("chooser-filter")
                    .h(px(30.))
                    .max_w(px(260.))
                    .px_3()
                    .gap_2()
                    .flex()
                    .items_center()
                    .rounded(theme.small_radius())
                    .cursor_pointer()
                    .text_color(theme.muted)
                    .hover(|b| b.bg(theme.hover).text_color(theme.fg))
                    .on_click(cx.listener(|this, event: &ClickEvent, window, cx| {
                        this.active_browser()
                            .update(cx, |browser, cx| browser.open_pick_filter_menu(event.position(), window, cx));
                    }))
                    .child(icons::glyph(icons::FILTER, theme.text_size, &theme))
                    .child(div().min_w_0().truncate().child(label)),
            );
        }
        Some(
            bar.child(cancel.on_click(cx.listener(|this, _, _, cx| this.cancel(cx))))
                .child(
                    button("chooser-accept", chooser.request.accept_label(), true)
                        .on_click(cx.listener(|this, _, _, cx| this.accept(cx))),
                )
                .into_any_element(),
        )
    }
}
