# ADR 0011: The desktop app: Tauri over albumen-core, and what it may depend on

- **Status:** Accepted
- **Date:** 2027-01-01

## Context

The roadmap's last item is a desktop app. `app/` holds a placeholder, and
no dependency for it has been chosen or checked against the licence
policy. Everything the app shows or writes already exists in
`albumen-core`: ingest, the journal (ADR 0005), the thumbnail sidecar
(ADR 0004), the SQLite index (ADR 0006, ADR 0007) and the default library
folder (ADR 0008).

Three things stand between that and a window:

- **There is nothing to show progress with, or to stop.** `ingest`,
  `rebuild_thumbnails`, `index_photos` and `rebuild_index` take a batch
  and return when it is done. Twenty thousand photographs would be a
  frozen window, and a user who cannot cancel closes it.
- **Three pieces the app needs are CLI code**: the folder walk that turns
  an input into `IngestItem`s, the rule that resolves the library folder,
  and the restore path, which is private to the core crate.
- **The licence policy does not reach the app.** ADR 0009 allows an LGPL
  *decoder* behind an optional feature. A desktop shell links the
  operating system's webview, which on Linux is WebKitGTK (LGPL), and it
  does so on every platform by default. The npm tree has no rule at all:
  `cargo deny` cannot see it.

## Decision

1. **Stack: Tauri 2 with React, TypeScript and Vite**, scaffolded by
   `create-tauri-app`, so the versions are the ones Tauri tests together.
   The 3.0 alphas are not used. Checked on crates.io and the npm registry
   on 2027-01-01: `tauri` 2.13, `tauri-build` 2.8 and
   `tauri-plugin-dialog` 2.9 are MIT OR Apache-2.0, as are `wry`, `tao`
   and `webkit2gtk`; `react`, `vite`, `typescript` and the two
   `@tauri-apps` packages are MIT or Apache-2.0. The scaffold's lockfile
   is what gets committed; these numbers are what was seen, not a pin.
2. **The app calls `albumen-core` directly, from Rust.** It never runs the
   CLI, and no file is read or written from JavaScript. Folder pickers
   come from the dialog plugin, with its `xdg-portal` feature rather than
   GTK 3.
3. **Long work runs off the main thread and reports through a Tauri
   channel.** Each job runs on the blocking pool and sends `Progress`
   events to the window over `tauri::ipc::Channel`, which Tauri documents
   for ordered streaming; the event system is not for volume.
4. **Cancelling is a clean stop, between files.** A job holds an atomic
   flag. Core checks it after each file and reports it in its result; the
   file in hand is finished and committed first. Nothing is ever cut
   inside a commit, so a cancelled import is a shorter import, not a
   damaged pack.
5. **Images cross to the window as raw bytes**, through
   `tauri::ipc::Response`: thumbnails as the WebP the sidecar holds, the
   photograph being viewed as its restored original. The asset protocol's
   scope is not widened to the user's photograph folders. One original is
   held in memory whole, as ingest already holds it. This is measured
   before it is kept: on a 22 MB original, and if it is slow, the fallback
   is one app cache folder served over the asset protocol, scoped to that
   folder alone.
6. **The app remembers its packs in a sources list**: `sources.txt` in
   the library folder, one absolute path per line, each a pack or a folder
   that is scanned for packs, `#` starts a comment. The command-line
   tools ignore it. ADR 0008 refused a configuration file because the
   command line had nothing to remember; the app does. It is plain text
   so that a user can read, back up and edit it, and it moves with the
   library folder. The index is not used as the list: rebuilding it needs
   every pack present, and one unplugged disk would then empty the
   gallery.
7. **An import asks for two folders every time**: the photographs, and
   where the packs go. Pack paths are still never defaulted (ADR 0008).
   New packs are named `albumen-<UTC date and time>.mva`, and are appended
   to the sources list.
8. **After an import the app runs the whole pipeline as one job**: ingest,
   then the index, the thumbnails and the photo metadata for the packs it
   wrote. The gallery answers from the index. A pack that is stale or not
   indexed is shown as such with an action to update it; the app never
   answers from rows it knows are wrong.
9. **What the specification obliges is on screen, not in a log.** The
   status bar always names the journal's path and that it must be backed
   up, with one action that copies it (`copy_journal`). Every *reduced
   durability on this volume* warning and every notice of where a torn
   tail was saved is shown after the job that produced it.
