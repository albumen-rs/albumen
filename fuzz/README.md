# Fuzzing

Placeholder. This directory is excluded from the workspace because
`cargo-fuzz` needs a nightly toolchain and its own lockfile.

It is not wired up yet: the `libfuzzer-sys` dependency has not been locked or
run, and its license has only been checked from registry metadata, not with
`cargo deny`. Verify both before the first fuzzing run.

Intended targets, one file per parser:

| Target            | Parses                    | Property                                   |
| ----------------- | ------------------------- | ------------------------------------------ |
| `block_header`    | 49-byte block header      | never panics; rejects bad magic and IDs    |
| `file_header`     | file header               | never panics on truncated input            |
| `footer_index`    | footer and redundant index| never panics; bounds every offset          |
| `zstd_decode`     | zstd frame                | never panics; output bounded by entry size |

Running, once it is set up:

```sh
cargo install cargo-fuzz
cargo +nightly fuzz run block_header
```

Never fuzz with real photographs. Use the corpus in `albumen-corpus` or
synthetic files.
