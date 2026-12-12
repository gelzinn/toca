# toca

A fast file manager for [Omarchy](https://omarchy.org) and Hyprland: a list of files beside a
sidebar of places, driven from the keyboard, following the desktop's theme as it changes.

![toca showing a project folder, with a photo selected and its preview](docs/screenshot.png)

## What it does

### Finding your way

- **An address bar.** Each step of the path is a button; a click anywhere else in the bar
  turns it into the full path, selected, to copy or to replace with where to go (`~`, `..`
  and paths of files work too).
- **Fast search.** The glass beside the address bar, `/` or Ctrl+F turns the bar into a search
  that finds files by name anywhere below the open folder as you type, skipping what git
  ignores until Ctrl+H asks for everything.
- **Tabs.** Ctrl+Enter or a middle click opens a folder in a tab behind the one you're in.
- **Bookmarks.** Ctrl+D, the right-click menu, or a folder dragged onto the sidebar puts it
  in Bookmarks, and the menu takes it out again. They're GTK's bookmarks,
  so other file managers and the desktop's file choosers list them too, and the sidebar
  follows a change made in any of them. A right click on a place opens it in a new tab,
  copies its path, removes a bookmark or hides a folder from Places. One on a heading lists
  what its section can show, with a check to hide each or bring it back: a bookmark hidden
  there stays in the bookmarks other programs list, and a section with all of its places
  switched off leaves the sidebar, heading and all. A place dragged onto another in its section takes its
  spot.
- **Computer.** Every drive, with how full it is, as one view; mounted ones show up and go
  away as they're plugged in and out. Tiles at first, a list, or a table with the label,
  format, space used and free, size and where it's mounted, kept apart from the folders' view.
  A right click on a drive there, or Ctrl+M, opens it, copies its path, shows or hides it in
  the sidebar and unmounts it, and one on the empty space switches the view. A drive's
  right-click menu in the sidebar unmounts it too, taking the tabs inside it out first.
  Show Unmounted Drives, in the menu of the Drives heading, lists the drives that aren't
  mounted, dimmed: a click mounts one and opens it. Mounting goes through udisks, as the
  desktop does, which asks for a password when a drive needs one.

### Seeing what's there

- **Three views.** Details is a table whose headings sort, List is the same table with larger
  icons and each file's kind under its name, and Grid lays out large thumbnails. Beside the
  name, the options button picks the columns: the extension, the type (image, video,
  subtitle, document and so on), size, date modified and date created. The buttons on the
  right of the toolbar switch between the views, sort by any column, narrow the folder to
  images, videos, audio, documents, archives or code, and size the icons of the List and Grid
  views. Folders and files are ordered together, so the newest file comes first by date; by
  type or extension, folders come first. The window keeps the view, the columns, the icon size
  and the order for next time.
- **Thumbnails and preview.** Pictures, videos and PDFs show thumbnails, shared with other
  file managers through the freedesktop cache. A pane beside the list previews the selection
  (the picture, the start of a text file, what a folder holds), in a sidebar on the right that
  mirrors the places on the left. It starts closed: Space or its button in the toolbar opens
  it, for every tab of the window. Both sidebars resize by dragging their inner
  edge and keep their widths; a double-click on the edge puts one back as it was.
- **Properties.** Ctrl+I, or Properties at the foot of the right-click menu, shows what's
  selected, or the folder open when nothing is: its kind, where it is, its size (a folder's
  counted through every folder inside, starting from the size remembered), what it holds right
  inside, when it was changed, made and last opened, its permissions, owner and group, and where
  a link points. Several at once show how many and their size together.

### Working with files

- **Several at once.** Ctrl and a click adds a file to the selection or takes it out, Shift and
  a click or an arrow selects everything from the last one clicked, a drag from the list's
  empty space draws a box that selects what it touches, adding to the selection with Ctrl,
  and Ctrl+A selects the whole folder. Delete, cut, copy, Copy Path and the right-click menu
  act on all of them; the status bar says how many and how much they hold, and Esc lets them
  go.
- **Drag and drop.** A file's row or tile drags it, with the rest of the selection when it's
  part of it, onto a folder in the list, a step of the address bar or the parent-folder
  button: the folder is outlined while they're over it, and they move there, or are copied
  with Ctrl held as they're let go. Ctrl+Z puts them back. The address bar's steps drag their
  folders too, all but home and the root, and a tab inside a folder that moves follows it.
- **Careful with files.** Deleting goes to the trash other file managers restore from; only
  Delete inside the trash, or Shift+Delete, deletes for good, and both ask first, except
  Shift+Delete in the trash, which is the answer already. A copy never replaces a file, a
  stopped copy leaves nothing half-written behind, and Ctrl+Z takes back a trash, rename, new
  folder, copy or move.
- **Copies other programs paste.** Ctrl+C and Ctrl+X put the files themselves on the
  clipboard: another file manager pastes them, a browser or a chat attaches them, and a picture
  on its own pastes as the picture. Ctrl+Shift+C copies the paths as text.

### Fitting in

- **The desktop's open and save dialogs.** Through xdg-desktop-portal, toca can be the dialog
  every program opens to pick a file or choose where to save one: the same folder view and
  sidebar, showing only what the program can take, with its file types to choose between. In
  a save dialog the name field has the keyboard; Enter saves, and a name that's taken asks
  first. Ctrl+Enter takes what's selected without opening it, and Esc cancels. Ctrl+F searches
  from any dialog, through its file types, and a file found deep down is saved over where it
  is. When a program takes several files, Ctrl and Shift with a click or an arrow, or Ctrl+A,
  pick more than one; the options a program adds, such as "Open read-only", sit above the
  buttons. If toca's dialog can't open, the request goes on to Folio's, or else GTK's.
- **For developers.** Open a terminal or an editor (Cursor, Zed, VS Code, or Omarchy's own)
  on a folder, copy paths, and see git's state for every file and the branch in the toolbar.
- **Settings.** A click on the gear at the foot of the sidebar, or Ctrl+, opens them as a page
  in place of the tabs (Esc, the arrow back or a place in the sidebar leave it); holding the
  gear down opens a menu of them instead. They turn on what costs more work: folder sizes,
  counted through every folder inside in the background, all folders at once, and remembered,
  so a folder shows its last size the moment it's listed while it's counted again (off until
  asked for), and git's state for files. What was counted is kept even when you leave before
  the count ends, and on a spinning disk the small folders come in first. The page also switches
  each folder of Places, each bookmark and each drive in the sidebar on or off, and whether it
  lists the drives that aren't mounted.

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

## Install

toca needs Rust 1.100 or later to build, and a Wayland session to run. It draws in
Omarchy's font, whose Nerd Font glyphs are its icons; outside Omarchy it needs JetBrainsMono
Nerd Font installed.

```sh
scripts/install
```

builds it and puts `toca` in `~/.local/bin`, with its launcher entry and icon, so it's in the
app launcher. It doesn't take over from your file manager; to open folders in toca:

```sh
xdg-mime default toca.desktop inode/directory
```

To have programs open toca for their file dialogs, put it first in the portal's FileChooser
line, in `~/.config/xdg-desktop-portal/<desktop>-portals.conf` (`hyprland-portals.conf` on
Hyprland), then restart the portal:

```ini
[preferred]
org.freedesktop.impl.portal.FileChooser=toca;folio;gtk
```

```sh
systemctl --user restart xdg-desktop-portal
```

Restarting the portal also ends screen shares and anything else it's serving. Programs that
draw their own dialogs, rather than asking the portal, aren't affected.

`scripts/install --remove` takes it out again.

## What toca keeps

Its settings in `~/.config/toca`, and the window's layout and the folder sizes it counted in
`~/.local/state/toca`. Bookmarks, thumbnails and the trash are the ones every Linux file
manager shares, so nothing is lost moving between them. [docs/architecture.md](docs/architecture.md)
lists each file.

## Working on it

[docs/development.md](docs/development.md) has how to build, test and see a change without
opening it on your screen, and [docs/architecture.md](docs/architecture.md) how the code is
laid out.
