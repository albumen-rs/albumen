# Fuzzing

Placeholder. This directory is excluded from the workspace because
`cargo-fuzz` needs a nightly toolchain and its own lockfile.

It is not wired up yet: the `libfuzzer-sys` dependency has not been locked or
run, and its license has only been checked from registry metadata, not with
`cargo deny`. Verify both before the first fuzzing run.

Intended targets, one file per parser:

| Target            | Parses                    | Property                                   |
| ----------------- | ------------------------- | ------------------------------------------ |
| `replay`          | a whole pack              | never panics or hangs                      |

Other parsers (file header, frame, entry) are reached through `replay`. Add a
target per parser only if a benchmark shows `replay` is too slow to reach
them.

The in-tree tests already cover two stronger oracles exhaustively for a small
pack: truncation at every byte offset and every single bit flip. Fuzzing
exists to reach multi-byte and structured damage that those cannot.

Running, once it is set up:

```sh
cargo install cargo-fuzz
cargo +nightly fuzz run block_header
```

Never fuzz with real photographs. Use the corpus in `albumen-corpus` or
synthetic files.
