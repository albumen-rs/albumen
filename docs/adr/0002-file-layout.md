# ADR 0002: File layout and commit protocol

- **Status:** Proposed (revised twice after review)
- **Date:** 2026-12-19

## Context

ADR 0001 chose multi-photo packs. It left open how a pack is laid out
internally, which matters more, because this is where a crash or a bad sector
turns a damaged pack into lost photographs.

The layout has to satisfy four requirements at once:

1. **Append-only.** New entries are added by appending. Existing bytes are
   never rewritten in place.
2. **Crash-safe.** If the process dies, or the machine loses power, at any
   point during a write, the pack still opens. Every commit is either wholly
   present or wholly absent. Nothing partial is ever visible.
3. **Recoverable.** If part of the log is damaged, intact blocks can still be
   found.
4. **Parseable.** A reader can walk the file from the start and know, at
   every offset, what it is looking at.

One constraint follows from (1) and (2) and shapes everything else: the pack
**cannot keep a pointer to anything in the file header**. Updating a pointer
in place is a rewrite, and a crash in the middle of it corrupts the one field
the reader needs most. So there are no pointers anywhere in this design.

Already fixed by `albumen-format`: the `.mva` extension, magic
`MVA\x1aPACK`, little-endian fixed-width integers, the codec ID registry. The
current 49-byte `BlockHeader` is **superseded** by this ADR (see
*Consequences*).

## Decision

A pack is a **file header followed by a log of framed items**. Nothing else.
Every block, entry, and commit record is wrapped in the same frame. A commit
is blocks, then entries, then a commit record, with a flush between.

