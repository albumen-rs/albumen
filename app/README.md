# Desktop app (Phase 4)

The Albumen desktop app: a Tauri 2 window over `albumen-core`. Its design
is [ADR 0011](../docs/adr/0011-desktop-app.md). The app calls the core
crate directly from Rust, and no file is read or written from JavaScript.

**What is here:** the library as a grid of thumbnails grouped by month,
each photograph full size (arrow keys move, Home and End jump, Escape
closes), search by file name, one action that builds the index and the
thumbnails with a Cancel, and the journal's path and its backup reminder
always in the status bar. **Not yet:** importing from the app, albums,
tags and favorites.

To see photographs, a pack has to be in a source folder: for now packs
are made from the command line (`cargo run --bin albumen -- pack
photos.mva <a folder>`), then **Add packs…** names the pack or its
folder, and **Build index and thumbnails** does the rest.

## Run it

You need [Node](https://nodejs.org) (the current LTS), Rust as the
workspace pins it, and on Linux the WebKitGTK development packages that
[Tauri lists](https://v2.tauri.app/start/prerequisites/).

```
cd app
npm install
npm run tauri dev
```

## How it is laid out

| Path                   | What it is                                            |
| ---------------------- | ----------------------------------------------------- |
| `src/`                 | The window: React and TypeScript, built by Vite        |
| `src/lib/bridge.ts`    | The only file that talks to Rust; the types are the contract |
| `src/lib/view.ts`      | Pure functions over what Rust answered, unit-tested    |
| `src/components/`     | The grid and the photo view                           |
| `src-tauri/`           | The Rust crate `albumen-app`, a workspace member       |
| `src-tauri/src/gallery.rs`, `library.rs`, `sources.rs`, `jobs.rs` | Window-free logic, with ordinary Rust tests |
| `scripts/check-licences.mjs` | The npm allow-list check, since `cargo deny` cannot see npm |

The library folder is `Documents\Albumen` unless another is named
(ADR 0008). The app remembers the packs it shows in `sources.txt` there,
one path per line; it is plain text and safe to edit by hand.

## Check it

From the repository root, the workspace gates cover the Rust crate:
`cargo test --workspace`, `cargo clippy --workspace --all-targets -- -D warnings`,
`cargo deny check`. From `app/`:

```
npm test              # the pure front-end functions
npm run build         # what CI builds before the Rust gates
npm run check:licences
```

## Limits

Only Windows is tested by hand; macOS and Linux are built and tested by
CI, and nothing there checks that pixels render. The icon is still the
Tauri template's. There is no installer.
