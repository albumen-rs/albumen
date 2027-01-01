# ADR 0009: HEIC and HEIF thumbnails behind an optional feature

- **Status:** Accepted
- **Date:** 2027-01-01

## Context

HEIC and HEIF originals are stored, verified and unpacked like everything
else, but they get no thumbnail: the two Rust decoders were `libheif-rs`
(an MIT wrapper linking the C library libheif, LGPL) and `heic` (pure Rust,
AGPL-3.0-or-commercial), and the licence rule allowed neither. The user
asked for HEIC thumbnails more than once, and on 2027-01-01 chose the
direction: an **optional, off-by-default feature** backed by libheif, with
the licence rule rewritten as a policy. This ADR is that policy and the
feature's design, based on a build-story verification from the crates'
own sources (Cykooz/libheif-sys 5.4.0+1.23.7, Cykooz/libheif-rs 3.1.0).

## Decision

1. **The licence rule becomes a policy, not only a list.** The allow-list
   in `deny.toml` stays exactly as it is and governs **default builds**:
   nothing published and nothing CI checks by default contains GPL, AGPL
   or LGPL code. **Optional, off-by-default features** may link a
   *decoder* under LGPL, dynamically, provided the ADR documents it and
   the binary never embeds a copy. **AGPL is out entirely**, behind any
   flag. GPL/AGPL/LGPL *crates* remain denied — this rule is about the
   C libraries an optional feature links, which cargo-deny cannot see.
2. **The feature is `heic` on `albumen-core`, off by default.** Enabling
   it is a build-time choice
   (`cargo build --features heic`), like any codec.
3. **System libheif, dynamically linked — not the vendored build.** The
   crate offers an `embedded-libheif` feature that compiles its vendored
   libheif statically, and that path was examined and **rejected**: it
   compiles libheif's encoders too, including **x265, which is GPL-2.0**,
   into the binary. The policy keeps GPL out of the binary, and
   thumbnails need decoding only. The system library keeps the binary
   clean and the LGPL obligations standard: name libheif in the notices,
   link to its source, allow relinking. We distribute no copy of it.
4. **The build needs libheif ≥ 1.17 present** (`apt install libheif-dev`
   on Ubuntu, `brew install libheif` on macOS, the dynamic vcpkg triplet
   on Windows). Without it, enabling the feature fails at build time with
   the linker's error — stated, never papered over. A user who does not
   enable the feature needs nothing.
5. **What the feature does:** an original that the six `image` formats
   cannot decode is offered to libheif, which reads HEIC, HEIF and AVIF
   (HEVC by libde265, AV1 by dav1d). It is a **decoder only**; nothing in
   Albumen encodes. The thumbnail path is unchanged otherwise: restored,
   proved against the hash, rendered 256 px WebP, upright by the
   container's orientation. Without the feature, those originals keep
   today's behavior: listed as no thumbnail, archive untouched.
6. **CI gains a separate job** that installs libheif and runs the
   heic-gated tests, so the feature stays proven without making libheif a
   requirement of every job. The default jobs are unchanged.

## What was verified, and what was not

- **Verified from the crates' sources:** `libheif-rs` 3.1.0 is MIT, has an
  optional `image` 0.25.10 integration (the same version the workspace
  already uses) and version gates down to libheif 1.17 (Ubuntu 24.04's
  package); `libheif-sys` 5.4.0+1.23.7 links `links = "heif"`, needs a
  version feature (ours: `v1_17`), and on Windows/msvc always resolves
  libheif through **vcpkg** — the vendored build is not used there.
  libheif's `COPYING` declares LGPL.
- **Not verified yet:** the exact `libheif-rs` API for decoding to pixels
  and for reading the container's orientation (read from the vendored
  source during implementation), and the Windows vcpkg step's build time
  (it compiles libheif and its codecs; cacheable).

## Honest costs

- **Legal, when the feature is on:** the build must comply with
  LGPL-3.0 for libheif and its HEVC decoder libde265 (notice, source
  availability, relinking). For a distributed binary that is a real
  obligation; for a personal build, effectively none. We never
  distribute libheif itself.
- **Patents, one sentence:** HEIC thumbnails require HEVC *decoding*,
  which carries MPEG-LA patent-pool considerations independent of
  open-source licences — the same situation every photo application is
  in; no rule in this repository changes that.
- **Build friction:** the feature needs a system package, named above,
  and one more CI job. That is the price of keeping GPL and AGPL out of
  the binary, and it is paid only by whoever enables the feature.
- **Alternative rejected:** the pure-Rust `heic` crate is AGPL-3.0 or
  commercial, and AGPL is out entirely; the embedded build is out for
  x265.

## Consequences

- `albumen-core` gains the `heic` feature and a decoder hook in the
  thumbnail renderer; `albumen-cli` and the README say which formats get
  thumbnails when the feature is on.
- `deny.toml` gains a comment recording the policy (the allow-list does
  not change: `libheif-sys` is MIT, and the LGPL library is not a crate).
- `SPEC.md` section 8's "no thumbnail yet" line points here.
- The `where`-style transparency continues: the CLI can say whether the
  running build has HEIC support.
- ADR 0004's "other formats get no thumbnail" statement stays true for
  every build without the feature.

## Still open

1. **The exact decode API** and orientation handling, settled in the
   implementation PR by reading the vendored source (the same method as
   every crate so far).
2. **AVIF-only photographs** (no HEIC box) are in scope only as far as
   libheif accepts them; what it refuses is reported like any undecodable
   original.
