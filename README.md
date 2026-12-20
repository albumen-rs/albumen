# Albumen

> ## **Pre-alpha. Experimental format. Always keep your original files.**

A cross-platform desktop photo gallery with a lossless photo archive format,
`.mva`.

## What it is and how it works

Albumen stores photographs in `.mva` packs and shows them in a gallery. It is
built around one rule: **the original bytes are preserved.**

- **Original bytes are stored losslessly.** Each photo goes into a pack
  encoded by a codec chosen for its file type. The codec may recompress the
  bytes, but it is lossless: decoding reconstructs the original file
  bit-for-bit.
- **Decoding happens on demand.** A photo is decoded when you export it or
  open the original, and the result is identical to the file you put in.
- **Thumbnails are derived data.** The gallery shows small WebP thumbnails
  (256 px long edge) that Albumen generates. They can be deleted and rebuilt
  at any time.
- **The index is a cache.** A small SQLite database speeds up browsing. It
  can be deleted and rebuilt from the packs.
- **Every entry is verified.** The BLAKE3 hash of each original is recorded
  when it is ingested. `albumen verify` decodes each entry and checks the
  hash.

## Honest expectations

Albumen does not perform magic. It only ever stores your original bytes, so
the space it saves comes from better lossless compression of bytes that were
already compressed.

| File type                  | Typical space saved | Notes                                                       |
| -------------------------- | ------------------- | ----------------------------------------------------------- |
| JPEG                       | ~15–25%             | Target. Depends on the Lepton codec, which is **not implemented yet**. |
| PNG                        | 10–30%              | Later. Not implemented yet.                                 |
| HEIC / HEIF                | ~0%                 | Already efficiently compressed; effectively stored as-is.   |
| Duplicate photos           | Varies              | Identical files are stored once and deduplicated.           |
| Everything else            | Varies              | Stored with generic lossless compression, or unchanged.      |

These figures are **targets, not measurements**. No benchmark has been run.
They will be replaced by measured numbers from the `bench/` harness before
any release.

## Status and roadmap

| Phase | Scope                                            | State            |
| ----- | ------------------------------------------------ | ---------------- |
| 1     | Benchmarks over a permissive photo corpus        | Not started      |
| 2     | Format specification and CLI (`pack`, `unpack`, `verify`, `report`) | Format specified; structures and replay done; CLI still stubs |
| 3     | Fuzzing and test vectors                        | Not started      |
| 4     | Desktop app (Tauri + React)                     | Not started      |

What works today: the on-disk structures (file header, frame, block, entry,
commit record), a writer with the two-barrier commit, a streaming reader, and
an in-memory replay of a pack's log. The readers are tested against
truncation at every byte and every single bit flip. The `Stored` and `Zstd`
codecs and `albumen version` work. The recovery scan, and every subcommand
other than `version`, are not implemented yet.

**Durability caveat:** on some volumes, typically exFAT and FAT USB drives
and network shares, macOS refuses the full flush and Albumen falls back to a
plain `fsync`. The writer records that and the tools must warn about it:
*reduced durability on this volume*. On Windows a new pack's name is durable
only on a best-effort basis, because Windows cannot flush a directory.

## Build

You need a stable Rust toolchain (<https://rustup.rs>). The pinned toolchain
is installed automatically by `rustup`.

```sh
cargo build
cargo test
cargo run -- version
```

Quality gates, the same ones CI runs:

```sh
cargo fmt --check
cargo clippy --workspace --all-targets -- -D warnings
cargo deny check
cargo audit
```

The last two need `cargo install cargo-deny cargo-audit`.

## Warning

The `.mva` format is 0.x. **It may change in incompatible ways at any time.**
Albumen is not yet a tool for keeping the only copy of anything. Keep your
original files until the format is stable and you have verified your own
packs.

## License

Code is licensed under either the [MIT](LICENSE-MIT) or
[Apache-2.0](LICENSE-APACHE) license, at your option. Documentation and the
format specification are licensed [CC-BY-4.0](https://creativecommons.org/licenses/by/4.0/).

## Contributing

See [CONTRIBUTING.md](CONTRIBUTING.md) and the organization-wide
[contributing guide](https://github.com/albumen-rs/.github/blob/main/CONTRIBUTING.md).
