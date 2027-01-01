# Desktop app (Phase 4)

The Albumen desktop app: a Tauri 2 window over `albumen-core`. Its design
is [ADR 0011](../docs/adr/0011-desktop-app.md). The app calls the core
crate directly from Rust, and no file is read or written from JavaScript.

**What is here:** the shell, and a first screen that shows where the
library is, which packs it holds and how each stands against the index,
with the journal's path and its backup reminder always in the status bar.
**Not yet:** browsing photographs, importing, albums, tags and favorites.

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
| `src-tauri/`           | The Rust crate `albumen-app`, a workspace member       |
| `src-tauri/src/library.rs`, `sources.rs`, `jobs.rs` | Window-free logic, with ordinary Rust tests |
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
