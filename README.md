# toca

A fast, keyboard-first file manager for [Omarchy](https://omarchy.org) and Hyprland, built in
Rust with GPUI. A list of files beside a sidebar of places, in the desktop's theme, following
it as it changes.

![toca on a made-up project: folder sizes and git's marks in the list, cloud accounts among the drives, and a photo in the preview pane](docs/screenshot.png)

## Highlights

- **Folder sizes at a glance.** Counted in the background through every folder inside, and
  remembered, so a folder shows its size the moment it's listed. Cloud accounts too.
- **Search as you type** below the open folder, skipping what git ignores.
- **Tabs, three views and a preview pane**, with thumbnails shared with other file managers.
- **Cloud accounts as drives.** Google Drive, OneDrive, Dropbox and the others rclone reaches,
  browsed like any folder. Files cut in one account and pasted in another go straight from one
  service to the other, and a folder kept in an account is sent there every 15 minutes.
- **What's going on, at a glance.** Copies, downloads and syncs each get a bar at the foot of
  the sidebar that fills up as they go, with the time left.
- **Git's state for every file**, and the branch in the toolbar.
- **The desktop's open and save dialogs.** Every program that asks xdg-desktop-portal for a
  file can get toca's folder view.
- **"Show in folder" from other programs.** A browser's downloads, for one, ask the desktop's
  file manager over D-Bus (`org.freedesktop.FileManager1`); toca answers, opening the folder
  with the file selected.
- **Careful with files.** Deleting goes to the trash, a copy never replaces a file, and Ctrl+Z
  takes back a trash, rename, copy or move.
- **Drives.** A Computer view with how full each one is; mount and unmount from the sidebar, unlocking encrypted ones (LUKS, BitLocker) with their passphrase or recovery key.
- **The keyboard for everything.** `?` or F1 lists every key in the window.

## Install

### From a release

For Linux on x86_64, in one line:

```sh
curl -fsSL https://raw.githubusercontent.com/gelzinn/toca/main/scripts/get | sh
```

It downloads the latest release's archive, checks it against its checksum and runs the
`install` inside. Run it again to update; `TOCA_VERSION=0.2.2` before `sh` picks a release, and
`sh -s -- --remove` takes toca out.

Or by hand: each release has an archive with the binary and an install script.

```sh
curl -LO https://github.com/gelzinn/toca/releases/download/v0.2.2/toca-v0.2.2-linux-x86_64.tar.xz
curl -LO https://github.com/gelzinn/toca/releases/download/v0.2.2/toca-v0.2.2-linux-x86_64.tar.xz.sha256
sha256sum -c toca-v0.2.2-linux-x86_64.tar.xz.sha256
tar xf toca-v0.2.2-linux-x86_64.tar.xz
toca-v0.2.2-linux-x86_64/install
```

`install` puts `toca` in `~/.local/bin`, with its launcher entry and icon, so it's in the app
launcher. Running a newer release's `install` updates it, and `install --remove` takes it out.

The binary needs glibc 2.39 or later and libxkbcommon, as Ubuntu 24.04 and current Arch have
them, a Wayland session, and a graphics driver for Vulkan or OpenGL.

### From source

toca needs Rust 1.100 or later to build:

```sh
git clone https://github.com/gelzinn/toca
cd toca
scripts/install
```

`scripts/install` builds a release and installs it the same way; after a `git pull`, run it
again to update.

### What else it uses

- **Fonts.** toca draws in Omarchy's font, whose Nerd Font glyphs are its icons. Outside
  Omarchy it needs JetBrainsMono Nerd Font installed.
- **rclone**, for cloud accounts. Without it, a click in Settings installs it.
- **bsdtar**, from libarchive, takes archives apart, and **setsid**, from util-linux, runs it
  on its own; on Arch both come with the base system. Without them, archives open only in a
  program set for them.
- **LibreOffice**, if it's there, draws the first page of an Office document in the preview
  pane.

## Make it your file manager

Installing toca doesn't take over from your file manager. To open folders in toca:

```sh
xdg-mime default toca.desktop inode/directory
```

`scripts/install` also puts toca's "Show in folder" service in your own D-Bus services, which
the bus reads before the system's, so it answers in place of another file manager's from the
next time that service is started.

To have programs open toca for their file dialogs, put it first in the portal's FileChooser
line, in `~/.config/xdg-desktop-portal/<desktop>-portals.conf` (`hyprland-portals.conf` on
Hyprland):

```ini
[preferred]
org.freedesktop.impl.portal.FileChooser=toca;folio;gtk
```

Then restart the portal:

```sh
systemctl --user restart xdg-desktop-portal
```

Restarting the portal also ends screen shares and anything else it's serving. Programs that
draw their own dialogs, rather than asking the portal, aren't affected. If toca's dialog can't
open, the request goes on to Folio's, or else GTK's.

## What it does

### Finding your way

- **Address bar.** Each step of the path is a button, and right-clicking it opens that
  folder's menu. A click anywhere else in the bar turns it into the full path, selected, to
  copy or to replace with where to go; `~`, `..` and paths of files work too.
- **Search.** The glass beside the address bar, `/` or Ctrl+F turns the bar into a search that
  finds files by name anywhere below the open folder as you type. It skips what git ignores
  until Ctrl+H asks for everything, and Alt+Enter shows a result in its folder.
- **Tabs.** Ctrl+Enter or a middle click opens a folder in a tab behind the one you're in.

### The sidebar

- **Places, Bookmarks and Drives**, each in its own section. A place dragged onto another in
  its section takes its spot; dragged out of the window, its folder goes to the program it's
  let go over, as a folder from the list does. The trash and the whole file system stay.
- **Bookmarks** are GTK's, so other file managers and the desktop's file choosers list them
  too, and the sidebar follows a change made in any of them. Ctrl+D, the right-click menu, or
  a folder dragged onto the sidebar adds one.
- **Right-click menus.** On a place: open it in a new tab, copy its path, remove a bookmark,
  unmount a drive or hide a folder. On a section's heading: a check for each place it can
  show, to hide it or bring it back.
- **Hiding.** A bookmark hidden in toca stays in the bookmarks other programs list, and a
  section with all of its places switched off leaves the sidebar, heading and all.

### Drives

- **Computer** shows every drive and how full it is, as tiles, a list, or a table with the
  label, format, space used and free, size and where it's mounted. Drives show up and go away
  as they're plugged in and out. The drives show at once and each one's space as it comes, so
  one that doesn't answer holds up nothing else.
- **Its right-click menu**, or Ctrl+M, opens a drive, copies its path, shows or hides it in
  the sidebar and unmounts it. One on the empty space switches the view.
- **Unmounting** from the sidebar takes the tabs inside the drive out first.
- **Show Unmounted Drives**, in the menu of the Drives heading, lists the drives that aren't
  mounted, dimmed: a click mounts one and opens it. Mounting goes through udisks, as the
  desktop does, which asks for a password when a drive needs one.

### Cloud accounts

The accounts are rclone's. toca mounts each one signed in through rclone, and it's a drive in
the sidebar and in Computer, with its service's mark.

- **Adding one.** Settings adds an account, or signs one in again once its sign-in expired, on
  a sheet over the window, with no terminal: Google Drive, OneDrive, Dropbox, Box or pCloud,
  rclone's questions one at a time, and the sign-in on the service's own page, in your
  browser. Closing the sheet halfway leaves nothing behind. Accounts of other services, such
  as S3, WebDAV or SFTP, are set up with `rclone config` and show up too.
- **Browsing.** An account is browsed like any folder, and toca reads only what you open: no
  thumbnails or git status there. Settings shows how much of each one's space is used and
  what it lets toca do with your files, and its switch takes it out of the sidebar. An account
  signed in again with leave to change files, or only to see them, is mounted again to match.
- **Opening.** A file opened there is brought down first, with how far that's got and Esc to
  stop it: all of it, or for a video or a song only its start and end, enough for the player
  to begin. Google's own documents, Docs, Sheets and Slides, which the mount may give as empty
  files, come down whole as a read-only copy that opens instead.
- **Previewing.** The preview pane shows a file there without opening it: the start of a text,
  or the picture of an image, a PDF's or an Office document's first page, for files up to
  64 MB, brought down into rclone's cache rather than into your folders. Download, in the pane
  or the file's menu, keeps a copy in Downloads, and Open in Google Drive shows it on Drive's
  site, Google's documents included.
- **Between accounts.** Files and folders cut or copied in one account and pasted in another
  go straight from one service to the other through rclone, counted first so the bar goes
  from 0 to 100%. A move copies first, then takes away only what arrived the same, into the
  first service's trash. A file that can't go, such as a .DS_Store Dropbox doesn't take, stays
  where it was and is named; what did go is kept, and pasting it there again sends what's
  missing. Google's documents arrive as Office files.
- **The trash.** What's deleted there goes to the service's own trash, Google Drive's for
  instance, to be restored from it; an account whose service keeps nothing deleted takes
  Shift+Delete instead. The account's menu, in the sidebar or in Computer, or the menu of
  toca's own Trash, shows Google Drive's trash on a sheet: the files in it and where each was,
  to pick (Space, Ctrl+A) and delete for good (Delete), or the whole trash to empty, each
  asked first. Folders in it go when the trash is emptied, or on Drive's site. The other
  services' trash opens on their own site, as rclone can't reach it.
- **Kept folders.** A folder's menu keeps it in an account: a copy goes there at once, then
  what's new or changed every 15 minutes, through a timer of your own systemd, so it goes on
  while toca is closed. What's deleted on the computer stays in the account. Settings lists
  the kept folders with when each was last sent, or why it couldn't be, in red, and the
  folder's status bar says so too. The menu of a kept folder, and of any folder inside it,
  sends it now or stops keeping it.
- **Trouble.** An account that stopped answering, or that the service is turning away, gets a
  red dot in the sidebar and in Computer, which says what's wrong. It's asked again every
  minute, and the dot goes once it's fine.

### Seeing what's there

- **Three views.**
  - Details is a table whose headings sort.
  - List is the same table with larger icons and each file's kind under its name.
  - Grid lays out large thumbnails.
- **Columns and order.** The options button beside the name picks the columns: extension, type
  (image, video, subtitle, document and so on), size, date modified and date created. The
  toolbar sorts by any column, narrows the folder to images, videos, audio, documents, archives
  or code, and sizes the icons. Folders and files are ordered together, so the newest file
  comes first by date; by type or extension, folders come first. The window keeps all of it
  for next time.
- **Thumbnails and preview.** Pictures, videos and PDFs show thumbnails, shared with other file
  managers through the freedesktop cache. Space opens a pane on the right that previews the
  selection: the picture, a PDF's or an Office document's first page, the start of a text
  file, what a folder holds. Both sidebars resize
  by dragging their inner edge, and a double-click on the edge puts one back.
- **Properties.** Ctrl+I shows what's selected, or the open folder: its kind, where it is, its
  size (a folder's counted through every folder inside), what it holds, when it was changed,
  made and last opened, its permissions, owner and group, and where a link points. Several at
  once show how many and their size together.

### Working with files

- **Several at once.** Ctrl and a click adds a file to the selection, Shift selects everything
  from the last one clicked, a drag from the empty space draws a box, and Ctrl+A selects the
  whole folder. The status bar says how many are selected and how much they hold.
- **Drag and drop.** Files drag onto a folder in the list, a step of the address bar or the
  parent-folder button. They move there, or are copied with Ctrl held as they're let go, and
  Ctrl+Z puts them back. Dragged out of the window, they go to other programs: a browser, a
  chat, another file manager, with their name, or how many there are, beside the pointer as
  inside. The preview's picture drags the file it shows, as its row does.
- **Archives.** Extract Here, in the menu of a zip, a tar in any compression, a 7z or a rar,
  takes out what it holds beside it: the one folder or file inside under its own name, or a
  folder named after the archive holding all of it. Opening an archive no program is set to
  open does the same, in a cloud account too. A zip locked with a password asks for it, and
  asks again when it's wrong; a 7z or rar locked with one isn't something bsdtar can open, and
  toca says so. Esc stops it, and nothing half taken out stays behind, not even when toca
  itself is closed or killed on the way.
- **What's going on, beside the gear.** Copies and moves, downloads, folders kept in a cloud
  account being sent, and deletions each get a row at the foot of the sidebar that fills up
  from 0 to 100% as it goes, with the time left, where there's a count to go by. The latest
  is in front; the pointer over the stack spreads them out, each with a button to stop it
  where it can be stopped.
- **Careful with files.**
  - Deleting goes to the trash other file managers restore from. Delete inside the trash, or
    Shift+Delete, deletes for good after asking; Shift+Delete in the trash is the answer
    already.
  - A copy never replaces a file, and a stopped copy leaves nothing half-written behind.
  - Ctrl+Z takes back a trash, rename, new folder, copy, move or extraction.
- **Copies other programs paste.** Ctrl+C and Ctrl+X put the files themselves on the
  clipboard: another file manager pastes them, a browser or a chat attaches them, and a picture
  on its own pastes as the picture. Ctrl+Shift+C copies the paths as text.

### Open and save dialogs

When a program asks for a file through the portal, toca opens the same folder view and
sidebar, showing only what the program can take, with its file types to choose between.

- In a save dialog the name field has the keyboard. Enter saves, and a name that's taken asks
  first.
- Ctrl+Enter takes what's selected without opening it, and Esc cancels.
- Ctrl+F searches from any dialog, through its file types.
- When a program takes several files, Ctrl, Shift or Ctrl+A pick more than one. The options a
  program adds, such as "Open read-only", sit above the buttons.

### For developers

- Ctrl+Alt+T opens a terminal in the folder, and Ctrl+Alt+E opens it in an editor: Cursor,
  Zed, VS Code, or the one picked in Omarchy.
- Git's state for every file, and the branch in the toolbar.
- Ctrl+Shift+C copies the path, or a line for each selected file.

### Settings

A click on the gear at the foot of the sidebar, or Ctrl+, opens them as a page in place of the
tabs; holding the gear down opens a quick menu of them instead.

- **Folder sizes** (off until asked for): counted through every folder inside, all folders at
  once, in the background. What was counted is kept even when you leave before the count ends,
  and on a spinning disk the small folders come in first. In a cloud account one listing that
  rclone asks the service for counts every folder below, and isn't asked again for five
  minutes.
- **Git status**: the state of each file in a repository.
- **Cloud**: the accounts, whether each one's sign-in still works, adding them and signing
  them in again, and the kept folders. [Cloud accounts](#cloud-accounts) has all of it.
- **The sidebar**: switch each folder of Places, each bookmark and each drive on or off, and
  whether it lists the drives that aren't mounted.

## Keys

`?` or F1 shows them all in the window.

| Keys | |
| --- | --- |
| Enter, double click | Open |
| Ctrl+Enter, middle click | Open in a new tab |
| Backspace, Alt+Up | Go up a folder; from `/`, to Computer |
| Alt+Left, Alt+Right, the mouse's side buttons | Back and forward |
| Alt+Home | Home folder |
| Letters | Jump to a name |
| Ctrl+L, Alt+D, click the address bar | Type a path, or copy this one |
| `/`, Ctrl+F | Find files below this folder |
| Alt+Enter | Show a search result in its folder |
| Ctrl+click, Shift+click | Add one to the selection, or select from the last one clicked |
| Shift+arrows, Shift+Home, Shift+End, Ctrl+A | Select several from the keyboard, or all |
| Ctrl+arrows, then Ctrl+Space | Move without letting go of the selection, and add the row there |
| Ctrl+Shift+I | Invert the selection |
| F2, Ctrl+R | Rename |
| Delete | Move to the trash; in the trash, delete for good, after asking |
| Shift+Delete | Delete for good: asks first, except in the trash |
| Ctrl+X, Ctrl+C, Ctrl+V | Cut, copy, paste: the files themselves, for other programs too |
| Ctrl+Z | Undo |
| Ctrl+Shift+N | New folder |
| Ctrl+D | Bookmark the selected folders, or the open one |
| Esc | Let go of the selection, or stop a copy |
| Ctrl+1, Ctrl+2, Ctrl+3 | List, details, grid |
| Ctrl+Shift+F, Ctrl+Shift+S, Ctrl+Shift+O | The filter, order and view options menus |
| Ctrl+, | Settings |
| Ctrl+I | Properties of the selection, or of the folder |
| Ctrl+=, Ctrl+-, Ctrl+0 | Larger, smaller, usual icons |
| Space, F3 | Show or hide the preview |
| Ctrl+H | Hidden and git-ignored files, also in the options menu; remembered, and off at first |
| F5 | Reload |
| Ctrl+M, Shift+F10, Menu, right click | The selection's menu, or the folder's: arrows, Enter and Esc in it |
| Ctrl+T, Ctrl+W | New tab, close tab |
| Ctrl+Tab, Ctrl+Shift+Tab | Next and previous tab |
| Ctrl+Alt+T | Terminal here |
| Ctrl+Alt+E | Open the folder in an editor |
| Ctrl+Shift+C | Copy the path, or a line for each selected |
| Ctrl+Q | Quit |

In a text field (renaming, the address bar, search):

| Keys | |
| --- | --- |
| Ctrl+Left, Ctrl+Right | A word back or forward; dots, dashes and underscores are between words |
| Ctrl+Shift+Left, Ctrl+Shift+Right | Select a word back or forward |
| Shift+Home, Shift+End | Select to the start or the end |
| Ctrl+Backspace, Ctrl+Delete | Delete the word before or after |
| Ctrl+A, Ctrl+X, Ctrl+C, Ctrl+V | Select all, cut, copy, paste |

## What toca keeps

Its settings and the list of kept folders in `~/.config/toca`, and their timers in
`~/.config/systemd/user`; the window's layout, the folder sizes it counted and how each kept
folder's last run went in `~/.local/state/toca`. Bookmarks, thumbnails and the trash are the
ones every Linux file manager shares, so nothing is lost moving between them.
[docs/architecture.md](docs/architecture.md) lists each file.

## What's next

A folder sent to a cloud account to free the space it takes on the computer, and a command
line for scripts and agents to drive toca with.

## Working on it

[docs/development.md](docs/development.md) has how to build, test and see a change without
opening it on your screen, and [docs/architecture.md](docs/architecture.md) how the code is
laid out.

## License

[MIT](LICENSE).