10. **The licence rule grows to cover the app.** The Rust allow-list in
    `deny.toml` is unchanged, and the app crate is a workspace member, so
    `cargo deny` and `cargo audit` check its tree like any other. The
    operating system's webview is a system library, linked dynamically
    and never bundled, on every platform; it is recorded here the way ADR
    0009 records libheif. For npm, the first rule: MIT, Apache-2.0,
    BSD-2-Clause, BSD-3-Clause, ISC and 0BSD, and **MPL-2.0 for dependency
    use only**, as `option-ext` is on the Rust side: Vite 8 depends on
    `lightningcss`, which is MPL-2.0, and none of its files is modified.
    The list is checked in CI by a script over the installed tree, since
    `cargo deny` cannot see it. AGPL stays out everywhere, and no GPL,
    AGPL or LGPL *crate* is accepted.
11. **HEIC thumbnails follow the CLI**: the `heic` feature is passed
    through and off by default.
12. **No installer yet.** The app runs from source and CI builds and
    tests it on Linux, Windows and macOS. Bundles, signing and updates
    are their own decision.

## Consequences

- `albumen-core` gains what the app needs, and the CLI keeps its
  behaviour: the folder walk, the library-folder rule (with `dirs`, which
  moves from the CLI crate to the core crate so that the two cannot
  disagree; ADR 0008 put it in the CLI because the CLI was the only
  user), a public restore, and an observer on each long operation.
- CI builds the web front end before the Rust gates, and the Linux runner
  needs the WebKitGTK development packages.
- `SPEC.md` section 13 names `sources.txt`: app state, ignored by the
  tools, safe to delete (the app then shows no pack until one is added).

## What was verified, and what was not

- Verified: the versions and licences named in decision 1, from the
  registries. Verified with the app crate in the workspace, on 2027-01-01:
  `cargo deny check` passes over the real tree, webview crates included,
  so no crate in it is off the allow-list; and every npm package the
  scaffold installs is on decision 10's list (48 with the test runner).
  The scaffold pinned `typescript` 6.0 and `react` 19.3, where the
  registry's "latest" showed TypeScript 7.1.
- Not verified: that WebKit on macOS 11 and later shows the WebP
  thumbnails (WebKit has decoded WebP since Safari 14); only Windows is
  tested locally.

## What the implementation chose

- **Raw bytes over IPC are fast enough (decision 5), measured.** The
  gallery's first screen was run in a release build on Windows over a
  library of 545 photographs: a 21.9 MB PNG (5609 × 3597, stored as-is)
  was restored, proved against its hash and shown in 0.34 s; a 6.0 MB and
  a 5.1 MB Lepton JPEG in 0.23 s and 0.32 s. The asset-protocol fallback
  is not needed. Thumbnails cross the same way: a command returning plain
  `Vec<u8>` sends a JSON list of numbers, so the thumbnail command returns
  a raw response, empty when there is none.
- **A grid of 545 tiles loads its thumbnails as they come near the
  viewport** (one pack of 500 among them). After a jump from the top to
  the end, every visible tile had its thumbnail by the time a capture
  landed about a second later. That is evidence that it keeps up, not a
  frame-rate measurement.
