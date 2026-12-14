//! toca: a file manager window, the file chooser a program asks the desktop for, or the
//! service that opens those choosers for xdg-desktop-portal, depending on how it's started.

mod activity;
mod add_account;
mod bookmark_watch;
mod browser;
mod clipboard;
mod cloud_mounts;
mod cloud_trash;
mod context_menu;
mod desktop_watch;
mod dev_tools;
mod drag_icon;
mod file_manager;
mod file_ops;
mod file_watch;
mod icons;
mod ink;
mod keeping;
mod layout;
mod mount_watch;
mod portal;
mod prefs;
mod scrollbar;
mod settings_page;
mod shortcuts;
mod text_input;
mod theme;
mod thumbs;
mod workspace;

use std::{path::PathBuf, process::ExitCode, time::Duration};

use gpui::{
    App, Bounds, Focusable, Font, FontWeight, KeyBinding, WindowBounds, WindowOptions, actions, prelude::*, px, size,
};

use crate::{
    browser::*,
    theme::Theme,
    workspace::{CloseTab, NewTab, NextTab, PrevTab, ShowShortcuts, Workspace},
};

actions!(toca, [Quit]);

/// What the process is for: the file manager's window, the chooser window the portal service
/// opens, or the service itself.
enum Start {
    Browse(Option<PathBuf>),
    Choose(PathBuf),
}

fn main() -> ExitCode {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("warn")).init();
    let mut args = std::env::args_os().skip(1);
    let start = match args.next() {
        Some(arg) if arg == "--version" || arg == "-V" => {
            println!("toca {}", env!("CARGO_PKG_VERSION"));
            return ExitCode::SUCCESS;
        }
        Some(arg) if arg == "--portal" => return portal::serve(),
        Some(arg) if arg == "--file-manager-service" => return file_manager::serve(),
        // A run of a folder kept in a cloud account, as its timer starts it.
        Some(arg) if arg == "--keep" => {
            let id = args.next().map(|id| id.to_string_lossy().into_owned()).unwrap_or_default();
            return match toca_core::keep::run(&id) {
                Ok(done) => {
                    println!("toca: {done}");
                    ExitCode::SUCCESS
                }
                Err(why) => {
                    eprintln!("toca: {why}");
                    ExitCode::FAILURE
                }
            };
        }
        Some(arg) if arg == "--choose" => match args.next() {
            Some(dir) => Start::Choose(PathBuf::from(dir)),
            None => {
                eprintln!("toca: --choose needs the folder with the request");
                return ExitCode::from(2);
            }
        },
        first => Start::Browse(first.map(PathBuf::from)),
    };

    // The slowest things to start, each on a thread of its own while GPUI starts.
    gpui_renderer_wgpu::WgpuContext::start_vulkan_instance();
    theme::start_reading_look();
    let platform = gpui_platform::current_platform(false);
    let glyphs = drag_icon::Glyphs(platform.text_system());
    gpui::Application::with_platform(platform).run(move |cx: &mut App| {
        Theme::colors_from_desktop().install(cx);
        theme::apply_look_when_read(cx, {
            let glyphs = glyphs.clone();
            move |cx| warm_fonts(&glyphs, cx)
        });
        cx.set_global(glyphs);
        desktop_watch::start(cx);
        mount_watch::start(cx);
        bookmark_watch::start(cx);
        thumbs::init(cx);
        dev_tools::init(cx);
        layout::init(cx);
        prefs::init(cx);
        if prefs::get(cx).folder_sizes {
            toca_core::sizes::preload();
        }
        file_ops::init(cx);
        context_menu::bind_keys(cx);
        shortcuts::bind_keys(cx);
        add_account::bind_keys(cx);
        cloud_trash::bind_keys(cx);
        settings_page::bind_keys(cx);
        bind_question_keys(cx);
        bind_properties_keys(cx);
        bind_keys(cx);
        text_input::bind_keys(cx);
        cx.on_action(|_: &Quit, cx| file_ops::quit(cx));
        activity::init(cx);

        match start {
            Start::Choose(exchange) => workspace::open_chooser(exchange, cx),
            Start::Browse(arg) => {
                cloud_mounts::start(cx);
                keeping::start(cx);
                open_browser(arg, cx)
            }
        }

        // Screenshots of the window (scripts/look) need it to close by itself.
        if let Some(secs) = std::env::var("TOCA_EXIT_AFTER").ok().and_then(|s| s.parse().ok()) {
            cx.spawn(async move |cx| {
                cx.background_executor().timer(Duration::from_secs(secs)).await;
                cx.update(file_ops::quit);
            })
            .detach();
        }
    });
    ExitCode::SUCCESS
}