```
offset 0
+----------------------------------+
| file header               32 B   |  written once, holds no offsets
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

There is no snapshot and no trailer. Opening a pack means reading the log
from offset 32 to the end.

### Why log only

A pack holds 64–256 MB (ADR 0001). At about 2 MB per photo that is roughly
30–130 entries, so a full replay is a few hundred small reads, which is
instant on an SSD. The gallery reads the SQLite index, not packs, so packs
are opened only by `verify`, `report`, `unpack`, and index rebuilds. A
snapshot would optimise a case that does not exist yet.

A bit in the file header is reserved for "this pack has an optional index",
so one can be added later without breaking old packs or readers, if a
benchmark ever shows that opening is slow.

### File header (32 bytes, offset 0, written once)

| Offset | Size | Field                 |
| ------ | ---- | --------------------- |
| 0      | 8    | magic `MVA\x1aPACK`   |
| 8      | 4    | format version (u32), `0` today |
| 12     | 2    | header size (u16), always 32 |
| 14     | 2    | flags (u16), see below |
| 16     | 16   | zero                  |

Flag bits:

| Bits    | Meaning                                                      |
| ------- | ------------------------------------------------------------ |
| 0       | Has an optional index. Reserved. Never written today.        |
| 1–7     | Reader-safe features. A reader may open the pack; a writer must refuse. |
| 8–15    | Reader-affecting features. A reader must refuse the pack.    |

When the pack file is first created, the writer flushes the file and then
flushes the containing directory, so the new file's name cannot be lost on
its own. (On Windows a directory cannot be flushed; the writer relies on the
file system journal there and does nothing.)

### Frame (wraps every item)

| Offset | Size  | Field                                            |
| ------ | ----- | ------------------------------------------------ |
| 0      | 4     | frame magic `MVL\x1a`                            |
| 4      | 1     | type, see below                                  |
| 5      | 1     | flags, all zero unless defined                   |
| 6      | 2     | zero                                             |
| 8      | 8     | frame offset (u64): the absolute file offset of this frame's first byte |
| 16     | 4     | payload length (u32)                             |
| 20     | 16    | header checksum: BLAKE3 of bytes 0–20, truncated to 128 bits |
| 36     | len   | payload                                          |
| 36+len | 32    | payload checksum: BLAKE3 of the payload         |

A frame is 68 bytes plus its payload. Properties:

- **The length is inside the checksummed header.** A corrupted length fails
  the header checksum, so a reader never jumps to a wrong offset on the
  strength of a bad number.
- **The frame's own position is inside the checksummed header too.** A frame
  is valid only where its stored offset equals the offset it was read at. A
  frame found anywhere else, including inside the payload of another frame,
  is rejected. This is what makes recovery trustworthy (below).
- **The header checksum is checked before anything else is read.** Only then
  is the payload read, and only up to the type's maximum (below).
- **The payload checksum is at a known position** (header + length), so it
  can be found without parsing the payload.
- **Every length is capped, per type, and the cap is applied before
  allocating or seeking.** A length above the cap makes the frame invalid.

#### Types

The high bit of the type byte (0x80) means **must understand**, as in PNG's
critical and ancillary chunks. Everything below that bit identifies the type.

| Types         | Meaning                                              |
| ------------- | ---------------------------------------------------- |
| 0x00          | Invalid. Always rejected                             |
| 0x81          | Block                                                |
| 0x82          | Entry                                                |
| 0x83          | Commit record                                        |
| 0x01–0x3F     | Registered ancillary types, reserved                 |
| 0x84–0xBF     | Registered critical types, reserved                  |
| 0x40–0x7F     | Experimental ancillary. Private use; never written by official tools |
| 0xC0–0xFF     | Experimental critical. Private use; never written by official tools |

Payload maximums: block 4 GiB − 1 (one whole original, encoded by a codec),
entry 8 KiB, commit record exactly 64 bytes.

A reader that meets an **unknown ancillary** type with a valid header
checksum and a matching offset skips the frame by its length. A reader that
meets an **unknown critical** type, or type 0x00, **refuses the pack**. This
is the same rule as for header flags: anything that changes how the pack must
be read stops the reader, anything that merely adds information is skipped.
Skipping a critical frame would be worse than an error, because a future
"supersedes" or "deleted" record could leave stale entries looking live. A
writer must refuse to append after an unknown type of either kind.

**Refusing by default must not trap the user's photos.** A pack written by a
newer tool may contain critical types this tool has never heard of, and the
user still needs their originals out of it. So the refusal has one deliberate
override: a recovery command run with an explicit flag (working name
`albumen recover --ignore-critical`). It skips unknown critical frames and
extracts every original it can, and it warns that deleted or superseded
entries may reappear, because that is exactly what skipping those frames
risks. The override is never the default, is never available to a writer, and
its output is marked as recovered.

Field-level caps, checked while parsing: names 4096 bytes (which also bounds
the number of path components, so nesting depth needs no separate cap), codec
params 255 bytes, optional fields 1024 bytes each.

Limits on what a reader holds in memory:

| What                            | Limit      | When exceeded                    |
| ------------------------------- | ---------- | -------------------------------- |
| Pending entry payloads, per commit | 1 MiB   | The walk treats it as damage     |
| Committed entries, per pack     | 65,536     | The reader refuses the pack       |

The first exists so that a hostile or damaged file cannot exhaust memory. The
second is a limit the writer keeps, not an error a user ever meets: with
dedupe, duplicate entries add no block bytes, so a library of tiny sidecars
(a few KB each) can reach it long before a pack is full. The writer therefore
**rolls over to a new pack** when the next commit would cross the cap, and
reports the pack it closed. Block payloads are never held pending: a block
frame is checked and skipped by its length.

**Pack size is a target, not a cap.** 64–256 MB (ADR 0001) is what a pack
aims at, and no frame limit enforces it. The writer never splits an original,
so:

- When the current pack has reached the target, the writer starts a new pack
  for the next original.
- An original larger than the target, such as a 300 MB RAW, gets a pack of
  its own.

### Block (`0x81`)

| Size   | Field        |
| ------ | ------------ |
| 1      | codec ID     |
| 1 + n  | codec params, length-prefixed |
| rest   | encoded bytes |

Decoding the payload with the named codec must reproduce the original bytes,
whose BLAKE3 hash is in the entry.

**One block frame holds one whole original.** Nothing is chunked in this
version.

The limit is exact and testable. The payload length is a `u32`, so a block
payload is at most 2³² − 1 bytes, and the payload is the codec ID, the codec
params, and the encoded bytes together. The original's own size does not
matter: a larger original whose encoding is smaller fits.

`pack` does not abort on a file that cannot be stored. It skips the file,
says so with its name and size, and lists it in the report; the run continues
with the next file. One oversized file must not stop an import of 100,000
photos.

No space is reserved for chunking, and none is needed. If long video ever
needs it, a chunked original is a new **critical** type (from the registered
range above) whose payload lists several block frames, and old readers refuse
it cleanly instead of showing a partial file. That is what the
must-understand bit is for.

### Entry (`0x82`)

| Size     | Field           | Notes                                            |
| -------- | --------------- | ------------------------------------------------ |
| 8        | block offset    | Start of the block's **frame** (its magic)      |
| 8        | original size   | In bytes                                         |
| 8        | modified time   | Seconds since the Unix epoch (i64)               |
| 4        | nanoseconds     | 0 to 999,999,999 (u32)                           |
| 1        | name encoding   | 0 = UTF-8, 1 = raw bytes, 2 = WTF-8              |
| 2 + m    | name            | Length-prefixed, at most 4096 bytes              |
| 32       | original BLAKE3 | The proof of a correct decode                    |
| 1        | codec ID        | Must equal the block's; a mismatch is an error   |
| ...      | optional fields | Zero or more; see below                          |

**The name is stored as bytes, with an encoding flag, never assumed to be
UTF-8.** On Linux a file name is arbitrary bytes and is stored as raw bytes
(encoding 1). On Windows a name can contain unpaired surrogates and is
stored as WTF-8 (encoding 2), which every Rust `OsString` can produce and
consume without loss. Anything that is valid UTF-8 is stored as UTF-8
(encoding 0). The goal is that `unpack` gives back the same file name the
operating system had, not an approximation.

**The name is a relative path**, separated by `/`, from the root that was
ingested (`2019/Trip/IMG_1.jpg`), not a bare file name. Folder structure is
information about the user's files that cannot be re-extracted from photo
bytes, so it belongs in the pack. Rules, enforced when writing and checked
when reading: no absolute paths, no drive letters, no `..`, no `.`
components, no empty components. A path that breaks a rule is rejected, and
on `unpack` a failure is an error, never a write outside the destination.

**Optional fields** let a field be added later without breaking old packs or
old readers. Each is `type (u8), length (u16), value`. They run to the end of
the payload. A reader ignores any type it does not know; a field that
overruns the payload makes the entry invalid.

| Type    | Field        | State                                      |
| ------- | ------------ | ------------------------------------------ |
| 0       | Invalid      |                                            |
| 1       | creation time| Reserved. Not written: creation time is not portable across operating systems. |
| 2–127   | Reserved     | Future registered fields                   |
| 128–255 | Experimental | Private use                                |

**Photo metadata is not in the pack.** Dimensions, camera model, and date
taken can be re-extracted from the original bytes, so they belong in the
rebuildable SQLite index. The pack holds only what is needed to give the
original file back: its bytes, its name and path, its modified time, and its
hash.

### Commit record (`0x83`)

| Size | Field            |
| ---- | ---------------- |
| 8    | commit sequence  | Starts at 1, +1 per commit; must be exactly one more than the previous |
| 8    | first entry offset | Start of the first entry frame of this commit |
| 4    | entry count      | Entries in this commit |
| 2    | flags            | Bit 0: the pack is **sealed**. No writer may append to a sealed pack. |
| 32   | commit checksum  | See below                                       |
| 10   | zero             |

The **commit checksum** is the BLAKE3 of every byte from the end of the
previous commit record frame (offset 32 for the first commit) up to the start
of this commit record frame. It covers whole frames, header, payload, and
payload checksum, so the commit record attests every block and entry it
commits, in order. A reader that has walked the same bytes computes the same
value. This is what detects a frame that is replaced by a different valid
frame of the same size, which per-frame checksums and the offset check alone
cannot see. The frame count is not stored: it follows from the same bytes.

### Writing a commit (two barriers)

1. Append the block frames.
2. Append the entry frames.
3. **Flush** the file.
4. Append the commit record frame.
5. **Flush** the file.

The commit is durable only once step 5 returns.

**What a flush must be, per operating system.** The two-barrier guarantee is
only as strong as these calls:

| Operating system | Call |
| ---------------- | ---- |
| Linux             | `fsync` on the file, and `fsync` on the containing directory after creating or renaming a file |
| macOS             | `F_FULLFSYNC` (plain `fsync` only empties the drive's write cache when the drive chooses to) |
| Windows           | `FlushFileBuffers` |

The implementation must confirm which call Rust's `File::sync_all` issues on
each platform and use the raw call where std's choice is weaker, and a test
on each platform must show that an interrupted commit leaves a clean prefix.
Some drives and USB bridges acknowledge these calls without persisting. No
software can detect that, and it is stated as a limit, not fixed here.

One flush is not enough. Disks and operating system caches do not promise to
persist bytes in the order they were written. With a single flush after the
commit record, a power cut could leave the entry records on disk while the
blocks they point at are not. The first barrier guarantees every block and
entry is durable before the commit record exists.

The second guarantee is atomicity. If the process dies between steps 2 and
4, or the commit record is torn, the reader finds entries with no commit
record after them and **discards all of them**. A commit is never partly
applied.

### Reading a pack

1. Read the file header. Refuse on bad magic or a reader-affecting flag.
   Open read-only if a reader-safe flag is set.
2. From offset 32, walk frames one after another, frame to frame. After each
   accepted frame the next one starts at its end, by its length. Nothing is
   searched for:
   - Check the header checksum and that the stored offset equals the frame's
     actual position. Then check the type and the length cap. Only then read
     the payload and check its checksum.
   - Skip unknown ancillary frames. Stop and refuse the pack on an unknown
     critical type, unless the reader is the recovery override above, which
     skips it and carries on.
   - Collect entry frames into a **pending** list, within the limit above.
   - Feed every byte walked since the last commit record into the running
     commit checksum.
   - On a commit record: check its sequence, offset, count, and commit
     checksum against the pending entries and the running hash. If they
     agree, move the pending entries to **committed** and continue. If they
     disagree, the log is damaged from here on.
3. At the end of the file: the committed entries are the pack's contents.
   Pending entries left over are from an interrupted commit. They are
   reported and ignored, together with any blocks only they reference.
4. If a frame fails validation, the sequential walk stops there. Everything
   committed before it is intact. Recovery (below) takes over for the rest.

### Recovery

Recovery is used only when the sequential walk fails before the end of the
file. Its goal is to find intact blocks after the point of damage.

1. Scan forward from the damaged frame's start for the frame magic. The scan
   is streaming and allocates nothing.
2. At each hit, validate the frame completely: header checksum, stored offset
   equal to the actual position, type, length cap, payload checksum, and that
   the whole frame lies inside the file.
3. Resume the sequential walk from an accepted frame. If it fails again,
   resume scanning from the frame that failed.

The offset check is what makes this safe. A `.mva` file stored inside a pack
(codec `Stored`) contains valid frames in its payload, and a scan that starts
inside such a payload will find their magic. But every one of them stores its
offset **inside the nested file**, which is never the offset it is read at,
because the nested file begins after a frame header of at least 37 bytes. Each one
fails the header checksum at its actual position. The same check rejects a
frame copied from another place in the same pack. No second rule, such as
requiring two valid frames in a row, is needed: random bytes would have to
produce a header checksum that also encodes the exact position.

**Known limitation.** A frame found by scanning is at its true position and
is intact, but nothing proves it was committed: an entry from an interrupted
commit looks exactly like a committed one once the commit records before and
after it are lost. Recovery therefore reports frames found by scanning as
*recovered, commit unverified*, separately from the committed entries, and
lists their original BLAKE3 hashes. It never merges them silently into the
pack's contents.

A file with bytes missing from its front is not recovered. Its header magic
is gone, so it does not open, and every stored offset would be wrong by the
same amount. Truncation happens at the end of a file, not the start.

## Alternatives considered

### A. Pointer to the index in the file header, updated in place

What ZIP and SQLite effectively do. Rejected: it breaks append-only and needs
its own journal to survive a crash during the pointer update.

### B. Log, plus a periodic full index snapshot and a trailer (first draft)

Each commit appended its entries; a snapshot of all live entries and a
checksummed trailer were written when the pack was closed. Rejected:

- The trailer is at EOF only until the pack is reopened. The first later
  commit buries it, so the "one small read" case was false and the backward
  scan was the common path.
- The backward scan has no way to tell a real trailer from a valid trailer
  inside a stored `.mva` payload.
- It was the source of the unparsable interleaving: blocks, records,
  snapshots, and trailers in one file with no shared frame.

### C. Rewrite the full index on every commit

Rejected: commit cost proportional to the whole library, dead indexes
accumulate, and it still needs the backward scan.

### D. Two back-to-back copies of the index

Rejected. In a log with a two-barrier commit, the redundancy is structural:
every commit is either wholly present or absent, and the commit record is
checksummed. The spec's "footer index and redundant index" sections should be
rewritten to describe the log.

## Trade-offs

- **Opening costs a full replay.** Accepted: about 30–130 entries per pack,
  opened rarely. If that ever changes, header flag bit 0 allows an optional
  index.
- **An interrupted commit leaves dead bytes** (blocks and entries that were
  never committed). Bounded by pack size; there is no compaction. TODO:
  decide whether a repack tool is needed.
- **No entry can be revised.** Entry records are immutable and none
  supersedes another. If that changes, the record is a critical type, so old
  readers refuse rather than show stale entries. Thumbnails and user data are
  not placed by this ADR.
- **Recovery cannot prove a scanned frame was committed** (known limitation
  above).
- **A block payload of 4 GiB or more cannot be stored.** The file is skipped
  and reported, not chunked (see *Block*).
- **Packs can exceed the target size** by one original, or hold one large
  original alone (see the limits above).

## User data is not rebuildable

The SQLite index holds two different kinds of data:

| Data                                   | Rebuildable from packs? |
| -------------------------------------- | ----------------------- |
| File list, sizes, hashes, paths        | Yes                     |
| Dimensions, camera model, date taken   | Yes, by decoding originals |
| Thumbnails                             | Yes, by decoding originals |
| Albums, favorites, tags, captions      | **No.** This is the user's work. |

**Until user data is journaled, the SQLite file holds irreplaceable data and
must be backed up.** This must be stated in the app and in the documentation,
not only here.

Rebuilding the extractable parts is acceptable even in disaster recovery:
decoding 300 GB at Lepton speeds takes a few tens of minutes, and it happens
only then.

TODO: journal user data durably, either as records in the pack or in a
sidecar. It gets its own registered type, critical or ancillary as its meaning
requires, so that it can be added without a
format change. Until then, losing the SQLite file loses albums, favorites,
tags, and captions.

## Consequences

- `albumen-format` gains the file header, the frame, the entry, and the
  commit record, each with encode/decode round-trip tests, each checking
  every cap before allocating, all under `#![forbid(unsafe_code)]`.
