# ADR 0005: A journal for user data, in the user's documents

- **Status:** Accepted
- **Date:** 2026-12-27

## Context

Albums, favorites, tags and captions are the user's own work. Everything else
Albumen keeps can be rebuilt by decoding the originals; this cannot. ADR 0002
said so and left two things open: whether user data is journaled as records
in the pack or in a sidecar, and where the file lives. Until it is journaled,
the only copy is a row in the SQLite index, and deleting the index deletes
the user's work.

## Decision

1. **User data lives in one journal file per library**, `journal.mva`, not
   in the packs. `SPEC.md` section 13 defines it.
2. **The journal is a `.mva` file.** It has the pack's header, frames,
   checksums and commit records, and reuses everything that already exists
   for them. It holds only user-data records, a new critical type, and is
   marked by header flag bit 1.
3. **Every change is one commit**, with the pack's two flushes. The journal
   is small, so the price is negligible and the data deserves it.
4. **The library folder is the user's Documents folder**: `Albumen` inside
   it (`Documents\Albumen` on Windows). It holds the journal and the SQLite
   index. The user can move it.

## Why not records in the packs

- **A sealed pack cannot take them.** No writer may append to a sealed pack,
  and most of a library's packs will be sealed. A tag added next year would
  have nowhere to go.
- **An edit is small and frequent; a pack is neither.** Tagging a photo is a
  few hundred bytes. Storing that in a pack means opening a file of
  irreplaceable photographs to write it, and keeping every pack writable
  for as long as the library is used. Packs may also be on read-only or
  offline media.
- **A change often spans packs.** An album, or a tag on a whole trip, covers
  photographs in several packs, so no one pack is its home.
- **A pack would be written for reasons unrelated to photographs**, which
  breaks the simplest thing a user can believe about it: that it is written
  once and then left alone.

## Why the user's Documents folder

- **Not the install folder.** It is wiped on update or uninstall, and on
  Windows needs administrator rights to write.
- **It must be on a disk that is always attached and writable.** Every edit
  writes to the journal, so it cannot live on the external drive that may
  hold the packs.
- **Documents over the hidden app-data folder**, because the journal is the
  one file that cannot be rebuilt, and the likeliest way to lose it is a
  user who never knew it existed. In Documents it can be found, copied and
  backed up, and it is often already synced. The cost is that it can also be
  deleted by mistake.

Thumbnails are not in this folder: they stay beside their packs (ADR 0004).

## Size

An estimate from the record sizes, not a measurement. One change is about
300 bytes with its framing and commit record. Ten thousand tag applications
are about 3 MB, and a hundred thousand changes about 30 MB. Compacted, the
final state of 50,000 photographs with tags and captions is about 5 MB.

## What can go wrong, and what is done about it

- **The journal is lost or damaged.** The user's work is gone. Packs cannot
  give it back. The app **must** say where the journal is and that it must be
  backed up, and **must** make copying or exporting it easy.
- **The journal grows with every edit.** Compaction writes a new journal
  holding only the current state, flushes it, and replaces the old one. It
  is not needed until the journal is far larger than its compacted size, and
  is left to a later change.
- **A crash mid-change.** The pack's rules apply unchanged: the last commit
  is whole or absent, and a torn tail is cut only when nothing intact
  follows it. A change lost this way is one the user can see is missing and
  repeat.

## Consequences

- `SPEC.md` gains section 13, the type `0x84`, header flag bit 1, two caps,
  and a corrected statement in section 6.
- `albumen-core` needs a journal writer and reader. The frame, commit record,
  torn-tail and flush code already exist; what is new is the record and a
  commit that holds no entries.
- The index becomes a pure cache: delete it, and it is rebuilt from the
  packs plus the journal.
- A journal written by a tool that knows type `0x84` is refused by a tool
  that does not, as any unknown critical type is. That is right for data
  that must not be silently dropped.
- Implemented: `albumen_format::UserRecord`, `albumen_core::Journal` and
  `UserState`, and `albumen journal` (`show`, `export`, `tag`, `untag`,
  `favorite`, `unfavorite`, `caption`, `album`, `album-add`, `album-remove`,
  `album-delete`). Two rules are the command line's, not the format's: a
  tag or an album name may not be empty, and an album command needs an
  album that exists. A reader refuses the action "remove" for a caption,
  because the table in `SPEC.md` section 13 gives it "set" only.

## Still open

1. **Export.** Answered 2027-01-01: `albumen journal <file> export-text
   <out>` writes the committed state as a readable text file (albums with
   their members, favorites, tags, captions), never overwriting, flushed.
   An export of a damaged journal describes only what was committed before
   the damage and says so on standard error, exiting 1.
2. **Compaction trigger.** Answered 2027-01-01: only on request, as
   `albumen journal <file> compact`. The journal is irreplaceable, so it
   is never rewritten on its own; the command refuses a damaged journal
   or one ending in an interrupted change, writes the new file beside the
   old one with one commit per record, reads it back and compares its
   state, and only then renames it over the old journal.
3. **Portable IDs.** Answered 2027-01-01: the writer-chosen ID stays.
   Records name photographs by their BLAKE3 hash, which is stable
   everywhere; albums keep an ID the writer chose, recorded in the
   journal, so it is exactly as stable as the journal itself. Deriving an
   ID from the album's name would break on a repeated name, and random
   IDs would only pay off if journals from two machines were ever
   merged — a feature that does not exist. If it ever does, its design
   decides this again with the merge on the table.
