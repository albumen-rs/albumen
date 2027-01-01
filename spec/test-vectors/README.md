# Test vectors

The frozen conformance vectors of `spec/SPEC.md` section 12: every
`<name>.mva` here is a small pack or journal whose bytes were written once
against format version 0 and are never rewritten. `crates/albumen-format`
has the conformance test that reads them
(`tests/conformance.rs`): every vector parses and matches its sidecar, and
the valid vectors go through truncation at every offset, every single bit
flip, same-size frame substitution, and a displaced frame.

## Sidecar format

Each vector has a sidecar `<name>.txt`. Lines starting with `#` are
comments; every other line is a `key: value` pair or an `entry` line:

| Key              | Meaning                                                         |
| ---------------- | --------------------------------------------------------------- |
| `format-version` | The format version the bytes were written with. Always `0` so far. |
| `header-error`   | `none`, or the error class `replay` must refuse the file with.   |
| `damage`         | `none`, or the error class reported in `Replay::damage`.         |
| `commits`        | How many commit records the walk validates.                      |
| `sealed`         | `yes` or `no`.                                                   |
| `committed-end`  | Offset just past the last validated commit record frame.         |
| `entries`        | How many committed entries; followed by that many `entry` lines. |
| `pending`        | How many entries of an interrupted commit are reported pending.  |
| `user-records`   | How many committed user-data records (journals only).            |

An `entry` line is `entry <64-hex BLAKE3> <byte size> <name>`, in log
order. A name that is not valid UTF-8 is written as `hex:` followed by the
lowercase hex of its bytes.

An error class is the `FormatError` variant name without its payload
(`BadMagic`, `BadFrameMagic`, `BadHeaderChecksum`, `BadPayloadChecksum`,
`OffsetMismatch`, `InvalidType`, `UnknownCritical`, `PayloadTooLarge`,
`TruncatedFrame`, `InvalidEntry`, `InvalidCommitRecord`, `CommitMismatch`,
`FramesAfterSeal`, `UserDataOutsideJournal`, `PackItemInJournal`, ...).
Classes that need a file too large to freeze (pending-entry limit,
entry-count limit) are covered by the in-tree tests in
`crates/albumen-format/tests/replay.rs` instead.

## What the vectors cover

- `valid-*` — packs and a journal that `replay` accepts: a minimal pack,
  two commits, an interrupted commit left pending, an unknown ancillary
  frame, a sealed pack, two same-shaped entries in one commit, a raw
  (non-UTF-8) name, and the user-data journal.
- `error-*` — files refused by the file header alone: bad magic, a header
  size that is not 32, an unsupported version, a reader-affecting flag.
- `damage-*` — files whose header is intact and whose walk stops at a
  specific frame: corrupt magic (with the header checksum made to agree,
  since a single flipped byte is always reported as a checksum mismatch
  first), corrupt header or payload checksum, a frame at the wrong offset,
  invalid and unknown-critical frame types, an entry payload over the cap,
  a commit record that disagrees with its frames, a `..` name, user data
  outside the journal, a block in the journal, frames after the seal, a
  torn tail, and an undefined commit flag.

## Rules

- Only synthetic images. The images embedded here are three tiny
  synthetic PNGs (48×32 gradients, 148 or 136 bytes).
- Vectors are never regenerated to match a changed implementation. If the
  format changes, add a new vector and record in `SPEC.md` which versions
  can read which vectors.
- Every vector is covered by the conformance test. If a vector is ever
  wrong, delete it or add a corrected one under a new name; do not edit it.

The bytes were authored with `albumen-format` 0.0.1 by a one-shot
generator that lives outside the repository on purpose, so that
regeneration can never become part of the workflow. The generator built
each expectation by hand from the layout, then checked it against
`replay` before writing anything.
