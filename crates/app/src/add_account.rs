//! Adding a cloud account, or signing one in again, without leaving the window: rclone's
//! questions one at a time on a sheet over the window, as the shortcuts sheet sits, and the
//! browser for the sign-in itself. Closing the sheet halfway, or toca, stops rclone and takes
//! out the account it had started.

use std::{sync::Arc, time::Duration};

use gpui::{
    App, ClipboardItem, Context, Entity, EventEmitter, FocusHandle, Focusable, KeyBinding, SharedString, Subscription,
    Task, Window, actions, div, prelude::*, px,
};
use toca_core::{
    launch,
    sign_in::{Answer, Asking, IN_BROWSER, Question, SERVICES, Step},
};

use crate::{
    icons,
    text_input::{InputEvent, TextInput},
    theme::Theme,
};

actions!(add_account, [Dismiss, Confirm, Up, Down]);

pub enum Event {
    Dismissed,
    /// An account was added or signed in again.
    Finished,
}

/// Whom the sheet is for.
#[derive(Clone)]
pub enum For {
    New,
    Again { name: String, label: String, kind: String },
}

enum Page {
    Choose,
    /// rclone is answering.
    Waiting,
    Asked(Question, Option<Entity<TextInput>>),
    /// The sign-in is in the browser; the page's address, once rclone says it.
    Browser(Option<String>),
    Done,
    Failed(String),
}

pub struct AddAccount {
    focus: FocusHandle,
    whom: For,
    /// The service chosen, in `SERVICES`.
    service: usize,
    /// The account's name in rclone, once it's known.
    name: String,
    /// The row the keyboard is on: a service, or one of the answers.
    cursor: usize,
    page: Page,
    asking: Arc<Asking>,
    done: bool,
    _step: Option<Task<()>>,
    _watch: Option<Task<()>>,
    _input: Option<Subscription>,
    _quit: Subscription,
}

impl AddAccount {
    pub fn new(whom: For, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let name = match &whom {
            For::New => String::new(),
            For::Again { name, .. } => name.clone(),
        };
        let quit = cx.on_app_quit(|this, _| {
            let (asking, done) = (this.asking.clone(), this.done);
            async move { asking.end(done) }
        });
        let mut sheet = Self {
            focus: cx.focus_handle(),
            whom,
            service: 0,
            name,
            cursor: 0,
            page: Page::Choose,
            asking: Arc::default(),
            done: false,
            _step: None,
            _watch: None,
            _input: None,
            _quit: quit,
        };
        if matches!(sheet.whom, For::Again { .. }) {
            sheet.begin(window, cx);
        }
        sheet
    }

    fn label(&self) -> SharedString {
        match &self.whom {
            For::New => SERVICES[self.service].label.into(),
            For::Again { label, .. } => label.clone().into(),
        }
    }

