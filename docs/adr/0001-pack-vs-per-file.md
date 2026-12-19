# ADR 0001: Multi-photo packs instead of one file per photo

- **Status:** Proposed
- **Date:** 2026-12-19

## Context

Albumen must choose how a set of photographs is laid out on disk. Every
option must preserve the non-negotiable property: decoding reconstructs the
original file bit-for-bit. The choice affects scan speed, how much space
duplicates take, how much damage a single corruption causes, and how well the
result works on cloud-sync folders and small files.

Two layouts were considered:

- **A. Multi-photo pack.** Many photographs are stored in one `.mva` file,
  targeting 64–256 MB per pack. Each photo is a self-describing, checksummed
  block inside the pack.
- **B. One file per photo.** Each photograph becomes its own `.mva` file,
  however small.

## Decision

Use **A: multi-photo packs**, each targeting 64–256 MB.

## Alternatives and trade-offs

| Concern                  | A. Multi-photo pack (64–256 MB)                                    | B. One file per photo                                             |
| ------------------------ | ------------------------------------------------------------------ | ----------------------------------------------------------------- |
| Scan speed               | Fast: one file open per hundreds of photos; index read in one pass | Slow for large libraries: tens of thousands of opens and headers    |
| Dedupe                   | Easy: identical photos stored once, referenced by many entries     | Possible, but identical files still cost one inode each            |
| Small-file overhead      | None for individual photos                                         | Filesystem block and inode overhead per photo, significant for small files |
| Cloud sync and versioning| One changed pack re-syncs up to 256 MB                             | Only the changed file syncs                                       |
| Corruption blast radius  | A damaged pack can affect many photos at once                      | Damage is limited to one photo                                    |
| Append behaviour         | Packs are append-only and grow toward the target size              | Files are written once and never touched                          |
| Partial recovery         | Needs a scan for block magic to find intact blocks                 | Trivially per file                                                |
| Atomicity of a write     | Needs a commit protocol for the pack footer                        | Rename of one file is atomic                                       |

The blast-radius row is the real cost of option A and is the reason the
layout is designed around it: every block carries its own magic, length, and
BLAKE3 checksum, the index exists twice (footer and redundant index), and the
recovery procedure scans for block magic. A corrupted block should cost one
photograph, not the pack.

## Consequences

- A pack writer needs a commit protocol and a target-size policy for rolling
  over into a new pack.
- The recovery scan is part of the format, not a repair tool afterthought,
  and needs its own conformance tests.
- Small libraries live in one pack; libraries of any size get roughly one
  pack per 64–256 MB of stored data.
- The target size range is a tuning parameter. Benchmarks from `bench/` are
  expected to narrow it. Changing the target does not change the format.
- If blast radius proves unacceptable in practice, this decision should be
  revisited before the format reaches 1.0, while change is still cheap.
