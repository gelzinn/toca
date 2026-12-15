# Working on toca

## Build and run

You need Rust 1.100 or later and a Wayland session; on Omarchy everything else is there.

```sh
cargo run -- ~/Pictures     # a window on a folder
cargo test                  # the core's tests, and the app's few
cargo fmt                   # before every commit; the tree is kept formatted
scripts/install             # a release build in ~/.local/bin, with its launcher entry
```

Every pull request runs `.github/workflows/ci.yml` on Ubuntu 24.04: `cargo fmt --check`, the tests
and a build.

## Seeing a change without opening it on your screen

`scripts/fixture` builds a made-up project in `target/fixture`: pictures, a video, a PDF, and
a git repository with changes. `scripts/look` starts the app on a private headless sway and
screenshots it, so nothing opens on your desktop, and drives it with keys and a virtual
mouse first:

```sh
scripts/fixture
scripts/look -k "Down Down F2 :new-name Return" -- target/fixture/project
scripts/look -k "@300,447 rclick" -o target/menu.png -- target/fixture/project
scripts/look -c -k "ctrl+comma" -- target/fixture/project
```

- A word in `-k` is a key (`Down`, `Return`), `ctrl+h` holds a modifier, and `:text` types.
- `@X,Y` moves the mouse; `click`, `rclick`, `dclick`, `press` and `release` use it there.
- `-c` reads a made-up config, with made-up bookmarks, instead of yours: use it for anything
  that changes settings, and for screenshots to share. Delete
  `target/fixture/config/toca/settings` afterwards.
- What the app deletes goes to `target/look-data/Trash`. The terminal, the editors and
  `xdg-open` are stand-ins that only log their arguments to `target/look-launched.log`.
- The window's layout is kept in `target/look-state`; delete `target/look-state/toca/layout`
  after a test that changes the view.

`scripts/portal-check` tests the file chooser from end to end: it starts `toca --portal` on a
private D-Bus and sway, asks it for open and save dialogs as the portal would, types into the
windows that open, and checks every answer. Run it after a change to the list, the toolbar or
the chooser.

## Releasing

The version is the workspace's, in the root `Cargo.toml`. Tag the commit to release and write
its notes; GitHub builds the archive:

```sh
git tag v0.2.0 && git push origin v0.2.0
gh release create v0.2.0 --title v0.2.0 --notes-file notes.md
```

The tag starts `.github/workflows/release.yml`. It checks that the tag names the version in
`Cargo.toml`, runs `scripts/package` on Ubuntu 24.04, checks that the archive's `toca` runs,
and attaches the archive and its `.sha256` to the release, in about ten minutes. It builds on
Ubuntu rather than Arch because a binary needs at least the glibc it was built against, and
Ubuntu's is older, so the archive runs on more distributions. The run's summary says which
glibc it needs.

If the workflow gets there before the release does, it leaves a draft with the archive and no
notes. Publish that one with its notes instead of creating it:

```sh
gh release edit v0.2.0 --notes-file notes.md --draft=false
```

A pull request that changes the workflow, `scripts/package`, `scripts/install`, `share/`,
`vendor/` or the Cargo files builds the archive too, without publishing it: it's in the run's
artifacts.

A release is titled by its tag alone. Its notes open with `# toca 0.2.0` and list what changed
since the last one, a line each, told as what you can do now: "Browse…", "See…", "Keep…".
Each line ends with the commits it came from and who made them, as `(1bc68db, eceff18,
@gelzinn)`; GitHub links both.

`scripts/package` makes `target/package/toca-v<version>-linux-<arch>.tar.xz` and its `.sha256`:
the binary without its symbols, its launcher entry, icon and portal file, `install`, the README
and the license. Its files are in order, owned by no one and dated by the commit, so packing the
same build again gives the same archive. Run it yourself to try an archive before a release.

`scripts/get`, the README's one-line install, finds the latest release through the redirect
of `releases/latest` and downloads `toca-<tag>-linux-<arch>.tar.xz` and its `.sha256` from it:
renaming the archive breaks it for everyone who has the line.

The README's install lines name the version and its archive: bring them up to date in the
commit you tag. Archives are `.tar.xz` from the first release this workflow builds (0.2.0's was a
`.tar.gz`), unpacked with `tar xf`.

## Conventions

- Commits follow [Conventional Commits](https://www.conventionalcommits.org), one change each.
- Logic that needs no window goes in `crates/core`, with tests beside it
  (see [architecture](architecture.md)).
- Comments say why, in full sentences. A module starts with a line on what it's for.
- Nothing runs on the window's thread that can wait on the disk.
- toca never overwrites or deletes without the trash or a question first.