    fn glyph(&self) -> &'static str {
        match &self.whom {
            For::New if matches!(self.page, Page::Choose) => icons::PLUS,
            For::New => icons::service(SERVICES[self.service].kind),
            For::Again { kind, .. } => icons::service(kind),
        }
    }

    /// Starts with rclone: a new account of the service chosen, or the sign-in again.
    fn begin(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let old = std::mem::take(&mut self.asking);
        std::thread::spawn(move || old.end(false));
        self.page = Page::Waiting;
        self.focus.focus(window, cx);
        let asking = self.asking.clone();
        let (whom, service) = (self.whom.clone(), &SERVICES[self.service]);
        self._step = Some(cx.spawn_in(window, async move |this, cx| {
            let (name, step) = cx
                .background_spawn(async move {
                    match whom {
                        For::New => asking.add(service),
                        For::Again { name, .. } => {
                            let step = asking.renew(&name);
                            (name, step)
                        }
                    }
                })
                .await;
            this.update_in(cx, |this, window, cx| {
                this.name = name;
                this.show(step, window, cx);
            })
            .ok();
        }));
        cx.notify();
    }

    /// Shows what rclone said: a question, the browser's sign-in, or the end.
    fn show(&mut self, step: Step, window: &mut Window, cx: &mut Context<Self>) {
        self._input = None;
        self.focus.focus(window, cx);
        match step {
            Step::Ask(question) if question.name == IN_BROWSER => {
                self.page = Page::Browser(None);
                self.reply(question.state, "true".into(), window, cx);
                self.watch_for_page(cx);
            }
            Step::Ask(question) => {
                let choices = choices(&question);
                self.cursor = choices.iter().position(|(value, _)| *value == question.default).unwrap_or(0);
                let typed = matches!(question.answer, Answer::Text | Answer::Choice { open: true, .. });
                let input = typed.then(|| {
                    let open = !choices.is_empty();
                    let input = cx.new(|cx| {
                        let mut input = TextInput::new(if open { "Or type another" } else { "" }, cx);
                        if !open {
                            let len = question.default.len();
                            input.set_text(question.default.clone(), 0..len, cx);
                        }
                        input
                    });
                    self._input =
                        Some(cx.subscribe_in(&input, window, |this, _, event: &InputEvent, window, cx| match event {
                            InputEvent::Submit => this.confirm(window, cx),
                            InputEvent::Cancel => cx.emit(Event::Dismissed),
                            InputEvent::Changed => {}
                        }));
                    input.read(cx).focus_handle(cx).focus(window, cx);
                    input
                });
                self.page = Page::Asked(question, input);
            }
            Step::Done => {
                self.done = true;
                self.page = Page::Done;
                let asking = self.asking.clone();
                self._step = Some(cx.spawn(async move |this, cx| {
                    cx.background_spawn(async move { asking.end(true) }).await;
                    this.update(cx, |_, cx| cx.emit(Event::Finished)).ok();
                }));
            }
            Step::Failed(why) => {
                let asking = self.asking.clone();
                std::thread::spawn(move || asking.end(false));
                self.page = Page::Failed(why);
            }
        }
        cx.notify();
    }

    /// Answers rclone's question at `state` with `result`.
    fn reply(&mut self, state: String, result: String, window: &mut Window, cx: &mut Context<Self>) {
        if !matches!(self.page, Page::Browser(_)) {
            self.page = Page::Waiting;
        }
        let (asking, name) = (self.asking.clone(), self.name.clone());
        self._step = Some(cx.spawn_in(window, async move |this, cx| {
            let step = cx.background_spawn(async move { asking.answer(&name, &state, &result) }).await;
            this.update_in(cx, |this, window, cx| this.show(step, window, cx)).ok();
        }));
    }

    /// Looks, while the sign-in is in the browser, for the page's address rclone says, for when
    /// the browser didn't open.
    fn watch_for_page(&mut self, cx: &mut Context<Self>) {
        self._watch = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_millis(250)).await;
                let waiting = this.update(cx, |this, cx| {
                    let said = this.asking.page.lock().ok().and_then(|page| page.clone());
                    let Page::Browser(link) = &mut this.page else { return false };
                    if link.is_none() && said.is_some() {
                        *link = said;
                        cx.notify();
                    }
                    link.is_none()
                });
                if !waiting.unwrap_or(false) {
                    break;
                }
            }
        }));
    }

    /// Enter, or the sheet's main button: on to the next step.
    fn confirm(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match &self.page {
            Page::Choose | Page::Failed(_) => self.begin(window, cx),
            Page::Asked(question, input) => {
                let choices = choices(question);
                let typed = input.as_ref().map(|input| input.read(cx).text().trim().to_string()).unwrap_or_default();
                let result = match choices.get(self.cursor) {
                    Some((value, _)) if typed.is_empty() => value.clone(),
                    _ => typed,
                };
                self.reply(question.state.clone(), result, window, cx);
            }
            Page::Done => cx.emit(Event::Dismissed),
            Page::Waiting | Page::Browser(_) => {}
        }
        cx.notify();
    }

    fn rows(&self) -> usize {
        match &self.page {
            Page::Choose => SERVICES.len(),
            Page::Asked(question, _) => choices(question).len(),
            _ => 0,
        }
    }

    fn step(&mut self, down: bool, cx: &mut Context<Self>) {
        let rows = self.rows();
        if rows > 0 {
            self.cursor = if down { (self.cursor + 1).min(rows - 1) } else { self.cursor.saturating_sub(1) };
            if matches!(self.page, Page::Choose) {
                self.service = self.cursor;
            }
            cx.notify();
        }
    }

    fn pick(&mut self, row: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.cursor = row;
        if matches!(self.page, Page::Choose) {
            self.service = row;
        }
        self.confirm(window, cx);
    }
}

/// The answers to pick from: rclone's, or yes and no.
fn choices(question: &Question) -> Vec<(String, String)> {
    match &question.answer {
        Answer::YesNo => vec![("true".into(), "Yes".into()), ("false".into(), "No".into())],
        Answer::Choice { choices, .. } => choices.clone(),
        Answer::Text => Vec::new(),
    }
}