- The existing 49-byte `BlockHeader` is replaced by a frame whose payload
  holds the codec ID, params, and bytes. Its "length is not checksummed"
  flaw goes away with it. The crate is unpublished and the format is 0.x, so
  this is a clean replacement.
- `albumen-core` needs a log reader with pending/committed handling, a
  two-barrier writer, and the recovery scan. Each needs conformance tests
  built from deliberately truncated, torn, and bit-flipped packs.
- **Two tests come before any of that code, and run in CI:**
  1. Truncate a valid pack at every byte offset. At each offset the pack must
     open as a clean prefix of whole commits, or fail cleanly; never a
     partial commit, never a panic.
  2. Flip each bit of a valid pack. Nothing may panic and nothing wrong may
     be accepted as committed.
  The replay function is fuzzed with the same oracle. Between them these
  catch most layout mistakes before any codec exists, so they are written
  first, against the frame encode/decode in `albumen-format`.
- Dedupe needs no special format support: several entries may point at the
  same block offset.
- `spec/SPEC.md` sections 4, 6, 9, and 10 need rewriting to match. This
  should happen only after this ADR is accepted.
- Thumbnails need either their own frame type or a sidecar file. Left for a
  later ADR.

## Decisions made

1. **Log only**, with the two-barrier commit. No snapshot, no trailer. An
   optional index may come later behind header flag bit 0.
