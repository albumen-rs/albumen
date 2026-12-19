# ADR 0002: File layout and commit protocol

- **Status:** Proposed (revised after review)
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
| 4      | 1     | type                                             |
| 5      | 1     | flags, all zero unless defined                   |
| 6      | 2     | zero                                             |
| 8      | 4     | payload length (u32)                             |
| 12     | 16    | header checksum: BLAKE3 of bytes 0–12, truncated to 128 bits |
| 28     | len   | payload                                          |
| 28+len | 32    | payload checksum: BLAKE3 of the payload         |

A frame is 60 bytes plus its payload. Properties:

- **The length is inside the checksummed header.** A corrupted length fails
  the header checksum, so a reader never jumps to a wrong offset on the
  strength of a bad number.
- **The header checksum is checked before anything else is read.** Only then
  is the payload read, and only up to the type's maximum (below).
- **The payload checksum is at a known position** (header + length), so it
  can be found without parsing the payload.
- **Every length is capped, per type, and the cap is applied before
  allocating or seeking.** A length above the cap makes the frame invalid.

Types:

| Type | Item          | Payload maximum | Meaning                                     |
| ---- | ------------- | --------------- | ------------------------------------------- |
| 1    | Block         | 4 GiB − 1       | One original, encoded by a codec            |
| 2    | Entry         | 8 KiB           | Describes one original and points at a block |
| 3    | Commit record | 64 bytes        | Ends a commit                               |
| 4–63 | Reserved      |                 | Future registered types                     |
| 64–191 | Experimental |                 | Private use; never written by official tools |
| 192–255 | Invalid     |                 | Always rejected                             |

A reader that meets a **reserved or experimental** type with a valid header
and checksum skips the frame by its length. A reader that meets an **invalid**
type treats the frame as damaged. This is what lets new item types be added
without invalidating old readers.

Field-level caps, checked while parsing: names 4096 bytes, codec params 255
bytes, optional fields 1024 bytes each.

### Block (type 1)

| Size   | Field        |
| ------ | ------------ |
| 1      | codec ID     |
| 1 + n  | codec params, length-prefixed |
| rest   | encoded bytes |

Decoding the payload with the named codec must reproduce the original bytes,
whose BLAKE3 hash is in the entry.

### Entry (type 2)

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

### Commit record (type 3)

| Size | Field            |
| ---- | ---------------- |
| 8    | commit sequence  | Starts at 1, +1 per commit; must be exactly one more than the previous |
| 8    | first entry offset | Start of the first entry frame of this commit |
| 4    | entry count      | Entries in this commit |
| 2    | flags            | Bit 0: the pack is **sealed**. No writer may append to a sealed pack. |
| 42   | zero             |

### Writing a commit (two barriers)

1. Append the block frames.
2. Append the entry frames.
3. **Flush** (fsync) the file.
4. Append the commit record frame.
5. **Flush** (fsync) the file.

The commit is durable only once step 5 returns.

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
2. From offset 32, read frames one after another:
   - Check the header checksum. Then check the type and the length cap.
     Only then read the payload and check its checksum.
   - Collect entry frames into a **pending** list.
   - On a commit record: check its sequence, offset, and count against the
     pending entries. If they agree, move the pending entries to **committed**
     and continue. If they disagree, the log is damaged from here on.
3. At the end of the file: the committed entries are the pack's contents.
   Pending entries left over are from an interrupted commit. They are
   reported and ignored, together with any blocks only they reference.
4. If a frame fails validation, the sequential walk stops there. Everything
   committed before it is intact. Recovery (below) takes over for the rest.

### Recovery

Recovery is used only when the sequential walk fails before the end of the
file. Its goal is to find intact blocks after the point of damage.

1. Scan forward from the damaged frame's start for the frame magic.
2. At each hit, validate the frame completely: header checksum, type,
   length cap, payload checksum, and that the whole frame lies inside the
   file.
3. Require corroboration. A frame found by scanning is accepted only if the
   frame that follows it, at the position its length implies, also validates.
   Random bytes rarely produce two valid frames in a row.
4. Resume the sequential walk from an accepted frame.

**Known limitation.** A `.mva` file stored inside a pack (codec `Stored`)
contains valid frames in its payload. A scan that starts inside such a
payload would find frames that pass every check. Recovery therefore reports
frames found by scanning as *recovered, provenance unverified*, separately
from the committed entries, and lists their original BLAKE3 hashes. It never
merges them silently into the pack's contents. The fix for exact position
checking in a pointer-free format is not known and is left open.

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
  supersedes another. Thumbnails and user data are not placed by this ADR.
- **Recovery cannot prove where a scanned frame came from** (known limitation
  above).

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
sidecar. Frame type 4 is reserved for it so that it can be added without a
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

## Still open

1. **Journaled user data:** records in the pack, or a sidecar file?
2. **Thumbnails:** a frame type in the pack, or a sidecar?
3. **Repack tool:** is one needed to reclaim dead bytes?
4. **A 4 GiB cap on a single block.** Fine for photos; a decision for video.
