//! On-disk layout of the `.mva` archive format.
//!
//! This crate defines only the container: file-level constants, the codec ID
//! registry, and the block header. It contains no codecs and no compression
//! logic. See `spec/SPEC.md` for the specification this crate follows.
//!
//! Experimental, 0.x, no stability guarantee.

#![forbid(unsafe_code)]
#![warn(missing_docs)]

pub mod block;
pub mod constants;

pub use block::{BlockHeader, HeaderError, BLOCK_HEADER_SIZE};
pub use constants::{EXTENSION, FORMAT_VERSION, MAGIC};

/// Identifier of the codec used to encode a block's payload.
///
/// # Registry
///
/// | ID(s)       | Meaning                                             |
/// | ----------- | --------------------------------------------------- |
/// | `0`         | `Stored`: payload is the original bytes, unchanged  |
/// | `1`         | `Zstd`: generic lossless compression                |
/// | `2`         | `Lepton`: JPEG-specific lossless recompression      |
/// | `3`–`0x7F`  | Reserved for future registered codecs               |
/// | `0x80`–`0xFD` | Experimental or private use; never written by official tools |
/// | `0xFE`–`0xFF`| Reserved; always invalid                           |
///
/// A decoder that meets an unknown ID must report an error and must never
/// guess at the payload's meaning.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum CodecId {
    /// Payload is the original bytes, unchanged.
    Stored = 0,
    /// Generic lossless compression (Zstandard).
    Zstd = 1,
    /// JPEG-specific lossless recompression.
    Lepton = 2,
}

impl CodecId {
    /// The numeric ID stored in a block header.
    #[must_use]
    pub const fn to_u8(self) -> u8 {
        self as u8
    }

    /// Converts a numeric ID into a known codec.
    ///
    /// Returns `None` for every ID outside the registry, including the
    /// reserved ranges.
    #[must_use]
    pub const fn from_u8(id: u8) -> Option<Self> {
        match id {
            0 => Some(Self::Stored),
            1 => Some(Self::Zstd),
            2 => Some(Self::Lepton),
            _ => None,
        }
    }
}

impl core::fmt::Display for CodecId {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(match self {
            Self::Stored => "stored",
            Self::Zstd => "zstd",
            Self::Lepton => "lepton",
        })
    }
}
