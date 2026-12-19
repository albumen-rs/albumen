//! File-level constants for the `.mva` format.
//!
//! This is the only place where the file extension and the magic bytes are
//! defined. If either ever changes, change it here and nowhere else.

/// File extension used by Albumen packs, without the leading dot.
pub const EXTENSION: &str = "mva";

/// Magic bytes that start every `.mva` file and every block.
///
/// `MVA`, a byte that cannot appear in plain text (`0x1a`, the same trick PNG
/// uses), then `PACK`. Shared by the file header and each block so that the
/// recovery scan (see `spec/SPEC.md`) can look for one pattern only.
pub const MAGIC: [u8; 8] = *b"MVA\x1aPACK";

/// Version of the on-disk format written by this crate.
///
/// 0.x versions make no promise of compatibility in either direction.
pub const FORMAT_VERSION: u32 = 0;
