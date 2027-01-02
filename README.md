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

| File type                  | Space saved              | Notes                                                                                                                                                                                                         |
| -------------------------- | ------------------------ | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| JPEG                       | 21.8%                    | Lepton, measured over the corpus's 20 photographs (0.15–8 MB, cameras and phones). Lepton accepted all of them; a JPEG it refuses is kept, stored another way.                                                |
| TIFF                       | 10.8%                    | zstd, driven by two large artwork scans in the corpus.                                                                                                                                                        |
| PNG, GIF, WebP             | Stored as-is             | A format-aware PNG codec was measured and rejected: about 20% is recoverable in principle, but only by reproducing each file's own deflate stream, which stock zlib does for barely half of files (ADR 0010). |
| HEIC / HEIF                | Stored as-is             | Already efficiently compressed; effectively stored as-is.                                                                                                                                                     |
| Duplicate photos           | The block is stored once | Identical files share one block: the second file adds only an entry.                                                                                                                                          |
| Everything else            | Varies                   | Stored with zstd when that helps, or unchanged.                                                                                                                                                               |

These figures are **measured**, not targets: one pass of `albumen-bench`
over the [albumen-corpus](https://github.com/albumen-rs/albumen-corpus) set
(43 photographs, 222 MB without the two recorded duplicates: camera and
phone JPEGs, public-domain NASA and NOAA imagery, artwork scans as PNG and
TIFF), release build, on 2027-01-01. Over the whole set, 222.2 MB of
originals took 198.5 MB in the packs: **10.7% saved**, duplicates counted
once. That whole-set figure follows the corpus's mix, and the corpus is
about a third PNG by bytes, which saves nothing: read the per-type rows for
what to expect from your own files. Run it yourself: fetch the corpus with
the scripts in that repository, then `cargo run --release -p albumen-bench
-- photos`. The corpus is small, so treat the numbers as indicative of the
codec, not as a promise about your library.

## Status and roadmap

| Phase | Scope                                            | State            |
| ----- | ------------------------------------------------ | ---------------- |
| 1     | Benchmarks over a permissive photo corpus        | Working: `albumen-bench` over `albumen-corpus` |
| 2     | Format specification and CLI (`pack`, `unpack`, `verify`, `recover`, `report`, `journal`, `thumbnails`, `index`) | Working end to end |
| 3     | Fuzzing and test vectors                        | Working: 26 frozen vectors (`spec/test-vectors/`), a fuzz CI job, and the `replay` target (`fuzz/`) |
| 4     | Desktop app (Tauri + React)                     | In progress: the app imports a folder of photographs into packs, browses the library as a grid, shows each photograph full size, marks favorites and backs the journal up (ADR 0011); tags, captions and albums are next |

What works today, from the command line:

| Command | What it does |
| --- | --- |
| `albumen pack <pack.mva> <files or directories>` | Adds originals. Never modifies the inputs. Skips a file whose BLAKE3 hash is already in the pack. When the pack is full, goes on in `name-1.mva`, `name-2.mva`, and so on. |
| `albumen verify <pack.mva>` | Decodes every entry and compares BLAKE3 and size with what was recorded. |
| `albumen unpack <pack.mva> <dir>` | Writes every original back bit-for-bit under its stored path. Never overwrites a file. |
| `albumen report <pack.mva>` | Prints a pack's health. Exit status 1 if it is not healthy. |
| `albumen recover <pack.mva> <dir>` | For a damaged pack. Writes every original it can prove: the committed ones, then what is found after the damage, marked *commit unverified*. `--ignore-critical` goes past frames of a kind this tool does not know. |
| `albumen journal [journal.mva] show` | Prints the tags, favorites, captions and albums the journal holds. With no file named, `journal.mva` in the library folder. |
| `albumen journal <journal.mva> export <file>` | Copies the journal. Never overwrites a file. |
| `albumen journal <journal.mva> export-text <file>` | Writes the journal's state as a readable text file, so your work can be read without Albumen. Never overwrites a file. |
| `albumen journal <journal.mva> compact` | Rewrites the journal to hold only the current state, dropping the history of changes. The new journal is written beside this one and checked before it replaces it. Refused for a damaged journal or one ending in an interrupted change. |
| `albumen journal <journal.mva> tag <hash> <tag>` | Also `untag`, `favorite`, `unfavorite`, `caption <hash> [text]`, `album <name>`, `album-add <id> <hash>`, `album-remove <id> <hash>`, `album-delete <id>`. |
| `albumen thumbnails <pack.mva> build` | Makes the 256 px WebP thumbnail of every committed JPEG, PNG, GIF, WebP, BMP and TIFF in the pack, upright, and appends it to `<pack.mva>.thumbs`. Entries already done are left alone; `--again` makes them again and then rewrites the file with only the newest thumbnail of each. |
| `albumen thumbnails <pack.mva> status` | Says how many of the pack's originals have a thumbnail. Nothing is created or changed. |
| `albumen thumbnails <pack.mva> extract <hash> <file>` | Writes one thumbnail to a file. Never overwrites a file. |
| `albumen index [index.sqlite] rebuild <pack or folder>...` | Makes the index hold exactly the packs given: each file, or every `.mva` directly inside each folder. With no file named, `index.sqlite` in the library folder. What it held before is replaced. A pack that cannot be read is skipped and reported. |
| `albumen index <index.sqlite> status <pack or folder>...` | Says for each pack whether the index is up to date with it. Nothing is created or changed. |
| `albumen index <index.sqlite> list [--taken] [--camera TEXT] [--from DATE] [--to DATE]` | Prints entries the index holds: hash, original size, name, codec, offset, and the pack that holds them. With `--taken` or any filter, only entries whose camera wrote a date, in date order, oldest first; `--camera` matches the make or model exactly, and the dates are inclusive `YYYY-MM-DD` bounds. Nothing is created or changed. |
| `albumen index <index.sqlite> search <text>` | Prints the entries whose stored name holds the text, compared exactly: `Paris` does not find `paris`. Nothing is created or changed. |
| `albumen index <index.sqlite> find <hash>` | Says where an original named by its BLAKE3 hash is stored, what it is, and — once `photos` has read it — its dimensions, orientation, date taken and camera. |
| `albumen index <index.sqlite> photos <pack or folder>... [--again]` | Fills the index's photo metadata from the originals: dimensions, orientation, date taken, camera make and model, read from each original's own header after its hash has been proved. A Lepton-compressed original is decoded for this, a fraction of a second each. |

Thumbnails are only a cache and **can always be rebuilt**: delete
`<pack.mva>.thumbs` and run `build` again. The pack is never written to while
they are made, and a pack without its thumbnails is complete. HEIC, HEIF and
AVIF originals get thumbnails **only in a build with the optional `heic`
feature** (`cargo build --features heic`, which needs the system libheif —
`apt install libheif-dev`, `brew install libheif`, or vcpkg's dynamic triplet
on Windows; `albumen version` says whether your build has it). Without it,
those originals are listed as skipped and the archive is untouched. The
feature links the system libheif (LGPL) dynamically and embeds nothing;
there is no encoder in Albumen.

The index is one SQLite file, `index.sqlite`, in the library folder
(`Documents\Albumen`). It lists what the packs hold, one row per committed
entry, so a library can be browsed without opening every pack. It is only a
cache and **can always be rebuilt**: delete it and run `rebuild` again. It
holds none of your own work, which is in the journal, and no pack is ever
written to while it is made. A pack is up to date in it while the pack file's
length is unchanged; after you pack more into it, `status` says it is stale
and `rebuild` reads it again. A pack or folder you name that is not there is
an error, and the index is left as it was.

The library folder is `Albumen` inside your Documents folder. `--library
DIR` names another folder for one run, and `albumen where` prints where
the journal and the index are and what decided each path. A file named
on the command line always beats the default. Packs are never defaulted:
they live on whatever disk holds the photographs.

Tags, favorites, captions and albums are your own work and **cannot be
rebuilt** from the packs. They live in one journal file, `journal.mva`,
which belongs in the library folder (`Documents\Albumen`). The first change
creates it, and its folder. Every change is made durable before the command
returns. **Back the journal up**: `albumen journal <journal.mva> export`
copies it, and deleting it loses your albums, favorites, tags and captions.

Underneath: the on-disk structures, a writer with the two-barrier commit, a
streaming reader, and an in-memory replay. The readers are tested against
truncation at every byte and every single bit flip. A round trip through
real files, `pack` then `unpack`, is tested to give the same bytes back under
the same names, including a Windows file name with an unpaired surrogate.

A pack aims at 64 MiB (`--target-size`) and is never filled past the entry
cap. When either is reached, the rest of the import goes into the next pack
of the same name: `photos.mva`, then `photos-1.mva`, `photos-2.mva`. Running
the same command again goes on where the last run stopped, so nothing is
left for you to pack again. A file is only deduplicated against the pack it
goes into, so a duplicate whose original is in another pack is stored again.
You can pack the folder that holds the packs: they are skipped, never stored.

Recovery never presents a file found after the damage as committed, and writes
nothing that does not decode to its recorded hash. A pack is never repaired in
place: recovery only reads it.

Not implemented yet: format-aware codecs beyond JPEG, and tags, captions and albums from the desktop app (favorites are there).
No GPS coordinates are read: they are your location history.

**Durability caveat:** on some volumes, typically exFAT and FAT USB drives
and network shares, macOS refuses the full flush and Albumen falls back to a
plain `fsync`. The writer records that and the tools must warn about it:
*reduced durability on this volume*. On Windows a new pack's name is durable
only on a best-effort basis, because Windows cannot flush a directory.

## Build

You need a stable Rust toolchain, 1.99.1 or later (<https://rustup.rs>). The pinned toolchain
is installed automatically by `rustup`.

```sh
cargo build
cargo test
cargo run -- version   # any subcommand works: pack, unpack, verify, report
```

Using the built binary:

```sh
cargo run -- pack photos.mva ~/Pictures/2024
cargo run -- verify photos.mva
cargo run -- unpack photos.mva ~/restored
```

The exit status is `0` only when everything asked for succeeded, and `1`
when anything was skipped, failed, or did not verify.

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