- **One action brings the caches up to date** ("Build index and
  thumbnails"): the index, then each pack's thumbnails, then the
  metadata, as one job with a Cancel. It is the same pipeline an import
  will run.
- **A journal that is not there yet means no favorites yet.** A new
  library has no journal; the gallery must still open. A journal that is
  there and cannot be read is a warning above the grid.
- **An EXIF date of all zeros is no date.** One corpus photograph carried
  `0000:00:00 00:00:00` and made a section titled "0000-00-00 00:00:00";
  core now refuses a zero date (with a fixture), so the CLI is fixed too.
- **The grid's search filters file names in the window**, ignoring case,
  over the list already in memory. The index's exact-byte search is not
  used for it.
- **An import is one sheet: two folders, then what it did.** The
  photographs' folder and the folder for packs are each chosen with the
  dialog plugin (`directory: true`); neither is remembered or defaulted.
  The pack is named under the folder as the user named it, not under its
  canonical spelling, which on Windows carries a `\\?\` prefix that
  belongs in no file a user may edit (found by a run of the real window).
- **The pack folder may not be inside the photographs' folder.** Ingest
  takes every file below the photographs' folder, and skips only the pack
  it is writing and its own sequence; a pack from an earlier import in
  that folder would be taken for a photograph. The reverse (photographs
  inside the packs' folder) is allowed and tested.
- **A stopped import keeps what it stored and leaves the caches to
  Update.** The pack is listed, and the result says to run Update; the
  app does not start the index, thumbnail and metadata pass on its own
  after the user asked to stop. A stop before the first file removes the
  empty pack this import made, and only that file. A folder with no
  files makes no pack.
- **The result shows what the specification obliges (decision 9) and
  what was left out**: each pack with files stored, bytes before and
  after, the saving; reduced-durability and torn-tail notices; files
  that could not be stored or read. The caches then run over the whole
  library, not only the new packs: the index is one file over every
  pack, and packs that are already up to date cost nothing. If the
  sources list cannot be written, the error names the packs, because
  they exist.
- **Names keep the folder they came from.** Ingest stores each file
  under its path relative to the photographs folder's *parent*, so a
   relative to the photographs folder's *parent*, so a
   file `holiday/a.jpg` is shown under that name, not `a.jpg`.
- **A favorite is one commit, made from the photo view.** A star button
  there (or the F key) marks or unmarks the photograph; the grid's star
  is display only, since a tile is one button that opens the photograph.
  Every entry that shares the original's hash is marked with it. A
  **Favorites** filter appears in the toolbar once there is one.
- **"Back up…" copies the journal** (decision 9) into a folder the user
  chooses, as `journal-<UTC date and time>.mva`, never overwriting,
  flushed like the command line's `copy_journal`. It asks for a folder
  with the open dialog rather than a save dialog, so no permission
  beyond `dialog:allow-open` is needed. It is disabled until a journal
  exists, since there is nothing to copy before the first change.
- **A change's notices replace the gallery's journal line** until the
  next load: a reduced-durability volume or a saved torn tail is shown
  above the grid, not in a log.
- **Tags, captions and albums are one panel in the photo view** (the O
  key or an Organise button). The caption saves when the field is left;
  a tag is typed and added with Enter, taken off with the cross on its
  chip; an album is made from the panel and the photograph goes into it
  at once. **The albums sheet** (Albums… in the toolbar) makes, renames
  and deletes albums. Text is trimmed in Rust, so `" sea "` is the tag
  `sea`, and empty text is refused before anything is written.
- **Every change re-reads the gallery before the window updates**, so
  what is shown is always what the journal holds; a tag that collides
  with itself adds nothing, and a deleted album's filter falls back to
  all photographs. The cost is a short wait after each change (seconds
  in a debug build over a 545-photograph library; the release build is
  faster). Album IDs come from the journal's rule (highest living + 1).
- **The grid narrows by tag and by album** with two selects next to the
  search, which combine with it and with the Favorites filter. A
  photograph shown twice (two entries to one original) is starred,
  tagged and captioned once — the journal names the original, not the
  entry.
- **An import does not store a file the library already holds.** Before
  ingesting, the index is brought up to date for the packs listed
  already, every file found is hashed, and one whose hash the index
  holds is left out and named in the result with the pack that holds
  it. Dedupe inside a pack was all the format offered (PR #9); the
  index is what knows the whole library. The cost is one extra read of
  each file before the ingest's own. A stop during that first step
  imports nothing and says so.

## Still open

1. Import, browse and organise were planned for the first version, with
   verify, unpack and recover staying on the command line for now. Import
   and browse are built, and organise is built: favorites, backing the
   journal up, tags, captions and albums. An album cannot be reordered
   (the journal holds a set of members) and has no cover photograph.
2. Installers, signing and updates (decision 12).
3. ~~An icon~~ done: the app's mark is an egg — the white oval with a
   warm yolk, in the app's own palette — drawn flat so it reads at every
   size from 16 px up. It replaces the template icon in every file under
   `app/src-tauri/icons/`, including the Windows store logos and
   `icon.ico`/`icon.icns`. A master 1024 px PNG is kept outside the
   repository with the generator script; the sizes are exported from it.
