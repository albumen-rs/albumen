# ADR 0010: No format-aware PNG codec

- **Status:** Rejected
- **Date:** 2027-01-02

## Context

The roadmap and the README's expectations table have long said that PNG,
GIF and WebP are stored as-is and that "a format-aware codec may come
later". Lepton saves about 22% on JPEG by modelling the format, and the
question was whether the same idea pays for PNG.

The constraint is the one rule every codec must keep: `decode` returns the
*original file* bit for bit. A PNG re-encoder (oxipng, zopfli) is therefore
out, because it writes a different file that decodes to the same pixels. A
PNG codec for Albumen can only undo the file's compression, store the result
compressed some other way, and put the original bytes back exactly.

Only two designs do that:

- **Stream compression.** Compress the whole file with something stronger
  than what it already is.
- **Reflate.** Inflate the IDAT stream to the filtered scanlines, store
  those with LZMA together with the zlib settings, and deflate them again on
  decode. It is byte-exact only when the second deflate reproduces the
  original stream.

Both were measured on 2027-01-02 over the 14 PNG files of
[albumen-corpus](https://github.com/albumen-rs/albumen-corpus) (0.3–21.9 MB:
artwork scans, cutouts with an alpha channel, a coloured SEM image, an 1735
engraving, a NASA image). Python's `lzma` at preset 6 and its `zlib`
(1.3.1, the stock deflate) did the work.

| Measure                                  | Result                                  |
| ---------------------------------------- | --------------------------------------- |
| LZMA over the whole file                 | **−0.4%**: every file grows             |
| LZMA over the inflated scanlines         | **20.1% smaller** (8–37% per file)      |
| Re-deflate reproduces the original IDAT  | **4 of 7** files, none on the first try |
| Cost of a failed parameter sweep         | 35–200 s per file under 2 MB            |

The third row is the decisive one. Re-deflation reproduced four files, each
with a different setting (level 9, level 1, and level 5 with the *filtered*
strategy); three could not be reproduced by any of the 405 combinations of
level, memory level and strategy that stock zlib offers. Those were written
by a different deflate implementation, and a real library would contain a
mixture of writers.

## Decision

**Albumen does not add a PNG codec.** PNG files stay stored as-is, and the
README's expectations table keeps its measured row.

## Consequences

- The 20% is real but out of reach without a different kind of tool. A
  precomp-style codec that stores a *diff* of the deflate stream when it
  cannot be reproduced would recover the other half of the files. That is a
  large and delicate piece of machinery for one format that a photo library
  holds few of, so it is not built now.
- The question should be reopened if a pure-Rust reflation crate with a
  good track record appears, or if users report libraries that are mostly
  PNG. The measurement above is the baseline to beat, and the corpus now
  holds 14 PNG files to repeat it.
- Codec ID `3` stays reserved. Nothing in the format changes, so no test
  vector is needed.
- GIF and WebP were not measured separately. Their compressed streams are
  of the same kind as PNG's, so the same reasoning applies until shown
  otherwise.
