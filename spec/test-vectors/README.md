# Test vectors

Empty on purpose. No vector exists until the format has a byte layout stable
enough to freeze one.

Each future vector is a small `.mva` file plus a sidecar `<name>.txt` holding:

- the format version it was written with,
- the BLAKE3 hash of every original file it contains,
- the expected byte size of every original file,
- the expected outcome (`ok`, or the exact error class).

Rules:

- Only synthetic images, or photos from `albumen-corpus` with GPS and personal
  metadata stripped. Never a real photograph that was not made for this
  purpose.
- Vectors are never regenerated to match a changed implementation. If the
  format changes, add a new vector and record in `SPEC.md` which versions can
  read which vectors.
- Every vector is covered by the conformance test described in `SPEC.md`.
