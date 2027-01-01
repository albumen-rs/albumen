# The `.mva` format specification

> **Experimental, 0.x, no stability guarantee.**
>
> The format may change in incompatible ways at any time without notice. Do
> not rely on it as the only copy of anything. Always keep your original
> files.

Status: **draft, format version 0.** Sections 4 to 6 and 9 to 10 describe the
layout decided in [ADR 0002](../docs/adr/0002-file-layout.md). The structures
and the in-memory replay are implemented in `crates/albumen-format`; the
two-barrier writer and a streaming reader are implemented in
`crates/albumen-core`. The readers are tested against truncation at every
byte and every bit flip. The writer saves a torn tail before cutting it and
refuses to cut when an intact frame follows the damage. `pack`, `verify`,
`unpack`, `recover`, and `report` are implemented in the CLI, and it warns
about reduced durability and says where a removed torn tail was saved.
Recovery (section 10) writes the committed entries, then what the scan
finds after the damage, marked commit-unverified, and only when the bytes
match the entry's recorded hash. It stops at a frame of an unknown critical
type unless given `--ignore-critical`. Also implemented: the thumbnail
sidecar (section 8), the user data journal (section 13), and the SQLite
index (section 14). Not implemented yet: format-aware codecs beyond JPEG
and zstd. A format-aware PNG codec was measured and rejected (ADR 0010); PNG
stays stored as-is, and codec ID `3` stays reserved.

Where this document and an ADR disagree, this document wins for the bytes and
the ADR explains why. Words in **bold** such as **must** and **must not**
state a requirement. "Unspecified" means a writer must not depend on it and a
reader must not check it.

Format version: `0`.

## Table of contents

