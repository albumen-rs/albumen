//! File-level constants for the `.mva` format.
//!
//! This is the only place where the file extension, the magic bytes, and the
//! size caps are defined. If any of them ever changes, change it here and
//! nowhere else. `spec/SPEC.md` section 3 is the normative list.

/// File extension used by Albumen packs, without the leading dot.
pub const EXTENSION: &str = "mva";

/// Magic at the start of every `.mva` file.
pub const MAGIC: [u8; 8] = *b"MVA\x1aPACK";

/// Magic at the start of every frame in the log.
///
/// `MVL` (the log), a byte that cannot appear in plain text (`0x1a`, the same
/// trick PNG uses).
pub const FRAME_MAGIC: [u8; 4] = *b"MVL\x1a";

/// Version of the on-disk format written by this crate.
///
/// 0.x versions make no promise of compatibility in either direction.
pub const FORMAT_VERSION: u32 = 0;

/// Size of the file header, at offset 0 of every pack.
pub const FILE_HEADER_SIZE: usize = 32;

/// Size of a frame header, before its payload.
pub const FRAME_HEADER_SIZE: usize = 36;

/// Size of a frame header's checksum (a truncated BLAKE3).
pub const HEADER_CHECKSUM_SIZE: usize = 16;

/// Size of a frame payload's checksum (a full BLAKE3).
pub const PAYLOAD_CHECKSUM_SIZE: usize = 32;

/// Everything a frame adds around its payload.
pub const FRAME_OVERHEAD: usize = FRAME_HEADER_SIZE + PAYLOAD_CHECKSUM_SIZE;

/// Byte offset of the frame offset field inside a frame header.
pub const FRAME_OFFSET_FIELD: usize = 8;

/// Byte offset of the payload length field inside a frame header.
pub const FRAME_LENGTH_FIELD: usize = 16;

/// Longest name an entry may hold, in bytes, in any encoding.
pub const MAX_NAME_LEN: usize = 4096;

/// Longest codec parameter block a block may hold.
pub const MAX_CODEC_PARAMS_LEN: usize = 255;

/// Longest single optional field in an entry.
pub const MAX_OPTIONAL_FIELD_LEN: usize = 1024;

/// Longest payload of an entry frame.
pub const MAX_ENTRY_PAYLOAD_LEN: u32 = 8 * 1024;

/// Exact payload length of a commit record frame.
pub const COMMIT_RECORD_PAYLOAD_LEN: usize = 64;

/// Longest payload of a user-data record frame.
pub const MAX_USER_RECORD_LEN: u32 = 8 * 1024;

/// Longest text field (a tag, a caption, an album name) in a user-data
/// record, in bytes.
pub const MAX_USER_TEXT_LEN: usize = 4096;

/// Longest payload of a block frame. The payload length is a `u32`.
pub const MAX_BLOCK_PAYLOAD_LEN: u32 = u32::MAX;

/// Most pending entry payload bytes one commit may hold.
pub const MAX_PENDING_ENTRIES_BYTES: usize = 1024 * 1024;

/// Most committed entries one pack may hold.
pub const MAX_COMMITTED_ENTRIES: usize = 65_536;

/// Longest thumbnail image one record of a `<pack>.thumbs` sidecar may
/// hold (SPEC 8).
pub const MAX_THUMBNAIL_LEN: u32 = 256 * 1024;

/// The high bit of a frame type: "must understand".
pub const MUST_UNDERSTAND_BIT: u8 = 0x80;

/// The frame types this version defines.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum ItemType {
    /// One original file, encoded by a codec.
    Block = 0x81,
    /// The description of one original.
    Entry = 0x82,
    /// The frame that makes a commit durable.
    CommitRecord = 0x83,
    /// One change to the user's work. Only a journal holds these.
    UserData = 0x84,
}

impl ItemType {
    /// The numeric type byte stored in a frame header.
    #[must_use]
    pub const fn to_u8(self) -> u8 {
        self as u8
    }

    /// Converts a type byte into a known type.
    #[must_use]
    pub const fn from_u8(byte: u8) -> Option<Self> {
        match byte {
            0x81 => Some(Self::Block),
            0x82 => Some(Self::Entry),
            0x83 => Some(Self::CommitRecord),
            0x84 => Some(Self::UserData),
            _ => None,
        }
    }

    /// The largest payload a frame of this type may hold.
    #[must_use]
    pub const fn payload_cap(self) -> u32 {
        match self {
            Self::Block => MAX_BLOCK_PAYLOAD_LEN,
            Self::Entry => MAX_ENTRY_PAYLOAD_LEN,
            Self::CommitRecord => COMMIT_RECORD_PAYLOAD_LEN as u32,
            Self::UserData => MAX_USER_RECORD_LEN,
        }
    }
}

/// How a reader must treat a frame type.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TypeClass {
    /// A type this version defines.
    Known(ItemType),
    /// Not defined here, without the must-understand bit. Skip it.
    Ancillary,
    /// Not defined here, with the must-understand bit. Refuse the pack.
    Critical,
    /// `0x00`. Always invalid.
    Invalid,
}

/// Classifies a frame type byte.
#[must_use]
pub const fn classify(item_type: u8) -> TypeClass {
    if let Some(known) = ItemType::from_u8(item_type) {
        return TypeClass::Known(known);
    }
    if item_type == 0 {
        TypeClass::Invalid
    } else if item_type & MUST_UNDERSTAND_BIT != 0 {
        TypeClass::Critical
    } else {
        TypeClass::Ancillary
    }
}

/// Largest payload a frame of any type may hold. For undefined types this is
/// the block cap, so that every length has a bound before anything is read.
#[must_use]
pub const fn payload_cap(item_type: u8) -> u32 {
    match ItemType::from_u8(item_type) {
        Some(known) => known.payload_cap(),
        None => MAX_BLOCK_PAYLOAD_LEN,
    }
}
