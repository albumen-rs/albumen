# The `.mva` format specification

> **Experimental, 0.x, no stability guarantee.**
>
> The format may change in incompatible ways at any time without notice. Do
> not rely on it as the only copy of anything. Always keep your original
> files.

Status: skeleton. Headings and notes only; nothing here is final. The
implementation in `crates/albumen-format` is the only reference for the parts
marked *fixed*.

Format version: `0` (see `FORMAT_VERSION` in `albumen-format`).

## Table of contents

- [1. Goals and non-goals](#1-goals-and-non-goals)
- [2. Terminology](#2-terminology)
- [3. Byte order and integer encoding](#3-byte-order-and-integer-encoding)
- [4. File layout](#4-file-layout)
- [5. Block header](#5-block-header)
- [6. Entry table](#6-entry-table)
- [7. Codec ID registry](#7-codec-id-registry)
- [8. Thumbnail region](#8-thumbnail-region)
- [9. Checksums](#9-checksums)
- [10. Recovery procedure](#10-recovery-procedure)
- [11. Versioning and compatibility policy](#11-versioning-and-compatibility-policy)
- [12. Conformance tests](#12-conformance-tests)

## 1. Goals and non-goals

Notes:

- Goals: decode reproduces the original file bit-for-bit; an intact block is
  recoverable from a damaged pack; the format is implementable without unsafe
  code; append-only writes; index is rebuildable from the pack.
- Non-goals: lossy or visually lossless recompression; encryption (may be a
  later, separate layer); storing anything the original file did not contain;
  stability of any 0.x layout.

## 2. Terminology

Notes:

- **Pack**: one `.mva` file containing many entries.
- **Entry**: one original file's record: its metadata plus a reference to its
  block.
- **Block**: a block header followed by its encoded payload.
- **Payload**: the original bytes as transformed by a codec.
- **Original bytes**: the file exactly as it was before ingest.
- **Index**: the list of entries and where to find their blocks.
- **Thumbnail**: derived WebP image, 256 px long edge, never a source of truth.

## 3. Byte order and integer encoding

Notes:

- All integers are unsigned, little-endian, fixed width (`u8`, `u32`, `u64`).
- No variable-length integers in 0.x. If they are introduced, their length
  must be bounded by the header.
- Strings are UTF-8, prefixed by a `u32` byte length, with a length limit
  decided before the entry table is fixed.
- Timestamps are signed 64-bit nanoseconds since the Unix epoch. Whether the
  epoch or the range is right for pre-1970 dates is an open question.
- Offsets and lengths from the file are untrusted and must be bounds-checked
  before use.

## 4. File layout

Notes:

```
+----------------------+
| file header          |  magic, format version
+----------------------+
| block                |  <- append-only region
| block                |
| ...                  |
+----------------------+
| thumbnail region     |
+----------------------+
| footer index         |
+----------------------+
| redundant index      |
+----------------------+
```

- **File header**: magic, format version. Fixed size, at offset 0.
- **Append-only blocks**: new entries are appended; existing blocks are never
  rewritten. See ADR 0001 for why blocks live in packs.
- **Footer index**: the entry table, written at the end so that appending
  does not move it.
- **Redundant index**: a second copy of the entry table, so that a damaged
  footer does not lose the pack. Placement and ordering are undecided.
- Pack target size: 64–256 MB (ADR 0001). This is a writer policy, not a
  format limit.
- Commit protocol for an append (when a new entry becomes durable) is
  undecided.

## 5. Block header

Notes (partly fixed, see `albumen_format::BlockHeader`):

- 49 bytes: magic (8), codec ID (1), length (8), checksum (32).
- Magic is shared with the file header so that one scan pattern serves
  recovery.
- Open question: should the checksum cover the header fields as well as the
  payload?

## 6. Entry table

Notes. Each entry records:

- **Original name**: file name as ingested. How paths are stored (relative,
  separated, normalized) is undecided.
- **Size**: original byte size (`u64`).
- **Timestamps**: modification time at minimum; whether creation time is
  kept is undecided.
- **Original BLAKE3**: 32-byte hash of the original bytes. This is the proof
  of a correct decode.
- **Codec ID and params**: which codec encodes the block and with what
  settings.
- **Metadata**: block offset and length, plus extracted photo metadata
  (dimensions, camera model, date taken). How much belongs in the pack
  rather than in the rebuildable index is undecided.

## 7. Codec ID registry

Notes (fixed, see `albumen_format::CodecId`):

| ID(s)         | Codec               | State                       |
| ------------- | ------------------- | --------------------------- |
| 0             | Stored              | Available                   |
| 1             | Zstd                | Available                   |
| 2             | Lepton              | Reserved, not implemented   |
| 3–127         | Reserved            | Future registered codecs    |
| 128–253       | Experimental        | Private use; never written by official tools |
| 254–255       | Invalid             | Always rejected             |

- Unknown IDs are an error. A decoder must never guess.
- A new codec requires a specification of its exact byte stream, so that
  every implementation produces identical stored bytes.

## 8. Thumbnail region

Notes:

- WebP, 256 px long edge. Derived data.
- Must be possible to delete and rebuild the whole region from the pack.
- A thumbnail is never used to verify or reconstruct an original.

## 9. Checksums

Notes:

- BLAKE3 everywhere: original hash per entry, payload checksum per block.
- BLAKE3 is used as a checksum. Accidental-corruption detection is the
  requirement; no claim is made about adversarial forgery.
- Whether the footer and redundant index carry their own checksums is
  undecided (they should).

## 10. Recovery procedure

Notes:

- Goal: extract every intact entry from a pack whose index is missing or
  damaged, losing as little as possible.
- Procedure: scan the file for the block magic; at each hit, parse the block
  header and check the bounds; read the payload and check its BLAKE3
  checksum; if it matches, decode it and record the recovered entry; if not,
  resume the scan just after the hit.
- False-positive magic hits inside payload data are expected and must be
  harmless (they fail the checksum).
- Original names may be lost in this procedure. The report must say so
  rather than invent names.
- This procedure needs a conformance test before the format reaches 1.0.

## 11. Versioning and compatibility policy

Notes:

- 0.x: **no compatibility is promised in either direction.** A file written
  by one 0.x build may be unreadable by another.
- Planned rule from 1.0 onward: a reader must accept every file with a lower
  minor version, and must refuse a higher minor version with a clear error.
  Major version changes may break anything.
- Readers must refuse files with an unknown **codec ID** only for the affected
  entries, not for the whole pack, so that new codecs can be added without
  invalidating old readers.
- Every breaking change needs an ADR, a new test vector, and a note here.

## 12. Conformance tests

Notes:

- Purpose: prove that every implementation of `.mva` reads and writes the
  same bytes.
- Vectors live in `spec/test-vectors/`. Each has a sidecar listing the
  format version, original BLAKE3 hashes, sizes, and the expected outcome.
- Planned suite, per vector: parse without panic; decode every entry and
  match the recorded hashes; reject each corrupted variant (truncated,
  bit-flipped, bad magic, unknown codec) with the expected error class;
  recover the expected entries from a damaged vector.
- Corrupted variants are generated deterministically from the clean vector,
  so that they never need to be stored.
