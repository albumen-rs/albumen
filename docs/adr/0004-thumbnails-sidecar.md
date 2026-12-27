# ADR 0004: Thumbnails in a sidecar file

- **Status:** Proposed
- **Date:** 2026-12-27

## Context

ADR 0002 fixed what a thumbnail is (WebP, 256 px long edge, derived, never
used to verify an original) and left open where thumbnails live: a frame type
in the pack, or a sidecar file. `SPEC.md` section 8 has said "not defined"
since.

Thumbnails are different from everything else the pack holds. The pack
protects originals that cannot be replaced: append-only, two flushes per
commit, a checksum on every frame. A thumbnail can be deleted and rebuilt by
decoding the original. Giving it the pack's guarantees costs the pack's
price and protects nothing that matters.

## Decision

Thumbnails live in **one sidecar file per pack**, named `<pack>.thumbs`. It
is a cache. `SPEC.md` section 8 defines its layout.

## Why not a frame type in the pack

- **A sealed pack cannot take them.** No writer may append to a sealed pack,
  and thumbnails are made after the originals are stored. A sealed pack would
  have nowhere to put them.
- **They are made slowly, after the import.** Decoding a large JPEG through
  Lepton takes about half a second. A pack of thousands of photos gets its
  thumbnails minutes or hours after its last commit. A frame type would tie
  that work to the pack's commit protocol; a sidecar is written whenever a
  thumbnail is ready.
- **Every thumbnail would cost two flushes.** That is the right price for a
  photograph and the wrong price for a 10 KB preview.
- **It is a format change.** A new frame type needs older readers to be
  considered. The sidecar changes nothing in the pack.

## What the sidecar is

A short header, then records appended one after another. Each record holds
the original's BLAKE3 hash as its key, the WebP image, and a checksum over
both. A reader stops at the first record that is short or fails its
checksum, so a torn tail costs one thumbnail.

Three rules keep it simple:

- **Keyed by content, not by position.** The key is the original's hash, so a
  thumbnail stays valid whichever pack or entry holds the original, and it
  can never be stale. An orphaned record, for an original no longer present,
  is harmless.
- **Torn tails are dropped.** Before appending, the writer cuts the file back
  to the end of the last valid record. Nothing is saved first, unlike a pack's
  torn tail, because nothing irreplaceable is there.
- **No flush is required.** A writer may flush; it must not need to. What a
  crash loses is regenerated.

## Trade-offs

- A pack is no longer one self-contained file: there is a second file to
  copy, move and back up alongside it, or to let go of.
- A pack renamed or moved without its sidecar loses its thumbnails. They are
  rebuilt.
- The sidecar grows and is never compacted. Deleting it is always safe.

## Consequences

- `SPEC.md` section 8 defines the sidecar. The heading changes from
  "Thumbnail region" to "Thumbnail sidecar".
- `albumen-core` gains a thumbnail store: open, look up by hash, append,
  rebuild. Making a thumbnail needs image decoders and a WebP encoder, which
  Albumen does not have yet; choosing them is left to the implementation's
  pull request.
- The pack is unchanged. No frame type, no flag, no version change.

## Still open

1. Should a library-wide store replace per-pack sidecars, so one file serves
   every pack? Per-pack keeps the "copy the pair" rule simple; one file
   avoids duplicates across packs and grows without bound.
2. Should the sidecar be compacted when its orphaned records pass some
   share of its size?
