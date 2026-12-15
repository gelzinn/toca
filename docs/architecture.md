# How toca is built

toca is a Rust workspace of two crates, a few scripts that test it without touching your
desktop, and one vendored crate.

```text
crates/core     toca-core: everything with no window, tested on its own
crates/app      toca: the window, built on GPUI, and the file chooser service
scripts/        install, and the tools that drive the app in a private session
share/          the launcher entry and the icon
vendor/         GPUI's Linux renderer with one line changed (see vendor/README.md)
docs/           this, how to work on it, and the README's screenshot
```

## The rule between the crates

What can be decided without a display goes in `crates/core`: reading folders, sorting,
search, the trash, copying and moving, git, thumbnails, the drives, the settings and the
files they're kept in. Its tests make folders in a temporary directory and check the result,
so they run anywhere `cargo test` does, with no window and no desktop.

`crates/app` turns that into the window: what's drawn, the keys and the mouse, and the work
it hands to other threads. When something there grows logic that could be tested without a
window, it moves to the core.

## Processes

- `toca [folder]` opens a window. Each window is its own process, so what windows share goes
  through files: before writing one, toca reads it again, so it never writes over what
  another window saved meanwhile.
- `toca --portal` is the desktop's file chooser, started by xdg-desktop-portal over D-Bus.
  For each dialog a program asks for, it starts `toca --choose <folder>`, which reads the
  request from `request.json` in that folder and writes the answer to `reply.json`. When that
  window can't open, the request goes on to the next backend in the portal's list.

## The app crate

| Where | What |
| --- | --- |
| `main.rs` | Starting up: the window, the chooser or the portal service; the key bindings |
| `workspace/` | The window: the sidebar, the tabs, the preview pane, the settings page, the chooser's bar, mounting and unmounting drives, unlocking encrypted ones |
| `browser/` | One folder view, one per tab: the toolbar, the list in its three views, selection, menus, drag and drop, search, properties |
| `settings_page.rs`, `shortcuts.rs`, `add_account.rs`, `cloud_trash.rs` | The settings page, with the cloud accounts; the F1 sheet; the sheet adding an account or signing one in again; the sheet showing an account's trash |
| `text_input.rs`, `context_menu.rs`, `scrollbar.rs` | Widgets used across the window |
| `file_ops.rs`, `clipboard.rs` | Changes on disk shared by every tab: copies and moves, the undo list, the clipboard |
| `prefs.rs`, `layout.rs`, `theme.rs` | Settings, layout and theme as GPUI globals: a change shows in every tab |
| `bookmark_watch.rs`, `mount_watch.rs`, `desktop_watch.rs` | Following bookmarks, drives and the desktop's theme as they change |
| `cloud_mounts.rs` | Mounting the cloud accounts the sidebar shows, as toca starts and as one is signed in, and which accounts are in trouble, asked again every minute until they're fine |
| `keeping.rs`, `file_watch.rs` | The folders kept in cloud accounts and what their runs did, followed as the timers write it; following a file or a folder for changes |
| `thumbs.rs`, `icons.rs`, `ink.rs` | Thumbnails in memory, file icons as Nerd Font glyphs, and where each glyph's drawing sits |
| `portal.rs`, `file_manager.rs`, `dev_tools.rs` | The file chooser service; the "Show in folder" service (`org.freedesktop.FileManager1`); the terminals and editors found at startup |

## The core crate

| Module | What |
| --- | --- |
| `listing`, `natural`, `mime` | Reading a folder, ordering names as people do, and file types |
| `search` | Finding files by name below a folder, on several threads |
| `sizes` | What folders hold, counted in the background and remembered |
| `ops`, `trash`, `archive` | Making, renaming, copying and moving files, the freedesktop trash, and taking archives apart through bsdtar |
| `places`, `drives`, `mounts` | The sidebar's places and bookmarks, the drives, and the mount table |
| `thumbnails`, `preview`, `facts` | Thumbnails in the shared cache, what the preview and the properties show |
| `git`, `launch`, `chooser`, `shown` | Git's state, handing files to other programs, the portal's requests, and what other programs ask to be shown |
| `cloud`, `sign_in`, `cloud_trash`, `cloud_transfer` | Cloud accounts through rclone: which it has, what each may do, whether its sign-in works, and mounting each as a drive; adding one, or signing it in again, through rclone's questions; what an account's trash holds, and deleting from it for good; copying or moving from one account to another |
| `keep` | Folders kept in a cloud account: the list, the user's systemd timer for each, and the runs (`toca --keep`) that copy what's new |
| `address`, `fmt` | Paths as the address bar shows them, and sizes and dates in words |
| `settings`, `layout`, `sidebar`, `theme`, `store` | What's remembered, the Omarchy theme, and where it's all kept |

## Off the window's thread

The window's thread only draws and reacts. Anything that touches the disk runs elsewhere and
sends its result back: reading a folder, search (a parallel walk that hands over hits in
batches), folder sizes (a pool below the window in priority, and one thread for a spinning
disk so its head doesn't jump between readers), thumbnails, git, and copies. Results that
arrive together are taken together, so a burst of them redraws once.

## What toca keeps

| What | Where |
| --- | --- |
| Settings | `$XDG_CONFIG_HOME/toca/settings` |
| Views, columns, pane widths, hidden files, the order of Places | `$XDG_STATE_HOME/toca/layout` |
| Folder sizes | `$XDG_STATE_HOME/toca/folder-sizes` |
| The drives' order | `$XDG_STATE_HOME/toca/drives` |
| Bookmarks and drives hidden from the sidebar, and whether it lists unmounted drives | `$XDG_STATE_HOME/toca/sidebar` |
| Folders kept in a cloud account | `$XDG_CONFIG_HOME/toca/kept.json` |
| Their timers | `$XDG_CONFIG_HOME/systemd/user/toca-keep-<id>.service` and `.timer` |
| How each one's last run went, or how far the one going has got | `$XDG_STATE_HOME/toca/kept/<id>` |
| Bookmarks | GTK's, in `$XDG_CONFIG_HOME/gtk-3.0/bookmarks`, shared with other file managers |
| Thumbnails | The freedesktop cache, `$XDG_CACHE_HOME/thumbnails`, shared the same way |
| Deleted files | The freedesktop trash, on each drive |

toca's own files are `name=value` lines, but for the kept folders' list in JSON, written
beside the old file and renamed over it, so a crash mid-write leaves the old one.