/// The web addresses in rclone's help, to open its guides.
fn links(help: &str) -> Vec<String> {
    let words = help.split_whitespace().filter(|word| word.starts_with("https://"));
    words.map(|word| word.trim_end_matches(['.', ',', ')', ';']).to_string()).collect()
}

impl Drop for AddAccount {
    fn drop(&mut self) {
        let (asking, done) = (self.asking.clone(), self.done);
        std::thread::spawn(move || asking.end(done));
    }
}

impl EventEmitter<Event> for AddAccount {}

impl Focusable for AddAccount {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

fn button(label: &'static str, main: bool, theme: &Theme) -> gpui::Stateful<gpui::Div> {
    div()
        .id(label)
        .flex_shrink_0()
        .px_3()
        .py_1()
        .rounded(theme.small_radius())
        .border_1()
        .text_size(px(12.))
        .when(main, |button| button.bg(theme.accent).border_color(theme.accent).text_color(theme.on_accent))
        .when(!main, |button| button.bg(theme.bg).border_color(theme.border).hover(|button| button.bg(theme.hover)))
        .child(label)
}

impl Render for AddAccount {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.global::<Theme>().clone();
        let label = self.label();
        let again = matches!(self.whom, For::Again { .. });
        let muted = |text: SharedString| div().text_color(theme.muted).child(text);
        let row = |id: (&'static str, usize), selected: bool| {
            div()
                .id(id)
                .px_2()
                .py_1p5()
                .flex()
                .items_center()
                .gap_3()
                .rounded(theme.small_radius())
                .hover(|row| row.bg(theme.hover))
                .when(selected, |row| row.bg(theme.selection))
        };
        let field = |input: &Entity<TextInput>| {
            div()
                .h(px(28.))
                .px_2()
                .flex()
                .items_center()
                .rounded(theme.small_radius())
                .border_1()
                .border_color(theme.accent)
                .bg(theme.bg)
                .child(input.clone())
        };
        let cancel = button("Cancel", false, &theme).on_click(cx.listener(|_, _, _, cx| cx.emit(Event::Dismissed)));
        let go = |name: &'static str| {
            button(name, true, &theme).on_click(cx.listener(|this, _, window, cx| this.confirm(window, cx)))
        };

