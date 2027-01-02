# Architecture

Albumen keeps photographs safe by keeping the original bytes and treating
everything else as rebuildable. This document describes the crates and the
flow of data through them. Status: pre-alpha; the CLI works end to end and
the desktop app has a design (ADR 0011) and browses a library: a grid of
thumbnails, each photograph full size. It imports photographs from a
folder into new packs, and organises the library: favorites, tags,
captions and albums over the journal, and a journal backup. Verify,
unpack and recovery stay on the command line.

```
             original files
                   │
                   ▼
        albumen-core  ── ingest, dedupe, verify, recover
          │          │
          ▼          ▼
  albumen-codecs  albumen-format      ◄── .mva container, no codecs
   Stored, Zstd,       │
   Lepton             ▼
                 .mva pack
```

## Layers

| Crate            | Responsibility                                                    | Depends on                          |
| ---------------- | ----------------------------------------------------------------- | ----------------------------------- |
| `albumen-format` | On-disk layout: constants, frame, block, entry, commit record, and an in-memory log replay. No codecs. | `blake3`, `thiserror`               |
| `albumen-codecs` | One module per codec. Transforms bytes, knows nothing about packs. | `albumen-format`, `zstd`, `lepton_jpeg`, `thiserror` |
| `albumen-core`   | Reading and writing packs, then ingest, dedupe, verify, unpack, report, recover, the journal, the thumbnail sidecar beside each pack, the SQLite index, and the library folder's location. | `albumen-format`, `albumen-codecs`, `blake3`, `image`, `image-webp`, `rusqlite`, `thiserror`, `dirs` |
| `albumen-cli`    | `albumen` binary: `pack`, `unpack`, `verify`, `recover`, `report`, `journal`, `thumbnails`, `index`, `version`. | `albumen-core`, `albumen-format`, `clap` |
| `albumen-bench`  | Benchmark harness: `albumen-bench <photos-dir>` measures a photo directory the way Albumen runs it, and reports what the README's expectations table states. Not published. | `albumen-core`, `albumen-codecs`, `albumen-format`, `blake3`, `thiserror` |
| `app/`           | The desktop app (Phase 4, ADR 0011): a Tauri window in `app/src-tauri` (crate `albumen-app`) over a React front end. It calls `albumen-core` directly and does no file access from JavaScript; images cross as raw bytes. Not published. | `albumen-core`, `tauri`, `tauri-plugin-dialog`, `serde`; npm packages, checked by their own licence gate |

Dependencies only point downwards. `albumen-format` must stay free of codec
code so that reading a container never requires a decoder.

## The one invariant

**Decoding reconstructs the original file bit-for-bit.** Every original
BLAKE3 hash recorded at ingest time must match the hash of the bytes that come
back out. All of the following follow from it:

- Codecs are lossless or refuse the input. There is no "close enough".
- A codec that cannot handle a file falls back to `Stored` (bytes unchanged).
- `verify` means: decode, hash with BLAKE3, compare with the recorded hash.
- A round-trip mismatch is treated as critical data loss (see the org
  `SECURITY.md`).

## What is stored and what is derived

| Data                | Stored in the pack? | Notes                                            |
| ------------------- | ------------------- | ------------------------------------------------ |
| Original bytes      | Yes                 | Losslessly re-encoded, never altered             |
| Original name, size, timestamps | Yes      | Entry table                                      |
| Original BLAKE3     | Yes                 | The proof that a decode is correct               |
| Codec ID and params | Yes                 | Per entry                                        |
| Thumbnails (WebP)   | No, `<pack>.thumbs` beside the pack | Derived. Can be deleted and rebuilt (SPEC 8, ADR 0004) |
| Albums, favorites, tags, captions | No, `journal.mva` in the library folder | **Not rebuildable. Must be backed up.** SPEC 13, ADR 0005 |
| SQLite index        | No, `index.sqlite` in the library folder | Derived. Can be deleted and rebuilt from the packs alone (SPEC 14, ADR 0006); holds no user data |

## Trust model

A `.mva` file is untrusted input. It may be truncated, bit-flipped, or written
by an attacker. Decoders must answer malformed input with an error, never a
panic, a hang, or unbounded allocation. All workspace crates use
`#![forbid(unsafe_code)]`. Untrusted declared sizes are never used as
allocation sizes without a bound.

## Safety model

- Ingest never modifies or deletes the input files.
- Packs are append-only. Writes go to a new block; existing blocks are not
  rewritten.
- The index is a cache. Deleting it loses nothing.
- Recovery scans for frame magic and checks each frame's stored offset, so
  intact blocks in a damaged pack can still be found and extracted (see
  `spec/SPEC.md`).

## Build and quality gates

`cargo build`, `cargo test --workspace`, `cargo fmt --check`,
`cargo clippy --workspace --all-targets -- -D warnings`, `cargo deny check`,
and `cargo audit`. CI runs all of them on Linux, Windows, and macOS. The
desktop app's npm tree is outside `cargo deny`'s sight, so CI also checks
its licences against the list in ADR 0011 (MIT, Apache-2.0, BSD-2-Clause,
BSD-3-Clause, ISC, 0BSD).

## References

- `spec/SPEC.md`: the on-disk format.
- `docs/adr/`: architecture decision records.
- Org-wide policies: <https://github.com/albumen-rs/.github>.
