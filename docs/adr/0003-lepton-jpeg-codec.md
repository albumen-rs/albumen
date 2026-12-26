# ADR 0003: Lepton as the JPEG codec

- **Status:** Proposed
- **Date:** 2026-12-26

## Context

Codec ID `2` is reserved for Lepton, a recompression of JPEG that recovers the
original file bit for bit and saves roughly 20%. Until now it was a stub that
refused every file, and a JPEG was compressed with zstd, which saves a few
percent at best.

`SPEC.md` section 7 requires a new codec to come with the specification of
its exact byte stream and params, "so that every implementation produces
identical stored bytes". That sentence was written for codecs Albumen defines
itself. Lepton is not one: it is a format defined by Dropbox's C++ project,
and Albumen would use an existing implementation. So two questions come
before any code: which implementation, and what "identical" can mean when the
encoder is someone else's.

## Decision

1. **Use the `lepton_jpeg` crate** (Microsoft's Rust port of Dropbox
   Lepton). It is Apache-2.0, like Albumen, pure Rust under
   `#![forbid(unsafe_code)]`, handles baseline and progressive JPEG, and was
   last pushed in December 2026. Its README says the port was made during a
   security review of the C++ code.
2. **Albumen does not define the Lepton bitstream.** `SPEC.md` section 7.1
   fixes the container's fixed header, names the reference encoder and its
   settings, and defines a conforming encoder by two tests: its output decodes
   to the original with the reference decoder, and its header is byte-identical
   to the reference encoder's except for the five bytes that identify the
   encoder build.
3. **The codec has no params.** Its settings are fixed by the spec, so the
   block's params length is zero.
4. **A JPEG the codec refuses is not an error.** Ingest falls back to the
   rule every other file gets: zstd if that makes the file smaller, else
   stored unchanged. The file is always kept.
5. **The declared minimum Rust version rises to 1.99.1**, because the crate
   requires it.

## Evidence

Measured on 2026-12-26 with `lepton_jpeg` 0.5.9 on one Windows machine. The
files were real photographs, read in place.

| File             | Size      | Saved  | Encode (1 thread) | Encode (8 threads) | Decode (8 threads) | Round trip       |
| ---------------- | --------- | ------ | ----------------- | ------------------ | ------------------ | ---------------- |
| Small image       | 393 KB    | 17.2%  | 86 ms             | 43 ms              | 31 ms              | Bit-identical    |
| Photo A           | 9.5 MB    | 18.1%  | 1.32 s            | 0.44 s             | 0.28 s             | Bit-identical    |
| Photo B           | 21.7 MB   | 21.2%  | 2.70 s            | 0.87 s             | 0.56 s             | Bit-identical    |
| Photo C           | 58.4 MB   | —      | Refused           | Refused            | Refused            | —                |

Three things were learned that the design depends on:

- **The thread setting did not change one byte.** Settings of 1, 8 and 16
  threads, on a single-threaded and on a multi-threaded pool, gave the same
  hash for every file.
- **The feature preset did.** The crate has three named presets. Its
  "vector write" and "vector read" presets gave identical output; its "scalar
  read" preset gave different bytes. So the preset is what the spec must
  fix, and it does.
- **The 58 MB file was refused**, because its coefficient buffers exceed the
  crate's default 512 MiB limit. Decision 4 is therefore exercised on real
  photos, not only on paper.

## Why not define the bitstream ourselves

Defining it would mean writing and maintaining a specification of an
arithmetic-coded stream we do not own, and every fix upstream would make
Albumen's copy wrong. Naming the reference encoder is honest about what is
true: the bytes are whatever that encoder, at that version, produces.

The cost is that stored bytes depend on the crate's version: the header
carries the encoder's version number and build revision in five bytes, and a
future version could also change the bitstream. This is accepted. The
decoder is told by header flags which of the two encoding options was used,
so files remain readable across versions, and every block still carries the
hash of the original it must decode to. Updating the crate is therefore safe
for old packs; it only means new blocks may not be byte-identical to what the
old version would have stored.

## Alternatives considered

### A. Bind the C++ Lepton

It needs a C++ toolchain on every platform and is no longer maintained by
Dropbox. The Rust port reads and writes the same format, and its project
describes a security review of the original.

### B. Write a JPEG codec for Albumen's format

Full control and identical bytes by construction, but a large project for a
problem that already has a good solution.

### C. Keep zstd for JPEG

Simple, but saves a few percent where Lepton saves about twenty.

## Consequences

- `SPEC.md` section 7 marks Lepton as specified and gains section 7.1.
- `albumen-codecs` implements `Lepton` over the crate, and ingest tries it
  for a file that starts with the JPEG marker `FF D8 FF`.
- Ingest holds one whole file in memory today. Lepton adds coefficient
  buffers for the same file, up to 512 MiB more. Peak memory per JPEG grows
  accordingly and should be measured before the desktop app embeds the core.
- Lepton is slower than zstd: about a second per large photo to encode and
  half a second to decode, single files at a time. Unpacking a whole pack of
  JPEGs takes minutes per gigabyte. That is acceptable for an archive and is
  the price of the saving.
- Interoperability with the C++ Lepton tool is claimed by the crate and has
  not been tested by Albumen.

## Still open

1. Should ingest decode Lepton files with several files at once, to use idle
   cores on small photos?
2. Should the corpus gain a progressive JPEG and a JPEG with restart markers,
   both of which exercise paths none of the measured files may have used?