- [1. Goals and non-goals](#1-goals-and-non-goals)
- [2. Terminology](#2-terminology)
- [3. Byte order and integer encoding](#3-byte-order-and-integer-encoding)
- [4. File layout](#4-file-layout)
- [5. Frame and block header](#5-frame-and-block-header)
- [6. Entry table](#6-entry-table)
- [7. Codec ID registry](#7-codec-id-registry)
- [8. Thumbnail sidecar](#8-thumbnail-sidecar)
- [9. Checksums](#9-checksums)
- [10. Recovery procedure](#10-recovery-procedure)
- [11. Versioning and compatibility policy](#11-versioning-and-compatibility-policy)
- [12. Conformance tests](#12-conformance-tests)
- [13. User data journal](#13-user-data-journal)
- [14. The SQLite index](#14-the-sqlite-index)

## 1. Goals and non-goals

Goals:

- Decoding reproduces the original file bit-for-bit.
- An intact block is recoverable from a damaged pack.
- A commit is either wholly present or wholly absent, after any crash.
- A reader can walk the file from the start and know what every byte is.
- No unsafe code is needed to read or write the format.
- Packs are append-only. Existing bytes are never rewritten.

Non-goals:

- Lossy or visually lossless recompression.
- Encryption. If it comes, it is a separate layer.
- Storing anything the original file did not contain, beyond the name, path,
  and modified time.
- Stability of any 0.x layout.

## 2. Terminology

- **Pack**: one `.mva` file. A file header and a log.
- **Log**: everything in a pack after the file header. A sequence of frames.
- **Frame**: the fixed wrapper around every item. Defined in section 5.
- **Item**: what a frame's payload holds: a block, an entry, a commit
  record, or a type registered later.
- **Block**: one original file, encoded by a codec.
- **Entry**: the description of one original: its name and path, size,
  modified time, hash, and where its block is.
- **Commit**: one or more blocks, their entries, and a commit record. The
  unit of atomicity.
- **Commit record**: the frame that makes a commit durable.
- **Pending**: an entry that has been read but whose commit record has not
  been read and validated yet.
- **Committed**: an entry whose commit record has been validated.
- **Sealed**: a pack whose last commit record sets the sealed flag. Read-only.
- **Ancillary** and **critical**: the two kinds of frame type, set by the
  high bit of the type byte. Section 5.
- **Original bytes**: the file exactly as it was before ingest.
- **Index**: the SQLite database. A cache of the packs, rebuildable
  without exception (section 14).
- **Thumbnail**: a derived WebP image, 256 px long edge, kept in the pack's
  sidecar file (section 8).

## 3. Byte order and integer encoding

- All integers are **little-endian** and fixed width: `u8`, `u16`, `u32`,
  `u64`, `i64`. There are no variable-length integers.
- Byte arrays are written in order, with no padding anywhere. Every structure
  is packed.
- Length-prefixed fields are `length` followed by `length` bytes. The width
  of `length` is given with the field.
- **Names are bytes, not text.** Section 6 gives the encoding flag.
- Modified time is seconds (`i64`) since the Unix epoch plus nanoseconds
  (`u32`). Creation time is not stored: it is not portable across operating
  systems.
- Every value read from a file is untrusted. **Every length and count must
  be checked against its cap before any memory is allocated for it, and
  before any read is issued based on it.**
- Caps, as constants:

| Cap                            | Value       | Applies to                       |
| ------------------------------ | ----------- | -------------------------------- |
| `MAX_NAME_LEN`                 | 4096 bytes  | An entry's name, any encoding    |
| `MAX_CODEC_PARAMS_LEN`         | 255 bytes   | Codec parameters in a block      |
| `MAX_OPTIONAL_FIELD_LEN`       | 1024 bytes  | One optional field in an entry   |
| `MAX_USER_TEXT_LEN`           | 4096 bytes  | Text in one user-data record (section 13) |
| `MAX_USER_RECORD_LEN`         | 8 KiB       | One user-data record (section 13) |
| `MAX_ENTRY_PAYLOAD_LEN`        | 8 KiB       | An entry frame's payload         |
| `COMMIT_RECORD_PAYLOAD_LEN`    | exactly 64  | A commit record frame's payload  |
| `MAX_BLOCK_PAYLOAD_LEN`        | 2³² − 1     | A block frame's payload          |
| `MAX_PENDING_ENTRIES_BYTES`    | 1 MiB       | Pending entry payloads, per commit |
| `MAX_COMMITTED_ENTRIES`        | 65,536      | Committed entries, per pack      |
| `MAX_THUMBNAIL_LEN`            | 256 KiB     | One thumbnail image (section 8)  |

## 4. File layout

A pack is a 32-byte file header followed by a log. There is nothing else:
no footer, no index, no trailer.

```
offset 0
+----------------------------------+
| file header               32 B   |  written once; holds no offsets
+----------------------------------+
| frame: block                    |
| frame: block                    |  commit 1
| frame: entry   entry   ...      |
| frame: commit record            |
+----------------------------------+
| frame: block                    |
| frame: entry                    |  commit 2
| frame: commit record            |
+----------------------------------+
| ...                              |
+----------------------------------+
EOF
```

Rules:

- The log starts at offset 32 and ends at the end of the file.
- Frames are contiguous. The frame after one frame starts exactly where
  that frame ends.
- A commit is, in order: its block frames, then its entry frames, then one
  commit record frame.
- Entries in a commit **must** come after every block they reference, within
  the same commit.
- The file header holds no offset and never changes after the file is
  created. Nothing in the file points at anything else, except an entry
  pointing at its block.

### File header (32 bytes)

| Offset | Size | Field                 |
| ------ | ---- | --------------------- |
| 0      | 8    | magic `MVA\x1aPACK`   |
| 8      | 4    | format version (u32). `0`. |
| 12     | 2    | header size (u16). Always 32. |
| 14     | 2    | flags (u16).           |
| 16     | 16   | zero                  |

A reader **must** refuse a file shorter than 32 bytes, or one whose magic or
header size is wrong.

Flag bits:

| Bits    | Meaning                                                            |
| ------- | ------------------------------------------------------------------ |
| 0       | Has an optional index. Reserved. **Must not** be written today.    |
| 1       | **Journal.** The file holds user data only. Section 13. |
| 2–7     | Reader-safe features. A reader may open the pack. A writer **must** refuse it. |
| 8–15    | Reader-affecting features. A reader **must** refuse the pack.      |

The rule behind the table: a feature that changes how the pack **must be
read** stops the reader. A feature that merely adds information is safe to
read and unsafe to extend.

When a writer first creates a pack it flushes the file and then flushes the
containing directory, so that the file's name is durable along with its
contents. On Windows a directory cannot be flushed: the writer does nothing
there, and the name's durability is best-effort. See "What a flush must be".

### Pack size and entry count

The 64–256 MB pack size from ADR 0001 is a **target, not a cap**. No frame
limit enforces it. The writer never splits an original:

- When the current pack has reached the target, the writer starts a new pack
  for the next original.
- An original larger than the target gets a pack of its own.
- When one more entry would push the pack past `MAX_COMMITTED_ENTRIES`, the
  writer rolls over to a new pack and reports the pack it closed. With
  dedupe, duplicate entries add no block bytes, so a library of tiny
  sidecar files reaches the cap before the pack is full.

#### The pack sequence

Packs are named in a sequence. The pack after `photos.mva` is
`photos-1.mva`, then `photos-2.mva`, and so on. When a pack is full, the
writer goes to the next pack in the sequence: **the first that does not
exist or still has room**. A pack has room while it is under the target
size and under `MAX_COMMITTED_ENTRIES`. So running the same command again
goes on where the last run stopped, and a pack is never written to while an
earlier one still has room. A pack is never renamed.

An import is often run over the folder that holds the packs. A file with
exactly the name of a pack of the sequence, in the pack's folder, is never
stored: the writer skips it and reports it. A file that merely looks like
one (another folder, another extension, a leading zero) is an original.

A duplicate is an entry in the pack that holds its block, because an entry
can only name a block in its own pack. A duplicate therefore stays in the
pack it belongs to even once that pack is at its target size, until that
pack reaches `MAX_COMMITTED_ENTRIES`. A file whose original is in another
pack of the sequence is stored again.

### Writing a commit

1. Append the block frames.
2. Append the entry frames.
3. **Flush** the file.
4. Append the commit record frame.
5. **Flush** the file.

The commit is durable only when step 5 returns.

One flush is not enough. Storage does not promise to persist bytes in the
order they were written. With one flush after the commit record, a power cut
could leave entry records on disk while the blocks they name are not. The
first barrier makes every block and entry durable before the commit record
exists. The second makes the commit itself durable.

#### Reopening a pack

Before appending to an existing pack, a writer **must** walk its whole log.
It **must** refuse to write if the pack is sealed or if the file header sets
any flag.

A **torn tail** is frames at the end of the log that no commit record covers,
left by a commit that was interrupted. A writer **must not** append behind a
torn tail: the next commit's checksum and entry count would then disagree
with the frames before it, and the commit could never be validated. So the
tail is removed first, under three rules. Each exists because cutting a file
is the one operation in this format that can destroy committed photographs.

1. **Only a torn tail is removed.** The walk stops at the first damaged
   frame. If it found damage, the bytes after it **must** be searched for an
   intact frame, meaning a frame that is whole and valid at its true offset.
   If there is one, committed data may follow the damage, and truncating
   there would delete it. The writer **must** then refuse, leave the file
   exactly as it is, and point the user at the recovery procedure (section
   10). The tail may be removed only when nothing intact follows the damage.
2. **The removed bytes are saved before the cut.** They **must** be copied to
   a sidecar file named `<pack>.torn-<offset>`, where `<offset>` is where the
   cut was made, and flushed to disk, before the pack is touched. The blocks
   of an interrupted import are sometimes the only copy of a photograph. If
   the sidecar cannot be written, the pack **must not** be cut. The user
   **must** be told where the tail was saved.
3. **The cut is flushed before anything is appended.** The truncation is
   made durable first. A new commit is written only after that.

Nothing that a commit ever covered is removed.

What a flush **must** be, per platform:

| Operating system | File                          | Directory of a new or renamed file                 |
| ---------------- | ----------------------------- | -------------------------------------------------- |
| Linux             | `fsync`                       | `fsync`                                            |
| macOS             | `F_FULLFSYNC`, else `fsync`   | The same, with the same fallback                   |
| Windows           | `FlushFileBuffers`            | Nothing. Best-effort, see below                    |

On macOS, plain `fsync` only empties a drive's write cache when the drive
chooses to, so `F_FULLFSYNC` is required. Rust's `File::sync_all` issues it
on Apple targets.

**Flushing a directory.** After creating or renaming a pack, a writer
**must** flush its containing directory, so that the new file's name is
durable along with its contents. Windows offers no way to flush a directory,
so there a writer does nothing, and the durability of a new pack's name is
**best-effort**: the operating system's own journaling usually keeps it, but
the format makes no promise. A failure to flush a directory on a platform
that can is an error.

#### When the volume refuses the full flush

Some volumes reject `F_FULLFSYNC`, typically exFAT and FAT USB drives and
network shares, which is where many photo archives live. The standard
library returns that error and does not fall back. This is the policy:

1. A writer on macOS that gets an error from the full flush **must** fall
   back to a plain `fsync`, and continue the commit.
2. The fallback **must not be silent.** The writer records that this pack's
   commits are less durable than the format promises, and why. Every tool
   that writes or reports on the pack **must** show the user a warning that
   says so: *reduced durability on this volume*. A commit is then only as
   durable as plain `fsync` makes it, and the user is told.
3. If the plain `fsync` also fails, the commit **must** fail.

Some drives and USB bridges acknowledge these calls without persisting. No
software can detect that. It is a limit of the format, not something the
format fixes.

## 5. Frame and block header

### Frame

Every item in the log is wrapped in one frame.

| Offset | Size  | Field                                                 |
| ------ | ----- | ----------------------------------------------------- |
| 0      | 4     | frame magic `MVL\x1a`                                 |
| 4      | 1     | type                                                  |
| 5      | 1     | flags. Zero unless defined for the type.              |
| 6      | 2     | zero                                                  |
| 8      | 8     | frame offset (u64): the file offset of this frame's first byte |
| 16     | 4     | payload length (u32)                                  |
| 20     | 16    | header checksum: BLAKE3 of bytes 0–20, truncated to its first 16 bytes |
| 36     | len   | payload                                               |
| 36+len | 32    | payload checksum: BLAKE3 of the payload               |

A frame is 68 bytes plus its payload.

A frame is **valid at a position** only if all of these hold:

1. Its header checksum matches.
2. Its stored frame offset equals the position it was read at.
3. Its type is not `0x00`, and its payload length is within the cap for its
   type.
4. The whole frame lies inside the file.
5. Its payload checksum matches.

They are checked in that order, so that a bad header costs one 36-byte read
and nothing is allocated for it.

Why the offset is in the header: a valid frame copied anywhere else,
including the frames inside a `.mva` file that is itself stored in a pack,
stores a different offset than where it is being read, and fails check 2.
This is what makes the recovery scan in section 10 trustworthy.

### Types

The high bit of the type byte (`0x80`) means **must understand**.

| Type          | Item        | Meaning                                                   |
| ------------- | ----------- | --------------------------------------------------------- |
| `0x00`        | —           | Invalid. Always rejected.                                 |
| `0x81`        | Block       | One original, encoded by a codec                          |
| `0x82`        | Entry       | Describes one original. Section 6.                        |
| `0x83`        | Commit record | Ends a commit                                           |
| `0x01`–`0x3F` | —           | Registered ancillary types, reserved                      |
| `0x84`        | User data   | One change to the user's work. Section 13. Critical. |
| `0x85`–`0xBF` | —           | Registered critical types, reserved                       |
| `0x40`–`0x7F` | —           | Experimental ancillary. Private use; never written by official tools |
| `0xC0`–`0xFF` | —           | Experimental critical. Private use; never written by official tools |

Payload limits by type:

| Type          | Payload                |
| ------------- | ---------------------- |
| `0x81`        | At most `MAX_BLOCK_PAYLOAD_LEN` |
| `0x82`        | At most `MAX_ENTRY_PAYLOAD_LEN` |
| `0x83`        | Exactly `COMMIT_RECORD_PAYLOAD_LEN` |
| `0x84`        | At most `MAX_USER_RECORD_LEN` |
| Any other     | At most `MAX_BLOCK_PAYLOAD_LEN` |

A reader's obligations:

- **Unknown ancillary** type, valid frame: skip it by its length and
  continue.
- **Unknown critical** type, or `0x00`: stop and refuse the pack. Skipping a
  critical frame would be worse than an error: a future record meaning
  "supersedes" or "deleted" could leave stale entries looking live.
- A writer **must** refuse to append after a frame of any unknown type,
  ancillary or critical.

**The refusal has one deliberate override.** A pack written by a newer tool
may contain critical types this tool has never heard of, and the user still
needs their originals. A recovery command run with an explicit flag (working
name `albumen recover --ignore-critical`) skips unknown critical frames and
extracts every original it can. It warns that deleted or superseded entries
may reappear. The override is never the default, is never available to a
writer, and its output is marked as recovered.

### Block payload (`0x81`)

| Size   | Field                |
| ------ | -------------------- |
| 1      | codec ID. Section 7. |
| 1 + n  | codec params: `n` (u8) then `n` bytes, at most `MAX_CODEC_PARAMS_LEN` |
| rest   | encoded bytes        |

Decoding the encoded bytes with the named codec and params **must** reproduce
the original bytes, whose BLAKE3 hash is in the entry.

One block frame holds one whole original. Nothing is chunked. The payload
length is a `u32`, so an original whose encoded form does not fit in
`MAX_BLOCK_PAYLOAD_LEN` cannot be stored: `pack` skips that file, says so
with its name and size, and lists it in the report. One oversized file
**must not** stop an import.

## 6. Entry table

There is no table in the file. The entries **are** the log: each entry is one
frame, and the list of committed entries is what a reader holds after
replaying the log.

### Entry payload (`0x82`)

| Size     | Field           | Notes                                                  |
| -------- | --------------- | ------------------------------------------------------ |
| 8        | block offset    | File offset of the block's **frame** (its magic)       |
| 8        | original size   | In bytes                                               |
| 8        | modified time   | Seconds since the Unix epoch (i64)                     |
| 4        | nanoseconds     | 0 to 999,999,999. Any other value makes the entry invalid. |
| 1        | name encoding   | `0` = UTF-8, `1` = raw bytes, `2` = WTF-8              |
| 2 + m    | name            | `m` (u16) then `m` bytes, at most `MAX_NAME_LEN`       |
| 32       | original BLAKE3 | The proof of a correct decode                          |
| 1        | codec ID        | **Must** equal the block's. A mismatch is an error.    |
| rest     | optional fields | Zero or more. See below.                               |

An entry is valid only if every field fits inside the payload, and the
optional fields end exactly at the end of the payload.

**Several entries may name the same block offset.** That is how duplicates
are stored: the bytes once, one entry per original file. Dedupe needs no
other format support.

### Name

**The name is bytes with an encoding flag. It is never assumed to be UTF-8.**

| Encoding | Meaning                        | Produced on  |
| -------- | ------------------------------ | ------------ |
| 0        | Valid UTF-8                    | Any platform |
| 1        | Raw bytes, not valid UTF-8     | Linux and other Unix |
| 2        | WTF-8: UTF-8 that may hold unpaired surrogates | Windows |

The goal is that `unpack` gives back the same file name the operating system
had, not an approximation of it. A writer **must** store encoding `0` when
the name is valid UTF-8, and the platform's form otherwise.

**The name is a relative path**, with components separated by `/`, from the
root that was ingested: `2019/Trip/IMG_1.jpg`, not `IMG_1.jpg`. Folder
structure cannot be re-extracted from photo bytes, so it belongs in the pack.

A stored path **must not** be absolute, contain a drive letter, or contain a
`..`, `.`, or empty component. Writers enforce this. Readers check it, and
`unpack` treats a violation as an error for that entry, never as a write
outside the destination directory. On `unpack`, `/` becomes the platform's
separator.

### Optional fields

Optional fields let an entry grow without breaking old packs or old readers.
Each is `type` (u8), `length` (u16), `value` (`length` bytes, at most
`MAX_OPTIONAL_FIELD_LEN`). They run to the end of the entry payload.

A reader ignores any type it does not know. A field that overruns the end of
the payload makes the entry invalid.

| Type    | Field         | State                                                          |
| ------- | ------------- | -------------------------------------------------------------- |
| 0       | —             | Invalid                                                        |
| 1       | creation time | Reserved. Not written: creation time is not portable across operating systems. |
| 2–127   | —             | Reserved for future registered fields                          |
| 128–255 | —             | Experimental, private use                                      |

### What is not in the pack

Photo metadata is not in the pack. Dimensions, camera model, and date taken
can be re-extracted from the original bytes, so they belong in the index.
The pack holds only what is needed to give the original file back: its
bytes, its name and path, its modified time, and its hash.

The index is rebuildable from packs **without exception**:

| Data                                 | Rebuildable from packs?        |
| ------------------------------------ | ------------------------------ |
| File list, sizes, hashes, paths      | Yes                            |
| Dimensions, camera model, date taken | Yes, by decoding originals     |
| Thumbnails                           | Yes, by decoding originals     |
| Albums, favorites, tags, captions    | Yes, from the journal (section 13) |

User data is journaled in its own file, with its own registered record
type: section 13. The index itself holds none of it; what the index is and
holds is section 14.

### Commit record payload (`0x83`, exactly 64 bytes)

| Size | Field                |
| ---- | -------------------- |
| 8    | commit sequence      |
| 8    | first entry offset   |
| 4    | entry count          |
| 2    | flags                |
| 32   | commit checksum      |
| 10   | zero                 |

- **Commit sequence** starts at 1 for the first commit and increases by
  exactly 1 per commit. A reader rejects any other value.
- **First entry offset** is the file offset of the first entry frame of this
  commit. With a zero-entry commit its value is unspecified: writers write 0
  and readers do not check it.
- **Entry count** is the number of entry frames in this commit.
- **Flags**, bit 0: the pack is **sealed**. No writer may append to a sealed
  pack, and no later commit record may follow. All other bits are zero.
- **Commit checksum**: section 9.

## 7. Codec ID registry

| ID(s)         | Codec      | State                      |
| ------------- | ---------- | -------------------------- |
| `0`           | Stored     | Available                  |
| `1`           | Zstd       | Available                  |
| `2`           | Lepton     | Available                  |
| `3`–`127`     | Reserved   | Future registered codecs   |
| `128`–`253`   | Experimental | Private use; never written by official tools |
| `254`–`255`   | Invalid    | Always rejected            |

An entry or block with an ID outside `0`–`2` is an error for that entry. The
rest of the pack is unaffected: a new codec must not invalidate a whole pack
for old readers.

A new codec requires a specification of its exact byte stream and the meaning
of its params, so that every implementation produces identical stored bytes.

### 7.1. Lepton (ID `2`)

Lepton recompresses a JPEG and reproduces it bit for bit. Albumen does not
define its bitstream: the codec is [Lepton](https://github.com/dropbox/lepton)
as implemented by the Rust crate `lepton_jpeg`, and this section fixes which
encoder and which settings produce a block's bytes. Why Albumen defines the
codec this way is in [ADR 0003](../docs/adr/0003-lepton-jpeg-codec.md).

**Params:** none. The params length **must** be 0. A reader rejects any other
length for this codec.

**What it is used for:** a block whose original begins with the JPEG marker
`FF D8 FF`. Any other original **must not** be stored with this codec.

A Lepton file is a 28-byte fixed header, a zlib-compressed inner header, the
coded image data, and a 4-byte trailer.

| Offset | Size | Field                                                                     |
| ------ | ---- | ------------------------------------------------------------------------- |
| 0      | 2    | `CF 84`                                                                   |
| 2      | 1    | Lepton version. **Must** be `01`.                                         |
| 3      | 1    | `5A` (`Z`) for a baseline JPEG, `58` (`X`) for a progressive JPEG.        |
| 4      | 1    | Number of partitions the image was coded in, 1 to 16.                     |
| 5      | 3    | Zero. Unspecified on read.                                                |
| 8      | 2    | `4D 53` (`MS`). A reader that does not find it reads the next 12 bytes as the original Lepton format does. |
| 10     | 4    | Size of the inner header before compression, little-endian.               |
| 14     | 1    | Flags. Bit 7 set means bits 0 and 1 say whether the 16-bit DC estimate and the 16-bit advance predictor were used. |
| 15     | 1    | Encoder version. Unspecified on read.                                     |
| 16     | 4    | Encoder build revision. Unspecified on read.                              |
| 20     | 4    | Size of the original JPEG, little-endian.                                 |
| 24     | 4    | Length of the compressed inner header, little-endian.                     |
| 28     | v    | The inner header, zlib-compressed. It holds the original JPEG header and what is needed to rebuild the file exactly. |
| 28 + v | rest | The coded image data, then the trailer: the file's total length as a 4-byte little-endian integer. |

The inner header's sections (`HDR`, `P0D`, `HH`, and the optional `CRS`,
`FRS`, `EEE`, `GRB`, closed by `CMP`) and the coded image data are defined by
the reference implementation, not by this document.

**The reference encoder** is `lepton_jpeg` 0.5.9, `encode_lepton`, with the
settings of `EnabledFeatures::compat_lepton_vector_write()`. Those settings
are: baseline and progressive JPEG accepted; an image at most 16386 by 16386
pixels; a JPEG at most 128 MiB; coefficient buffers at most 512 MiB; at most
8 partitions. The thread pool does not affect the stored bytes.

**A conforming encoder** is one whose output, for a given JPEG, passes both
tests against the reference encoder:

1. The reference decoder reproduces the original JPEG from it, byte for byte.
2. Its bytes equal the reference encoder's, except at offsets 15 to 19, the
   encoder version and build revision.

A writer **must** verify the first test itself before it stores a block, by
decoding what it encoded and comparing with the original.

**A JPEG the reference encoder refuses** (too large, a limit exceeded, or
malformed) **must not** be stored with this codec. It is handled as any other
file: Zstd if that makes it smaller, else Stored.

**Lepton has no checksum of its own.** A block with one bit changed can
decode to different bytes without the codec reporting an error. A reader
**must not** rely on this codec to detect damage: it **must** check the block
frame's payload checksum before decoding (section 5), and the original's hash
after decoding, as for every codec.

A reader without this codec cannot decode such a block. It **must** report
that entry as unreadable and **must** still read every other entry: one codec
does not invalidate a pack.

## 8. Thumbnail sidecar

Thumbnails are not in the pack. Each pack has **one sidecar file**, named
`<pack>.thumbs` beside it (`photos.mva` and `photos.mva.thumbs`). It is a
**cache**: it can be deleted at any time, and everything in it can be rebuilt
by decoding the originals. A pack without its sidecar is complete. Why it is
a separate file is in [ADR 0004](../docs/adr/0004-thumbnails-sidecar.md).

A thumbnail is a WebP image, 256 px on its long edge, shown upright (the
original's orientation is applied). An original smaller than that is stored
at its own size. Its quality settings and whether it is lossy are
unspecified: a thumbnail is never compared with anything. Which formats a
thumbnail is made from is the renderer's business, not the format's: the
six `image` formats everywhere, and HEIC, HEIF and AVIF additionally in a
build with the optional `heic` feature ([ADR 0009](../docs/adr/0009-heic-thumbnails.md)).

The sidecar is untrusted input like a pack. Every length **must** be checked
against its cap before any memory is allocated for it.

### Header (exactly 8 bytes, offset 0)

| Size | Field                                      |
| ---- | ------------------------------------------ |
| 4    | Magic: `4D 56 54 1A` (`MVT`)           |
| 2    | Version. **Must** be `1`.                   |
| 2    | Zero. Unspecified on read.                  |

A file that does not start with the magic and version is not a thumbnail
sidecar. A reader treats it as empty; a writer replaces it.

### Record (appended)

| Size   | Field                                                |
| ------ | ---------------------------------------------------- |
| 4      | `n`: length of the image. At most `MAX_THUMBNAIL_LEN` |
| 32     | Key: the original's BLAKE3 hash                       |
| n      | The WebP image                                        |
| 32     | Checksum: BLAKE3 of the 32 key bytes then the image   |

`MAX_THUMBNAIL_LEN` is 256 KiB.

### Reading

A reader walks the records from offset 8 and **stops at the first record
that is short or whose checksum does not match**. Everything before it is
valid; everything from it on is ignored. A reader **must not** panic on any
input. Several records may share a key: the last valid one is used.

### Writing

- Before appending, the writer **must** cut the file back to the end of its
  last valid record, as found by the rule above. Nothing is saved first:
  nothing in the file is irreplaceable.
- The writer **should** append a key only once, by keeping in memory the keys
  the file holds. It is an optimisation, not a rule readers may rely on.
- A writer **may** replace the file with one holding only the last valid
  record for each key. It **must** write and flush the new file before it
  replaces the old one, so that the sidecar is never missing or partly
  written.
- A writer **may** flush. Nothing requires it.
- The writer **must not** touch the pack.

## 9. Checksums

BLAKE3 is the only hash in the format. It is used in four places:

| Where               | Covers                                                   | Size    |
| ------------------- | -------------------------------------------------------- | ------- |
| Frame header        | Bytes 0–20 of the frame                                  | 16 (truncated) |
| Frame payload       | The payload                                              | 32      |
| Entry               | The original bytes                                       | 32      |
| Commit record       | Every byte from the end of the previous commit record frame to the start of this one | 32 |

The header checksum is the first 16 bytes of the BLAKE3 digest. It protects
12 bytes of fields, 16 bytes is ample against corruption, and it keeps small
frames small.

**The commit checksum** is the BLAKE3 of every byte from the end of the
previous commit record frame (offset 32 for the first commit) up to the start
of this commit record's frame. It covers whole frames, header, payload, and
payload checksum, in order.

Why it is needed: the per-frame checksums and the offset check cannot see a
frame that is replaced by a different valid frame of the same size, copied in
from another pack. The commit checksum attests every block and entry it
commits, in order, so a reader that has walked the same bytes computes the
same value and any such substitution is detected.

BLAKE3 is used as a checksum. Detecting accidental corruption is the
requirement. No claim is made about adversarial forgery.

**Skipped frames are still hashed.** An unknown ancillary frame is skipped
for meaning but its bytes are fed to the commit checksum, so that a reader
which understands the type and one which does not compute the same value.

## 10. Recovery procedure

### Reading a pack (the normal path)

1. Read the file header. Refuse on bad magic, wrong header size, or a
   reader-affecting flag. Open read-only if a reader-safe flag is set.
2. From offset 32, walk frame to frame. After each accepted frame the next
   starts where it ended. Nothing is searched for.
   - Validate the frame (section 5), in order.
   - Skip unknown ancillary frames. Stop and refuse on an unknown critical
     type, unless this is the recovery override, which skips it and carries
     on.
   - Check block frames and skip them by their length. A block payload is
     never held in memory during the walk.
   - Collect entry frames into the **pending** list. If the pending entry
     payloads of one commit exceed `MAX_PENDING_ENTRIES_BYTES`, the walk
     treats it as damage from here on.
   - Feed every byte walked since the last commit record into the running
     commit checksum.
   - On a commit record: check its sequence, first entry offset, entry count,
     and commit checksum against the pending entries and the running hash.
     If they all agree, move the pending entries to **committed** and
     continue. If not, the log is damaged from here on.
   - If the committed count would exceed `MAX_COMMITTED_ENTRIES`, refuse the
     pack.
3. At the end of the file, the committed entries are the pack's contents.
   Pending entries left over belong to an interrupted commit. They are
   reported and ignored, with any blocks only they reference.
4. If a frame fails validation, the walk stops there. Everything committed
   before it is intact.

### Recovery

Recovery is used when the walk fails before the end of the file. Its goal is
to find intact frames after the point of damage.

1. Scan forward from the damaged frame's start for the frame magic. The scan
   streams and allocates nothing.
2. At each hit, validate the frame completely (section 5), including that its
   stored offset equals the position it was read at.
3. Resume the walk from an accepted frame. If it fails again, resume scanning
   from the frame that failed.

No further rule is needed to trust a hit. A frame inside a stored `.mva`
payload stores its offset **inside the nested file**, which is never where it
is being read, so it fails validation. The same check rejects a frame copied
from another place in the same pack. Random bytes would have to produce a
header checksum that also encodes the exact position.

**Known limitation: a recovered frame is intact but its commit is
unverified.** Nothing proves a frame found by scanning was committed. An
entry from an interrupted commit looks exactly like a committed one once the
commit records around it are lost. Recovery reports such frames as
*recovered, commit unverified*, separately from the committed entries, and
lists their original BLAKE3 hashes. It never merges them silently.

**A file with bytes missing from its front is not recovered.** Its header
magic is gone, so it does not open, and every stored offset would be wrong
by the same amount. Files are truncated at the end, not the start, and that
case is covered.

## 11. Versioning and compatibility policy

- **0.x: no compatibility is promised in either direction.** A pack written
  by one 0.x build may be unreadable by another. Format version 0 already
  changed its block layout once.
- Planned rule from 1.0 onward: a reader must accept every pack with a lower
  minor version, and must refuse a higher minor version with a clear error.
  A major version change may break anything.
- **Forward compatibility comes from three mechanisms, all already in the
  layout:**
  - Frame types. A new **ancillary** type is skipped by old readers. A new
    **critical** type makes old readers refuse the pack cleanly, with the
    recovery override as the way out.
  - Header flags, with the same reader-safe and reader-affecting split.
  - Optional fields on entries.
- A new codec does not invalidate a pack for old readers: only the entries
  that use it are affected.
- Every breaking change needs an ADR, a new test vector, and a note here.

## 12. Conformance tests

Purpose: prove that every implementation of `.mva` reads the same bytes and
gives the same original files back. Vectors live in `test-vectors/`.

Two tests come **before** any of the format code, and run in CI:

1. **Truncation.** Take a valid pack and truncate it at every byte offset.
   At each offset the pack must open as a clean prefix of whole commits, or
   fail cleanly. Never a partial commit, never a panic.
2. **Bit flips.** Flip each bit of a valid pack, one at a time. Nothing may
   panic, and nothing wrong may be accepted as committed.

The replay function is fuzzed with the same oracle. Between them these catch
most layout mistakes before any codec exists.

The full suite, per vector:

| Test                       | Passes when                                                   |
| -------------------------- | ------------------------------------------------------------- |
| Parse                      | The vector parses without panic                               |
| Round trip                 | Every entry decodes and matches its recorded BLAKE3 hash and size |
| Truncation                 | As above, at every offset                                     |
| Bit flips                  | As above, at every bit                                        |
| Same-size substitution     | A valid frame copied over another of the same size is rejected by the commit checksum |
| Displaced frame            | A valid frame moved to another offset is rejected             |
| Torn commit                | Blocks and entries without a commit record are reported as pending and never committed |
| Bad paths                  | `..`, absolute, drive-letter, and empty-component names are rejected |
| Oversized lengths          | Every cap in section 3 is enforced before allocation          |
| Unknown ancillary type     | Skipped, and the commit checksum still matches                |
| Unknown critical type      | The pack is refused; the override extracts and marks the output |
| Recovery                   | The expected frames are found after deliberate damage, reported as commit-unverified |

Each vector is a small `.mva` file plus a sidecar `<name>.txt` holding the
format version, the BLAKE3 hash and byte size of every original it contains,
and the expected outcome. `test-vectors/README.md` defines the sidecar
format and the error-class tokens.

The first frozen set exists since format version 0: 26 vectors covering
valid packs, a journal, header refusals, and one vector per in-log damage
class. `crates/albumen-format/tests/conformance.rs` runs them in CI. The
pending-entry and entry-count caps need files too large to freeze and are
covered by the in-tree tests instead; so is the recovery row, which
belongs to `albumen-core`'s recovery tests.

Rules:

- Only synthetic images, or photos from `albumen-corpus` with GPS and
  personal metadata stripped.
- Vectors are never regenerated to match a changed implementation. If the
  format changes, add a new vector and record here which versions can read
  which vectors.

## 13. User data journal

Albums, favorites, tags and captions are the user's work and **cannot be
rebuilt** from the packs. They are kept in **one journal per library**,
`journal.mva`, in the library folder. A pack never holds them. Why it is a
file of its own, and where that file is, is in
[ADR 0005](../docs/adr/0005-user-data-journal.md).

### Where the file lives

The **library folder** is `Albumen` inside the user's Documents folder, as
the operating system defines it (`Documents\Albumen` on Windows); this is
the default the tools resolve when no file is named, and `--library DIR`
names another folder for one run (ADR 0008). It holds the journal and the
SQLite index. The user may move it. The journal **must
not** live in the application's install folder, on read-only media, or on a
disk that is not always attached: every change writes to it. The application
**must** show where the journal is and that it **must be backed up**, and
**must** make copying it easy.

The desktop app keeps one more file there, `sources.txt` (ADR 0011): the
packs and pack folders it shows, one path per line. It is the app's own
state, not part of the format: the command-line tools ignore it, and
deleting it loses no photograph and no user data.

### The file

The journal is a `.mva` file in every respect (sections 4 and 5): the same
header, frames, checksums, commit records, flush rules and torn-tail rule.
Three things set it apart:

- **Header flag bit 1 is set.** A writer of originals **must** refuse a file
  with this bit. The journal writer **must** require it.
- **It holds only user-data records**, type `0x84`, and commit records.
- **Every change is one commit**: one `0x84` frame, then a commit record
  with an entry count of 0. The two flushes of a commit **must** be made, and
  the warning about reduced durability on a volume (section 4) applies to the
  journal as it does to a pack. The journal is never sealed.

The journal is untrusted input like a pack. A reader **must not** panic on
any input, and **must** check every length against its cap before allocating
memory for it.

### Record payload (`0x84`)

| Size   | Field                                             |
| ------ | ------------------------------------------------- |
| 1      | Kind. `1` tag, `2` favorite, `3` caption, `4` album, `5` album member |
| 1      | Action. `1` set, `2` remove                        |
| rest   | Subject, by kind. Below.                           |

The subject:

| Kind          | Action  | Subject                                                        |
| ------------- | ------- | -------------------------------------------------------------- |
| Tag           | either   | 32: the original's BLAKE3 hash. `u16` `n`, then `n` bytes: the tag |
| Favorite      | either   | 32: the original's BLAKE3 hash                                  |
| Caption       | set      | 32: the original's BLAKE3 hash. `u16` `n`, then `n` bytes: the caption. An empty caption removes it |
| Album         | either   | `u64`: the album's ID. For set, `u16` `n`, then `n` bytes: its name |
| Album member  | either   | `u64`: the album's ID. 32: the original's BLAKE3 hash           |

Rules:

- Text is UTF-8, at most `MAX_USER_TEXT_LEN` bytes, and **must not** contain
  a NUL byte. Tag and album names are compared exactly: `Paris` and `paris`
  are two tags. Text **must not** be normalised by a writer.
- An album's ID is chosen by the writer when the album is created. It **must
  not** be 0 and **must not** be an ID already in use.
- Removing an album removes its members too.
- A caption has no action `remove`: an empty caption is what removes it.
- Any other kind or action is invalid, and the reader **must** refuse the
  journal there.

### Reading

The state of the user's work is the result of applying every committed record
in order. A later record replaces an earlier one for the same subject. The
index is built from this and **is a cache**: delete it and it is rebuilt from
the packs and the journal.

A record naming an original that is in no pack is not an error. It may be one
that was never ingested or whose pack is not attached.

### Compaction

A writer **may** replace the journal with one holding only the current state:
write the new file, flush it, flush its directory, and only then replace the
old journal. Until that is done the old journal **must** be left whole.

## 14. The SQLite index

The index is the library's browsing cache: one SQLite file, `index.sqlite`,
in the library folder (section 13, "Where the file lives"), holding one row
per committed entry across the packs. It is **a cache**: deleting it loses
nothing, and `rebuild` recreates it from the packs alone. The journal is
**not** copied into it; user data is read from the journal when needed, so
the "rebuildable without exception" statement of section 6 holds. The file
is named on the command line, like the journal; with no file named, the
default is `index.sqlite` in the library folder (section 13, ADR 0008).

The index carries no custom checksums and no torn-tail rules. A damaged,
stale or old-schema index is deleted and rebuilt. Its schema version is
stored inside it; a mismatch is treated as no index.

### Schema (version 2)

| Table     | Columns                                                                 |
| --------- | ----------------------------------------------------------------------- |
| `meta`    | `schema_version` (one row)                                              |
| `packs`   | `id`, `path` (unique), `file_length`, `entry_count`                     |
| `entries` | `hash` (32 bytes), `pack_id`, `frame_offset`, `payload_length`, `original_length`, `codec_id`, `name` (BLOB), `name_encoding` |
| `photos`  | `hash` (32 bytes, primary key), `width`, `height`, `orientation`, `taken_at`, `camera_make`, `camera_model` |

- **Names are BLOBs, never text.** A name is stored as its bytes with the
  entry's encoding flag, exactly as the pack holds them, so a Linux
  raw-byte name survives the index unchanged.
- **The pack's identity is its absolute path.** Its rows are valid only
  while the pack file's length is exactly `file_length`. A pack is
  append-only and its committed entries are immutable, so an unchanged
  length means nothing new to index; any other length makes the pack stale
  until the next rebuild. `frame_offset` is the offset of the entry's own
  frame, and `payload_length` the length of its block's payload, the bytes
  the original takes in the pack.
- **A pack is indexed by its committed entries only**: an entry counts
  once its commit record has been validated. A pack whose file is gone
  cannot be given to be checked; its rows go at the next rebuild.
- **Duplicate hashes are kept**, one row per pack that holds the hash. A
  lookup returns all of them and picks the lowest pack path, then the
  lowest frame offset, so an answer is the same on every machine.
- **Photo metadata is in the `photos` table (ADR 0007)**, one row per
  distinct hash, every column nullable: `width` and `height` from the
  original's format header, and `orientation`, `taken_at` (as
  `YYYY-MM-DD HH:MM:SS`, no time zone), `camera_make` and `camera_model`
  from the EXIF the original carries, `NULL` where there is none. No
  GPS coordinates. An original's hash cannot change without its bytes
  changing, so `rebuild` never touches the `photos` rows; the command
  that fills them reads the original's bytes, proved against the hash
  first.

