//! Finding files below the open folder, and the field for it.

use super::*;

/// Typing a word doesn't start a walk per letter: the search waits for a short pause.
pub(super) const SEARCH_DEBOUNCE: Duration = Duration::from_millis(120);

/// A search under the open folder. While one is open, the list shows its results instead of the
/// folder; the folder's own rows and selection are kept for when it closes.
pub(super) struct Search {
    pub(super) input: Entity<TextInput>,
    pub(super) hits: Vec<Hit>,
    pub(super) selected: Option<usize>,
    /// Whether the user has moved the selection; until then it stays on the best match as
    /// better ones arrive.
    pub(super) moved: bool,
    pub(super) running: bool,
    /// Whether something has been typed to look for. Until then the list goes on showing the
    /// folder, and the keys and the mouse act on it.
    pub(super) queried: bool,
    cancel: Arc<AtomicBool>,
    _run: Option<Task<()>>,
    _input_events: Subscription,
}

impl Drop for Search {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

impl Browser {
    pub fn open_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // A search runs under a folder, and the Computer view isn't one.
        if self.computer.is_some() {
            return;
        }
        // The search takes the address bar's place.
        self.location_edit = None;
        if let Some(search) = &self.search {
            let input = search.input.clone();
            input.update(cx, |input, cx| input.select_everything(cx));
            input.read(cx).focus_handle(cx).focus(window, cx);
            return;
        }
        let place = toca_core::address::breadcrumbs(&self.dir, &places::home())
            .pop()
            .map_or_else(String::new, |(label, _)| label);
        let input = cx.new(|cx| TextInput::new(format!("Search in {place}"), cx));
        let events = cx.subscribe(&input, |this, _, event: &InputEvent, cx| match event {
            InputEvent::Changed => this.run_search(cx),
            InputEvent::Submit => this.open_selected(cx),
            InputEvent::Cancel => this.close_search(cx),
        });
        input.read(cx).focus_handle(cx).focus(window, cx);
        self.search = Some(Search {
            input,
            hits: Vec::new(),
            selected: None,
            moved: false,
            running: false,
            queried: false,
            cancel: Arc::default(),
            _run: None,
            _input_events: events,
        });
        cx.notify();
    }

    pub(super) fn close_search(&mut self, cx: &mut Context<Self>) {
        if self.search.take().is_none() {
            return;
        }
        // What was picked among the results isn't on the rows the folder shows again.
        self.chosen.clear();
        self.refocus_list = true;
        if let Some(ix) = self.selected {
            self.scroll.scroll_to_item(ix / self.columns.max(1), ScrollStrategy::Center);
        }
        cx.notify();
    }

    /// Starts over with what's in the search field: the walk in flight is told to stop, and a
    /// new one starts once typing pauses. Results come in batches while it runs.
    pub(super) fn run_search(&mut self, cx: &mut Context<Self>) {
        let root = self.dir.clone();
        // Ctrl+H shows what's normally out of the way: hidden files, and those git ignores
        // (node_modules, build output), which otherwise bury what was looked for.
        let options = search::Options {
            show_hidden: self.show_hidden,
            respect_gitignore: !self.show_hidden,
            ..Default::default()
        };
        let mimes = self.mimes.clone();
        let Some(state) = self.search.as_mut() else { return };
        state.cancel.store(true, Ordering::Relaxed);
        let cancel = Arc::new(AtomicBool::new(false));
        state.cancel = cancel.clone();
        state.hits.clear();
        state.selected = None;
        state.moved = false;
        let query = Query::new(state.input.read(cx).text());
        let was_queried = std::mem::replace(&mut state.queried, query.is_some());
        let Some(query) = query else {
            state.running = false;
            state._run = None;
            // The field emptied: the folder is back, as it was left.
            if was_queried {
                self.chosen.clear();
                if let Some(ix) = self.selected {
                    self.scroll.scroll_to_item(ix / self.columns.max(1), ScrollStrategy::Center);
                }
            }
            cx.notify();
            return;
        };
        // What was picked, among the folder's rows or the last results, isn't on the new ones.
        self.chosen.clear();
        state.running = true;
        state._run = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(SEARCH_DEBOUNCE).await;
            let (tx, mut rx) = futures::channel::mpsc::unbounded::<Vec<Hit>>();
            // The walk runs on its own threads rather than the app's pool: a search from the
            // home folder can take seconds, and the pool has other work to do meanwhile.
            std::thread::spawn(move || {
                search::search(&root, &query, options, &cancel, |mut batch| {
                    for hit in &mut batch {
                        hit.entry.type_name = listing::type_name(&hit.entry, &mimes.mime);
                    }
                    let _ = tx.unbounded_send(batch);
                })
            });
            while let Some(mut batch) = rx.next().await {
                while let Ok(more) = rx.try_recv() {
                    batch.extend(more);
                }
                if this.update(cx, |this, cx| this.add_hits(batch, cx)).is_err() {
                    return;
                }
            }
            this.update(cx, |this, cx| {
                if let Some(search) = &mut this.search {
                    search.running = false;
                    cx.notify();
                }
            })
            .ok();
        }));
        cx.notify();
    }

    pub(super) fn add_hits(&mut self, mut batch: Vec<Hit>, cx: &mut Context<Self>) {
        // In the file chooser, a search finds only what the dialog can pick.
        batch.retain(|hit| self.pickable(&hit.entry));
        let Some(search) = &mut self.search else { return };
        if batch.is_empty() {
            return;
        }
        let kept = search.selected.filter(|_| search.moved).map(|ix| search.hits[ix].entry.path.clone());
        search.hits.extend(batch);
        search::rank(&mut search.hits);
        // Until the user picks, the best match is selected; after, theirs is kept, or none.
        search.selected = match search.moved {
            true => kept.and_then(|path| search.hits.iter().position(|hit| hit.entry.path == path)),
            false => Some(0),
        };
        if !search.moved {
            self.scroll.scroll_to_item(0, ScrollStrategy::Top);
        }
        cx.notify();
    }

    /// The search, while the list shows what it found rather than the folder: from the first
    /// thing typed until the field is emptied or closed.
    pub(super) fn results(&self) -> Option<&Search> {
        self.search.as_ref().filter(|search| search.queried)
    }

    /// The search in the address bar's place: the glass, then the field.
    pub(super) fn render_search_field(&self, search: &Search, focused: bool, theme: &Theme) -> Div {
        div()
            .flex_1()
            .min_w_0()
            .h_full()
            .px_1p5()
            // The bar around adds its own edge to the left, so the space after the glass is
            // wider than the field's own to match.
            .gap_2p5()
            .flex()
            .items_center()
            // Clicks in the field place the caret, and don't reach the bar around it.
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            // The glass in a box as wide as it's drawn, so the space after it is the space before.
            .child(
                div()
                    .w(theme.text_size * theme.ink.get(icons::SEARCH).width.max(0.5))
                    .flex_shrink_0()
                    .flex()
                    .justify_center()
                    .text_color(if focused { theme.accent } else { theme.muted })
                    .child(icons::glyph(icons::SEARCH, theme.text_size, theme)),
            )
            .child(search.input.clone())
    }

    /// The glass beside the address bar: it turns the bar into a search, and back.
    pub(super) fn toggle_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.search.is_some() {
            self.close_search(cx);
        } else {
            self.open_search(window, cx);
        }
    }
}
