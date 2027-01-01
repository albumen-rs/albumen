# ADR 0006: The SQLite index is a pure cache over the packs

- **Status:** Accepted
- **Date:** 2026-12-31

## Context

A library is many packs, each holding tens of entries. Listing what a library
contains today means opening every pack and walking it. That is tolerable for
one pack and intolerable for a shelf of them, and it cannot answer anything
but "what is in this pack". ADR 0002 and ADR 0005 both assume a SQLite index
that makes the library browsable, and ADR 0005 settled where it lives: the
library folder, beside `journal.mva`. User data is journaled (ADR 0005), so
nothing irreplaceable depends on the index any more. This ADR decides what
the index holds, how it stays correct, and what it deliberately does not do.

## Decision

1. **One SQLite file per library**, `index.sqlite`, in the library folder
   next to `journal.mva`. Like the journal, it is named on the command line;
   no default location is chosen until a crate for the OS Documents folder
   is added (ADR 0005 left that open too).
2. **The index holds only what the packs hold.** One row per committed
   entry: the BLAKE3 hash, the stored name as bytes plus its encoding flag,
   the pack file, the entry's frame offset, the stored payload length, the
   original length, and the codec ID. The pack is named by its path.
   `SPEC.md` section 14 gives the schema.
3. **No user data in the index.** Tags, favorites, captions and albums are
   read from the journal when they are needed, not copied into the index.
   The journal is megabytes at realistic scale and replays in memory in
   milliseconds; a second copy would be a second thing to keep current, and
   it would blur the one sentence a user must be able to trust: *deleting
   the index loses nothing.*
4. **Crate: `rusqlite` 0.44 with the `bundled` feature.** MIT; the bundled
   SQLite amalgamation is public domain; MSRV 1.89.0, under the workspace's
   1.99.1. Bundled because the system SQLite on Windows cannot be relied on.
5. **A pack's rows are valid while the pack file is byte-identical in
   length to what was indexed.** A pack is append-only and its committed
   entries are immutable, so an unchanged length means nothing new to
   index. Any other length (shorter, longer) marks that pack stale: its
   rows are dropped and it is re-read on the next `rebuild`. A pack whose
   file is gone cannot be given at all (every path given must be there);
   it stays in the index only until the next `rebuild`, which drops it.
   The pack's path is its identity. A pack that has been renamed or moved
   is indexed again as if new, and the rows for the old path are dropped.
6. **Rebuild is the only repair.** SQLite's own rollback keeps the file
   whole, but the index gets no custom checksums, no torn-tail machinery,
   and no journalling of its own. A damaged, stale, or unwanted index is
   deleted and rebuilt from the packs. This is stated deliberately: the
   pack's protections exist because the pack is irreplaceable; the index is
   not, and copying them here would be machinery with nothing to protect.
7. **Commands:** `albumen index <index.sqlite> rebuild <pack or folder>...`
   and `albumen index <index.sqlite> status <pack or folder>...`, shaped
   like `albumen journal <file> ...`. `rebuild` re-reads every pack given
   (a folder means every `.mva` directly inside it) and replaces the index
   in one transaction. `status` compares what it was given against what it
   holds and reports, exiting 1 when any pack given is not up to date,
   like `report`. Every pack or folder given must be there: a misspelled
   name is an error before the index is touched, not an empty result.
   Queries (list, search) come later; this change builds the cache and
   proves it can be rebuilt.

## What the implementation chose

Details the decision above left open, settled while building it:

- **One file, no sidecars.** The index uses SQLite's rollback journal, not
  WAL, so there is no `-wal` or `-shm` file beside it and "delete it" means
  one file.
- **`payload_length` is the length of the entry's block payload**, the
  bytes the original takes in the pack (codec, params, data), read from
  the block frame's own header. `original_length` is the original's size.
- **A pack's path is stored absolute.** The same pack spelled two ways is
  one pack. A path that is not valid UTF-8 is refused, since it cannot be
  a key; names inside packs are never text and are not affected.
- **Entries count as committed once their commit record is validated.**
  Entries of an interrupted commit are not indexed and are reported.
- **A damaged pack has what was committed before the damage indexed**, and
  the damage reported; the run then exits 1. A pack that cannot be read at
  all is skipped, reported, and also exits 1.
- **A pack's header alone is an empty pack**, valid, with nothing to
  index.
- **A file at the index's path that is not an Albumen index is refused and
  left alone**, whatever it is. One of another Albumen schema version is
  started again by `rebuild`, since it is a cache, and refused by `status`.
- **`status` makes nothing**: neither the index nor its folder. `rebuild`
  makes the library folder on its first run, as the journal does.

## Why not materialize user data or photo metadata

- **User data** (above): the journal is small, and the index must stay
  unconditionally rebuildable.
- **Dimensions, camera model, date taken**: `SPEC.md` section 6 says they
  "belong in the index", because they can only be got by decoding
  originals. That is a real extraction pass over every photograph, and it
  is deferred. Until it exists, the index is a file list with hashes and
  locations — which is already what listing a shelf of packs needs.

## Duplicates

Ingest dedupes within and across packs, but a hash can still appear in more
than one pack (a pack kept deliberately, or packs built by different runs).
The index keeps every row. A lookup by hash returns all of them and picks
the lowest pack path, then the lowest frame offset, so an answer is the same
on every machine.

## What can go wrong, and what is done about it

- **The index file is lost, corrupt, or from an older schema.** Delete it
  and run `rebuild`. The schema version is stored in the file; one of
  another version is treated as no index at all and made again by
  `rebuild`.
- **A pack changes after indexing** (new commits appended, a shortened or
  damaged file). The length check finds it; the pack is stale until the
  next `rebuild`. `status` says so. Nothing in the pack is touched.
- **Two indexes for one library.** Possible today because the path is
  given on the command line. They waste disk and can disagree only while
  one of them is stale; the packs and the journal are untouched by both.
- **Concurrent writers.** SQLite's locking applies. One process rebuilding
  while another reads is safe; two rebuilds at once serialize.

## Consequences

- `SPEC.md` gains section 14, and section 6's "until user data is
  journaled" caveat is retired: user data is journaled (section 13) and the
  index is rebuildable without exception.
- `albumen-core` gains an `index.rs` (schema, open, rebuild, staleness
  check) and `albumen-cli` gains the `index` command.
- `rusqlite` joins the workspace. `cargo deny` must accept MIT and the
  public-domain amalgamation; the `bundled` build needs a C compiler, which
  all three CI platforms have.
- The name column stores bytes plus the encoding flag, never SQL text, so
  a Linux raw-byte name survives the index exactly as it survives the pack.

## Still open

1. **Queries.** Implemented so far: `albumen index list` (every entry, in
   pack order) and `albumen index find <hash>` (the entry for a hash, by
   the duplicate pick rule, with the other packs holding it counted).
   Finding by name, and any richer search, is still open.
2. **Derived photo metadata.** Answered by ADR 0007: dimensions and EXIF
   fields live in a `photos` table (schema version 2), filled by
   `albumen index photos`, which restores and proves each original
   before reading its headers.
3. **Default location.** Answered by ADR 0008: with no file named, the
   index is `index.sqlite` in the library folder; `dirs` 7.0 provides the
   OS's Documents folder, and `--library DIR` names another folder for
   one run.
