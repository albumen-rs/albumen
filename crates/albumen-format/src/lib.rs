//! On-disk layout of the `.mva` archive format.
//!
//! This crate defines only the container: file-level constants, the frame
//! that wraps every item, the block, entry, and commit record payloads, and
//! a pure in-memory replay of a pack's log. It contains no codecs and no
//! file I/O. `spec/SPEC.md` is the specification this crate follows, and
//! `docs/adr/0002-file-layout.md` explains the design.
//!
//! Experimental, 0.x, no stability guarantee.

#![forbid(unsafe_code)]
#![warn(missing_docs)]

pub mod block;
pub mod commit;
pub mod constants;
pub mod entry;
pub mod error;
pub mod file_header;
pub mod frame;
pub mod log;
pub mod thumbs;
pub mod user_data;

pub use block::Block;
pub use commit::{CommitRecord, COMMIT_FLAG_SEALED};
pub use constants::{
    classify, payload_cap, ItemType, TypeClass, COMMIT_RECORD_PAYLOAD_LEN, EXTENSION,
    FILE_HEADER_SIZE, FORMAT_VERSION, FRAME_HEADER_SIZE, FRAME_MAGIC, FRAME_OVERHEAD, MAGIC,
    MAX_BLOCK_PAYLOAD_LEN, MAX_CODEC_PARAMS_LEN, MAX_COMMITTED_ENTRIES, MAX_ENTRY_PAYLOAD_LEN,
    MAX_NAME_LEN, MAX_PENDING_ENTRIES_BYTES, MAX_THUMBNAIL_LEN, MAX_USER_RECORD_LEN,
    MAX_USER_TEXT_LEN, MUST_UNDERSTAND_BIT,
};
pub use entry::{validate_name, Entry, NameEncoding, OptionalField};
pub use error::FormatError;
pub use file_header::{FileHeader, FILE_HEADER_FLAG_JOURNAL, FILE_HEADER_FLAG_OPTIONAL_INDEX};
pub use frame::{encode_frame, encode_frame_header, FrameHeader};
pub use log::{frame_length, replay, LogWalk, Replay};
pub use thumbs::{
    decode_thumbnail_record, encode_thumbnail_record, is_thumbs_header, ThumbnailRecord,
    THUMBS_HEADER, THUMBS_HEADER_LEN, THUMBS_MAGIC, THUMBS_RECORD_OVERHEAD, THUMBS_VERSION,
};
pub use user_data::{Action, Kind, Subject, UserRecord};

/// Identifier of the codec used to encode a block's payload.
///
/// # Registry
///
/// | ID(s)       | Meaning                                             |
/// | ----------- | --------------------------------------------------- |
/// | `0`         | `Stored`: payload is the original bytes, unchanged  |
/// | `1`         | `Zstd`: generic lossless compression                |
/// | `2`         | `Lepton`: JPEG-specific lossless recompression      |
/// | `3`–`127`   | Reserved for future registered codecs               |
/// | `128`–`253` | Experimental or private use; never written by official tools |
/// | `254`–`255` | Reserved; always invalid                           |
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
    /// The numeric ID stored in a block and its entry.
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

#[cfg(test)]
mod tests {
    use super::constants::*;
    use super::*;

    #[test]
    fn codec_id_registry() {
        assert_eq!(CodecId::from_u8(0), Some(CodecId::Stored));
        assert_eq!(CodecId::from_u8(2), Some(CodecId::Lepton));
        for id in [3u8, 127, 128, 253, 254, 255] {
            assert_eq!(CodecId::from_u8(id), None);
        }
        for codec in [CodecId::Stored, CodecId::Zstd, CodecId::Lepton] {
            assert_eq!(CodecId::from_u8(codec.to_u8()), Some(codec));
        }
    }

    #[test]
    fn type_classification() {
        assert_eq!(classify(0x81), TypeClass::Known(ItemType::Block));
        assert_eq!(classify(0x82), TypeClass::Known(ItemType::Entry));
        assert_eq!(classify(0x83), TypeClass::Known(ItemType::CommitRecord));
        assert_eq!(classify(0x00), TypeClass::Invalid);
        assert_eq!(classify(0x01), TypeClass::Ancillary);
        assert_eq!(classify(0x3F), TypeClass::Ancillary);
        assert_eq!(classify(0x40), TypeClass::Ancillary);
        assert_eq!(classify(0x7F), TypeClass::Ancillary);
        assert_eq!(classify(0x84), TypeClass::Known(ItemType::UserData));
        assert_eq!(classify(0x85), TypeClass::Critical);
        assert_eq!(classify(0xBF), TypeClass::Critical);
        assert_eq!(classify(0xC0), TypeClass::Critical);
        assert_eq!(classify(0xFF), TypeClass::Critical);
    }

    #[test]
    fn every_type_has_a_payload_cap() {
        for byte in 0u8..=255 {
            let cap = payload_cap(byte);
            assert!(cap > 0);
        }
        assert_eq!(payload_cap(0x82), MAX_ENTRY_PAYLOAD_LEN);
        assert_eq!(
            payload_cap(0x83),
            u32::try_from(COMMIT_RECORD_PAYLOAD_LEN).expect("fits")
        );
        assert_eq!(payload_cap(0x01), MAX_BLOCK_PAYLOAD_LEN);
    }

    #[test]
    fn frame_offsets_match_the_spec() {
        assert_eq!(FRAME_OFFSET_FIELD, 8);
        assert_eq!(FRAME_LENGTH_FIELD, 16);
        assert_eq!(
            FRAME_HEADER_SIZE,
            FRAME_LENGTH_FIELD + 4 + HEADER_CHECKSUM_SIZE
        );
        assert_eq!(FRAME_OVERHEAD, 68);
        assert_eq!(FILE_HEADER_SIZE, 32);
    }
}
