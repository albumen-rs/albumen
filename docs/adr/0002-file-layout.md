# ADR 0002: File layout and commit protocol

- **Status:** Proposed
- **Date:** 2026-12-19

## Context

ADR 0001 chose multi-photo packs. It left open how a pack is laid out
internally, which matters more, because this is where a crash or a bad sector
turns a damaged pack into lost photographs.

The layout has to satisfy four requirements at once:

1. **Append-only.** New entries are added by appending. Existing bytes are
   never rewritten in place.
2. **Crash-safe.** If the process dies, or the machine loses power, at any
   point during a write, the pack still opens. The last complete commit is
   intact and the partial one is ignored.
3. **Recoverable.** If the index is damaged, intact blocks can still be found
   (the block-magic scan in `spec/SPEC.md`).
4. **Fast to open.** Reading the entry list must not read the whole pack.

One constraint follows from (1) and (2) and shapes everything else: the pack
**cannot keep a pointer to the index in the file header**. Updating that
pointer would be an in-place rewrite, and a crash in the middle of it
corrupts the one field the reader needs most.

Already fixed by `albumen-format`: magic `MVA\x1aPACK`, the 49-byte block
header, little-endian fixed-width integers, the codec ID registry.

## Decision

A pack is a file header and an append-only body. The body is a **log**: each
commit appends its blocks followed by one small **entry record** per new
entry. Periodically (at minimum when a pack is closed) the writer appends an
**index snapshot** of all live entries, then a fixed-size **trailer** that
points at it. The trailer is the only thing a reader needs to find.

```
offset 0
+----------------------------------+
| file header               32 B   |  magic, format version; written once
+----------------------------------+
| commit 1                         |
|   block, block, ...              |
|   entry record, entry record     |
| commit 2                         |
|   block, ...  entry record       |  log (append-only)
| ...                              |
| index snapshot                   |  all live entry records, contiguous
| trailer                   96 B   |  <- points at the snapshot
+----------------------------------+
| commit n+1            (optional) |  commits after the last snapshot
|   block, ...  entry record       |
+----------------------------------+
EOF
```

### File header (32 bytes, offset 0, written once)

| Offset | Size | Field                 |
| ------ | ---- | --------------------- |
| 0      | 8    | magic `MVA\x1aPACK`   |
| 8      | 4    | format version (u32), `0` today |
| 12     | 2    | header size (u16), always 32 |
| 14     | 2    | flags (u16), all zero; each bit defined before use |
| 16     | 16   | zero                  |

The header holds no offsets, so it never changes after creation.

### Entry record (the one structure used both in the log and in the snapshot)

| Size     | Field           | Notes                                            |
| -------- | --------------- | ------------------------------------------------ |
| 4        | record length   | Of everything below; lets a scan skip a bad one  |
| 8        | block offset    | Where the entry's block header starts            |
| 8        | original size   | In bytes                                         |
| 8        | modified time   | Seconds since the Unix epoch (i64)               |
| 4        | nanoseconds     | 0 to 999,999,999 (u32)                           |
| 32       | original BLAKE3 | The proof of a correct decode                    |
| 1        | codec ID        | From the registry                                |
| 1 + n    | codec params    | Length-prefixed, at most 255 bytes               |
| 4 + m    | original name   | Length-prefixed UTF-8, at most 4096 bytes        |
| 32       | record BLAKE3   | Of everything between length and this field      |

About 100 bytes plus the name. Points:

- **An entry record refers to a block.** Several records may point at the
  same block. That is how dedupe is stored, with no special case.
- **A record is self-checksumming**, so a torn record at the end of a
  truncated log is detected and dropped rather than misread.
- **Photo metadata is not in the pack.** Dimensions, camera model, and date
  taken can be re-extracted from the original bytes, so they belong in the
  rebuildable SQLite index. The pack holds only what is needed to give the
  original file back.

### Index snapshot

| Size | Field             |
| ---- | ----------------- |
| 8    | magic `MVA\x1aIDX!` |
| 8    | commit number     | Of the last commit it covers |
| 8    | log offset        | Where that commit ends; replay starts here |
| 8    | entry count       |
| ...  | entry records     | Every live entry, contiguous |

The snapshot uses the same entry records as the log, so there is one format
to implement, test, and fuzz. It is a cache of the log, never a source of
truth: a pack whose snapshot is lost is still complete.

### Trailer (96 bytes, the last 96 bytes of the file after a snapshot)

| Offset | Size | Field              |
| ------ | ---- | ------------------ |
| 0      | 8    | magic `MVA\x1aFTR!` |
| 8      | 8    | snapshot offset    |
| 16     | 8    | snapshot length    |
| 24     | 8    | commit number      | Of the snapshot; cross-checks the snapshot header |
| 32     | 32   | snapshot BLAKE3    |
| 64     | 32   | trailer BLAKE3     | Of the preceding 64 bytes |