2. **Sealing** is marked by a flag on the final commit record, not by a
   snapshot. A sealed pack is read-only.
3. **Time** is seconds (`i64`) plus nanoseconds. Creation time is not stored,
   because it is not portable. Optional fields allow adding it later.
4. **Photo metadata lives outside the pack.** Rebuild cost is acceptable.
5. **Names are bytes with an encoding flag and hold a relative path.**
6. **Every frame stores its own offset**, checked on read, so a valid frame
   is valid only where it was written.
7. **The high bit of the type byte is "must understand".** Unknown ancillary
   types are skipped; unknown critical types refuse the pack.
8. **The commit record carries a checksum over every byte since the previous
   commit record.**
9. **One block frame holds one whole original.** A block payload over 2³² − 1
   bytes is skipped and reported, not chunked. Chunking, if ever needed, is a
   new critical type; nothing is reserved for it.
10. **Refusing an unknown critical type has a deliberate override** for
    recovery, off by default and never available to a writer.
11. **Pack size is a target.** The writer rolls over at the target and at the
    entry cap, and gives an oversized original a pack of its own.

## Still open

1. **Journaled user data:** records in the pack, or a sidecar file?
2. **Thumbnails:** a frame type in the pack, or a sidecar?
3. **Repack tool:** is one needed to reclaim dead bytes?