/// Matches the window's font against the system's fonts, once for each weight toca draws it in,
/// on a thread of its own. The text system does it the first time it lays out a weight, about
/// 10 ms each with a few thousand fonts installed, and the first frame would wait for it; here
/// it's done while the window waits for its GPU.
fn warm_fonts(glyphs: &drag_icon::Glyphs, cx: &App) {
    let theme = cx.global::<Theme>();
    let (family, size) = (theme.font.clone(), theme.text_size);
    let text = cx.text_system().clone();
    let platform_text = glyphs.0.clone();
    cx.background_executor()
        .spawn(async move {
            let weights = [FontWeight::NORMAL, FontWeight::SEMIBOLD, FontWeight::BOLD];
            text.prewarm_fonts(&weights.map(|weight| Font { weight, ..gpui::font(family.clone()) }));
            // Text given no font is laid out in the system's sans-serif.
            platform_text.layout_line("", size, &[]);
        })
        .detach();
}

fn open_browser(arg: Option<PathBuf>, cx: &mut App) {
    let (dir, select) = start_location(arg);
    let bounds = Bounds::centered(None, size(px(1100.), px(720.)), cx);
    let opening = cx.open_window(
        WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            app_id: Some("toca".into()),
            ..Default::default()
        },
        |window, cx| {
            window.on_window_should_close(cx, |_, cx| file_ops::may_close(cx));
            let workspace = cx.new(|cx| Workspace::new(dir, select, cx));
            let focus = workspace.read(cx).active_browser().read(cx).focus_handle(cx);
            focus.focus(window, cx);
            workspace
        },
    );
    opening.detach_and_log_err(cx);
}

/// Where the window opens: a folder given on the command line, the folder of a file given
/// there (with the file selected), or home.
fn start_location(arg: Option<PathBuf>) -> (PathBuf, Option<String>) {
    let Some(path) = arg.and_then(|p| std::path::absolute(p).ok()) else {
        return (toca_core::places::home(), None);
    };
    if path.is_dir() {
        return (path, None);
    }
    match (path.parent(), path.file_name()) {
        (Some(parent), Some(name)) if parent.is_dir() => {
            (parent.to_path_buf(), Some(name.to_string_lossy().into_owned()))
        }
        _ => (toca_core::places::home(), None),
    }
}