A trailer is valid only if both checksums match. The trailer checksum stops
a corrupted offset from pointing at unrelated bytes that happen to parse.

### Writing a commit

1. Append the new blocks.
2. Append one entry record per new entry.
3. Flush. The commit is durable.

When a snapshot is due (pack closing, or every N commits, N to be chosen
from benchmarks):

4. Append the snapshot of all live entries.
5. Append the trailer.
6. Flush.

If the process dies before step 3 completes, the file ends in a partial block
or record. The reader sees no complete record after the last good one and
ignores the tail.

### Reading a pack

1. Check the file header.
2. Read the last 96 bytes. If the magic and both checksums are valid, load
   the snapshot.
3. **Replay the tail:** read entry records from the snapshot's `log offset`
   to the end of the file, dropping any that fail their checksum. The last
   one may be a torn write from an interrupted commit.
4. If no valid trailer exists at EOF, **scan backwards** for the trailer
   magic and validate each hit. Use the valid trailer with the highest
   snapshot offset, then replay its tail. Later snapshots are always at
   higher offsets because the file only grows.
5. If there is no valid trailer anywhere, read the log from the start of the
   body instead. This is the same replay, just longer.
6. If the log itself is unreadable, fall back to the block-magic recovery
   scan. Original names may be lost there.

In the normal case this is one small read (the snapshot) plus a short tail.

## Alternatives considered

### A. Pointer to the index in the file header, updated in place

What ZIP and SQLite effectively do. Rejected: it breaks append-only and needs
its own journal to survive a crash during the pointer update.

### B. Rewrite the full index on every commit, with a trailer as the commit point

Each commit appends its blocks, a complete new index, and a trailer. Simple,
and each older index acts as a redundant copy.

- Pro: one structure; the previous index is always a fallback.
- Con: every commit costs a write proportional to the **whole** library, not
  to the change. 5,000 entries cost about 0.5 MB per commit, and the dead
  indexes accumulate. It only works if commits are large and rare.
- Con: the previous trailer is no longer at EOF after a partial commit, so
  the backward scan is needed anyway. It buys no simplicity in recovery.

Rejected in favour of the log, which makes commit cost proportional to the
change and keeps the snapshot as an optimisation.

### C. Log only, never a snapshot

The simplest design of all: open means reading every entry record.

- Pro: nothing to point at, no trailer, least to get wrong.
- Con: opening grows with the number of commits ever made, including
  superseded ones, and there is no fixed place to record the pack's state.

Rejected, but only just. It is the fallback in step 5 of the read procedure,
so the format keeps its property: **a pack with no snapshot is still a valid,
complete pack.**

### D. Two back-to-back copies of the index, as the spec skeleton suggests

Rejected as a redundant index: in this layout the redundancy is structural.
The snapshot is a copy of the log, the trailer is checksummed, and a damaged
trailer falls back to replaying the log. A second adjacent copy protects only
against a torn write at the very tail, which checksummed records already
handle. The spec's "footer index and redundant index" sections should be
rewritten to describe snapshot plus log.

## Trade-offs

- **Two things to read on open** (snapshot, then tail) instead of one.
- **Superseding an entry** (a thumbnail added later, a rename) is not designed
  yet. The log can express it as a new record that replaces an earlier one,
  but the rule for which record wins has to be defined before that feature
  exists. Until then, entry records are immutable and no record supersedes
  another.
- **Snapshot frequency is a tuning parameter.** Too rare and open slows down;
  too often and dead snapshots accumulate. It is a writer policy and does not
  change the format.
- **Dead snapshots are never reclaimed.** Bounded by pack size (64–256 MB,
  ADR 0001). TODO: decide whether a repack tool is needed.

## Consequences

- `albumen-format` gains a file header, an entry record, a snapshot, and a
  trailer, each with encode/decode round-trip tests, all under
  `#![forbid(unsafe_code)]`.
- The trailer scan, the tail replay, and the block-magic scan are all part of
  the format and all need conformance tests built from deliberately truncated
  packs.
- Dedupe needs no special format support.
- Thumbnails are not placed by this ADR. They need either their own appended
  blocks with a block type, or a sidecar file. Left for a later ADR.
- `spec/SPEC.md` sections 4, 6, 9, and 10 need rewriting to match once this
  is accepted.

## Decision needed

1. **Log plus snapshot (this ADR), or log only (alternative C)?** Log only is
   simpler and is worth it if packs stay small enough that a full replay is
   instant. The snapshot exists to keep opening fast as packs grow.
2. **Snapshot frequency.** Only when a pack is closed, or every N commits?
3. **Modified time as seconds plus nanoseconds.** This covers a far wider
   date range than nanoseconds since the epoch, which only reaches the years
   1678 to 2262. Creation time is not stored at all in this draft.
4. **Photo metadata outside the pack.** Dimensions, camera model, and date
   taken live only in SQLite and are re-extracted on rebuild. The alternative
   is keeping a copy in the pack so a rebuild never has to decode originals.