        let (title, body, buttons): (SharedString, Vec<gpui::AnyElement>, Vec<gpui::AnyElement>) = match &self.page {
            Page::Choose => {
                let services = SERVICES.iter().enumerate().map(|(at, service)| {
                    row(("service", at), at == self.cursor)
                        .on_click(cx.listener(move |this, _, window, cx| this.pick(at, window, cx)))
                        .child(div().w(px(18.)).flex().justify_center().child(icons::service_mark(
                            service.kind,
                            theme.text_size,
                            &theme,
                        )))
                        .child(service.label)
                        .into_any_element()
                });
                let mut body = vec![
                    muted(
                        "You sign in on the service's own page, in your browser: toca never sees your password. \
                         The account then shows in the sidebar as a drive."
                            .into(),
                    )
                    .into_any_element(),
                ];
                body.push(div().flex().flex_col().children(services).into_any_element());
                ("Add an account".into(), body, vec![cancel.into_any_element(), go("Continue").into_any_element()])
            }
            Page::Waiting => {
                let title = if again { format!("Signing in to {label}") } else { format!("Adding {label}") };
                (title.into(), vec![muted("Asking rclone…".into()).into_any_element()], vec![cancel.into_any_element()])
            }
            Page::Asked(question, input) => {
                let mut body: Vec<gpui::AnyElement> = (question.help.lines())
                    .filter(|line| !line.trim().is_empty())
                    .map(|line| div().child(line.trim().to_string()).into_any_element())
                    .collect();
                for link in links(&question.help) {
                    let shown = link.trim_start_matches("https://").to_string();
                    body.push(
                        div()
                            .id(SharedString::from(link.clone()))
                            .text_color(theme.accent)
                            .hover(|text| text.underline())
                            .on_click(move |_, _, _| {
                                if let Err(error) = launch::open_link(&link) {
                                    log::warn!("couldn't open {link}: {error}");
                                }
                            })
                            .child(format!("Open {shown}"))
                            .into_any_element(),
                    );
                }
                if let Some(error) = &question.error {
                    body.push(
                        div().text_color(theme.error).child(format!("That didn't do: {error}.")).into_any_element(),
                    );
                }
                let answers = choices(question).into_iter().enumerate().map(|(at, (value, help))| {
                    let shown = if help.is_empty() { value.clone() } else { help };
                    row(("answer", at), at == self.cursor)
                        .on_click(cx.listener(move |this, _, window, cx| this.pick(at, window, cx)))
                        .child(div().flex_1().min_w_0().child(shown))
                        .into_any_element()
                });
                body.push(div().flex().flex_col().children(answers).into_any_element());
                if let Some(input) = input {
                    body.push(field(input).into_any_element());
                }
                (label.clone(), body, vec![cancel.into_any_element(), go("Continue").into_any_element()])
            }
            Page::Browser(link) => {
                let mut body = vec![
                    div()
                        .child(
                            "rclone opened the service's sign-in page in your browser. Sign in there and allow \
                             access: this goes on by itself once you have.",
                        )
                        .into_any_element(),
                ];
                if let Some(link) = link.clone() {
                    let copied = link.clone();
                    body.push(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(muted("Didn't it open?".into()))
                            .child(button("Open the page", false, &theme).on_click(move |_, _, _| {
                                if let Err(error) = launch::open_link(&link) {
                                    log::warn!("couldn't open the sign-in page: {error}");
                                }
                            }))
                            .child(button("Copy the link", false, &theme).on_click(move |_, _, cx| {
                                cx.write_to_clipboard(ClipboardItem::new_string(copied.clone()))
                            }))
                            .into_any_element(),
                    );
                }
                (format!("Sign in to {label} in your browser").into(), body, vec![cancel.into_any_element()])
            }
            Page::Done => {
                let (title, about) = if again {
                    (format!("{label} is signed in again"), "Its folder works again in a moment.".to_string())
                } else {
                    (
                        format!("{label} is added"),
                        format!("It's called {} in rclone, and shows in the sidebar in a moment.", self.name),
                    )
                };
                (title.into(), vec![div().child(about).into_any_element()], vec![go("Done").into_any_element()])
            }
            Page::Failed(why) => {
                let title =
                    if again { format!("Couldn't sign in to {label}") } else { format!("Couldn't add {label}") };
                let mut why = why.clone();
                if let Some(first) = why.get_mut(0..1) {
                    first.make_ascii_uppercase();
                }
                let close =
                    button("Close", false, &theme).on_click(cx.listener(|_, _, _, cx| cx.emit(Event::Dismissed)));
                (
                    title.into(),
                    vec![div().text_color(theme.error).child(format!("{why}.")).into_any_element()],
                    vec![close.into_any_element(), go("Try again").into_any_element()],
                )
            }
        };
        // Clicking beside the sheet closes it only where nothing would be lost.
        let loose = matches!(self.page, Page::Choose | Page::Done | Page::Failed(_));
        div()
            .key_context("AddAccount Overlay")
            .track_focus(&self.focus)
            .on_action(cx.listener(|_, _: &Dismiss, _, cx| cx.emit(Event::Dismissed)))
            .on_action(cx.listener(|this, _: &Confirm, window, cx| this.confirm(window, cx)))
            .on_action(cx.listener(|this, _: &Up, _, cx| this.step(false, cx)))
            .on_action(cx.listener(|this, _: &Down, _, cx| this.step(true, cx)))
            .id("add-account")
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .bg(theme.bg.opacity(0.75))
            .when(loose, |backdrop| backdrop.on_click(cx.listener(|_, _, _, cx| cx.emit(Event::Dismissed))))
            .child(
                div()
                    .id("account-sheet")
                    .on_click(|_, _, cx| cx.stop_propagation())
                    .w(px(500.))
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
                            .child(icons::glyph(self.glyph(), px(16.), &theme))
                            .child(title),
                    )
                    .child(
                        div()
                            .id("account-body")
                            .max_h(px(360.))
                            .overflow_y_scroll()
                            .flex()
                            .flex_col()
                            .gap_3()
                            .children(body),
                    )
                    .child(div().flex().justify_end().gap_2().children(buttons)),
            )
    }
}

pub fn bind_keys(cx: &mut App) {
    let context = Some("AddAccount");
    cx.bind_keys([
        KeyBinding::new("escape", Dismiss, context),
        KeyBinding::new("enter", Confirm, context),
        KeyBinding::new("up", Up, context),
        KeyBinding::new("down", Down, context),
    ]);
}