fn bind_keys(cx: &mut App) {
    // An open menu or sheet has the keyboard to itself: Delete or F2 there mustn't reach the list.
    let list = Some("Browser && !Overlay");
    // Single keys and the clipboard shortcuts belong to a text field while one has the keyboard.
    let not_typing = Some("Browser && !TextInput && !Overlay");
    let window = Some("Workspace && !Overlay");
    cx.bind_keys([
        KeyBinding::new("down", SelectNext, list),
        KeyBinding::new("shift-down", ExtendNext, list),
        KeyBinding::new("shift-up", ExtendPrev, list),
        KeyBinding::new("shift-left", ExtendLeft, list),
        KeyBinding::new("shift-right", ExtendRight, list),
        KeyBinding::new("shift-home", ExtendFirst, list),
        KeyBinding::new("ctrl-down", CursorNext, list),
        KeyBinding::new("ctrl-up", CursorPrev, list),
        KeyBinding::new("ctrl-left", CursorLeft, not_typing),
        KeyBinding::new("ctrl-right", CursorRight, not_typing),
        KeyBinding::new("ctrl-space", ToggleSelected, not_typing),
        KeyBinding::new("ctrl-shift-i", InvertSelection, not_typing),
        KeyBinding::new("ctrl-d", Bookmark, not_typing),
        KeyBinding::new("shift-end", ExtendLast, list),
        KeyBinding::new("left", SelectLeft, list),
        KeyBinding::new("right", SelectRight, list),
        KeyBinding::new("ctrl-1", ViewList, list),
        KeyBinding::new("ctrl-2", ViewDetails, list),
        KeyBinding::new("ctrl-3", ViewGrid, list),
        KeyBinding::new("ctrl-=", ZoomIn, list),
        KeyBinding::new("ctrl-+", ZoomIn, list),
        KeyBinding::new("ctrl--", ZoomOut, list),
        KeyBinding::new("ctrl-0", ZoomReset, list),
        KeyBinding::new("up", SelectPrev, list),
        KeyBinding::new("pagedown", PageDown, list),
        KeyBinding::new("pageup", PageUp, list),
        KeyBinding::new("home", SelectFirst, list),
        KeyBinding::new("end", SelectLast, list),
        KeyBinding::new("enter", Open, list),
        KeyBinding::new("ctrl-enter", OpenInNewTab, list),
        KeyBinding::new("backspace", GoParent, list),
        KeyBinding::new("alt-up", GoParent, list),
        KeyBinding::new("alt-left", GoBack, list),
        KeyBinding::new("alt-right", GoForward, list),
        KeyBinding::new("alt-home", GoHome, list),
        KeyBinding::new("ctrl-h", ToggleHidden, list),
        KeyBinding::new("f5", Reload, list),
        KeyBinding::new("ctrl-f", Find, list),
        // Bare "/" only from the list: typed into a text field, it's a character.
        KeyBinding::new("/", Find, not_typing),
        KeyBinding::new("escape", CloseSearch, list),
        KeyBinding::new("alt-enter", Reveal, list),
        KeyBinding::new("space", TogglePreview, not_typing),
        KeyBinding::new("f3", TogglePreview, list),
        KeyBinding::new("ctrl-alt-t", OpenTerminal, list),
        KeyBinding::new("ctrl-alt-e", OpenInEditor, list),
        KeyBinding::new("ctrl-shift-c", CopyPath, list),
        KeyBinding::new("ctrl-m", OpenMenu, list),
        KeyBinding::new("shift-f10", OpenMenu, list),
        KeyBinding::new("menu", OpenMenu, list),
        KeyBinding::new("ctrl-shift-f", OpenFilterMenu, list),
        KeyBinding::new("ctrl-shift-s", OpenSortMenu, list),
        KeyBinding::new("ctrl-shift-o", OpenViewOptions, list),
        KeyBinding::new("ctrl-,", OpenPreferences, window),
        KeyBinding::new("ctrl-i", ShowProperties, list),
        KeyBinding::new("delete", MoveToTrash, not_typing),
        KeyBinding::new("shift-delete", DeleteForever, not_typing),
        KeyBinding::new("f2", Rename, not_typing),
        KeyBinding::new("ctrl-r", Rename, not_typing),
        KeyBinding::new("ctrl-x", CutFiles, not_typing),
        KeyBinding::new("ctrl-c", CopyFiles, not_typing),
        KeyBinding::new("ctrl-v", PasteFiles, not_typing),
        KeyBinding::new("ctrl-a", SelectAll, not_typing),
        KeyBinding::new("ctrl-z", Undo, not_typing),
        KeyBinding::new("ctrl-shift-n", NewFolder, not_typing),
        KeyBinding::new("ctrl-l", EditLocation, list),
        KeyBinding::new("alt-d", EditLocation, list),
        KeyBinding::new("ctrl-q", Quit, None),
        KeyBinding::new("ctrl-t", NewTab, window),
        KeyBinding::new("ctrl-w", CloseTab, window),
        KeyBinding::new("ctrl-tab", NextTab, window),
        KeyBinding::new("ctrl-pagedown", NextTab, window),
        KeyBinding::new("ctrl-shift-tab", PrevTab, window),
        KeyBinding::new("ctrl-pageup", PrevTab, window),
        KeyBinding::new("f1", ShowShortcuts, window),
        KeyBinding::new("ctrl-f", Find, window),
        KeyBinding::new("?", ShowShortcuts, Some("Workspace && !TextInput && !Overlay")),
        KeyBinding::new("shift-/", ShowShortcuts, Some("Workspace && !TextInput && !Overlay")),
    ]);
}
