# ADR 0007: Photo metadata lives in the index, extracted from the originals

- **Status:** Accepted
- **Date:** 2027-01-01

## Context

`SPEC.md` section 6 says dimensions, camera model and date taken "belong in
the index", because no pack records them: they can only be got by reading
the original bytes. ADR 0006 deferred them, saying their extraction "needs
its own ADR (it decodes every original once)". This is that ADR.

## Decision

1. **The index gains a `photos` table, schema version 2**: one row per
   distinct original hash — `width`, `height`, `orientation`,
   `taken_at`, `camera_make`, `camera_model`. Every column may be NULL:
   an unknown value is unknown, never guessed. The table is keyed by
   hash, not by pack, because one original is one hash however many
   packs hold it. `SPEC.md` section 14 gives the schema.
2. **Extraction reads headers, not pixels, wherever that can be done.**
   Dimensions come from the format's own header through
   `image::ImageReader::into_dimensions`, which constructs a decoder and
   asks it for the size without decoding a pixel. EXIF comes from the
   container's EXIF through `kamadak-exif` 0.6.2 (`exif`, BSD-2-Clause;
   its one dependency, `mutate_once` 0.1.2, is BSD-2-Clause; MSRV 1.60),
   which reads the EXIF block without decoding pixels either.
3. **The original bytes are restored and proved first.** An entry's block
   is decoded through its codec — the same restore path thumbnails use —
   and its BLAKE3 hash must match the entry's before anything is read
   from it. A mismatch is reported, never extracted from.
4. **The command is `albumen index <file> photos <pack or folder>...`**,
   with `--again` to re-extract what is already there. It fills in only
   what is missing: a hash with a row is skipped unless `--again`. Exit
   rules as `rebuild`: a skipped or damaged pack is a warning and exit 1;
   an entry whose original does not verify is listed and the run exits 1.
5. **What is extracted, per format**: dimensions for all six (JPEG, PNG,
   GIF, WebP, BMP, TIFF); orientation, date taken, camera make and model
   from the EXIF a container carries — JPEG and TIFF in practice, WebP
   and PNG when one is present. BMP and GIF have no EXIF; their columns
   stay NULL. Orientation is stored, not applied: it describes the file.
6. **`rebuild` leaves `photos` alone.** The photos table is keyed by hash
   and the packs' entries by pack; `rebuild` drops and re-reads the
   entries and never touches the photos rows. An original's metadata is
   as true after a rebuild as before: the original cannot change without
   changing its hash.

## Why extraction is a separate command

`rebuild` must stay fast: it walks frame headers only, and indexing a
shelf of packs takes seconds. Extraction reads original bytes. For a
`Stored` JPEG that is milliseconds (header and EXIF block only). For a
Lepton-compressed JPEG it is a **full Lepton decode** before the header
can be read — measured at 0.3 to 0.56 seconds per photo on real files
(the numbers behind ADR 0003). A library of 20,000 Lepton-compressed
photos is two to three hours, once, by choice. That cost is exactly why
it is not folded into `rebuild`.

## What is not extracted

- **GPS coordinates.** They are the user's location history and do not
  belong in a cache that gets copied and synced with the rest of the
  index. If they are ever needed, they get their own ADR and their own
  decision about where they may live.
- **Lens, exposure, keywords, ratings, and the rest of EXIF.** The six
  columns are what browsing needs. More columns are cheap to add later
  (schema version 3); extracting everything "while we're at it" is how a
  cache turns into a shadow database nobody audited.
- **Subsecond times.** `taken_at` is the second the shutter fired, as
  EXIF records it, rendered `YYYY-MM-DD HH:MM:SS`. EXIF has no time
  zone; the string is stored as written.

## What can go wrong, and what is done about it

- **An original does not decode to its hash.** Listed, counted, exit 1;
  nothing is extracted from unproved bytes.
- **EXIF is absent, malformed, or lies.** Absent and malformed mean
  NULL. Lies are not Albumen's problem: the field describes what the
  camera wrote, and a photograph whose clock was wrong keeps a wrong
  `taken_at`, like any other photo library.
- **The index is deleted.** `photos` is rebuilt by running `photos`
  again, with the same cost as the first time. Nothing else is lost.
- **Two packs hold the same hash.** One row: the metadata is of the
  original, not of a copy.

## Consequences

- `SPEC.md` section 14 gains the `photos` table and the rebuild rule.
- `albumen-core` gains an extractor (restore, prove, read headers, EXIF)
  and the index gains schema version 2 and the `photos` table.
- `kamadak-exif` joins the workspace; `cargo deny` already allows
  BSD-2-Clause.
- `image::ImageReader::into_dimensions` reads six format headers; this
  is the first use of `image` outside thumbnail rendering.

## Still open

1. **Queries over metadata.** Done 2027-01-01: `albumen index list
   --taken` sorts the dated entries oldest first, `search` finds names by
   exact bytes, and `--camera` (make or model, exact bytes) and
   `--from`/`--to` (inclusive `YYYY-MM-DD` bounds) filter them. What is
   left is presentation, not query: a nicer table, counts by camera.
2. **Thumbnails could carry orientation into `render`** so a thumbnail
   never re-reads EXIF; today the renderer reads orientation from the
   original each time.
