//! Errors reported when reading or building `.mva` structures.
//!
//! Every error that concerns a frame carries the file offset of that frame,
//! so that a caller can report where a pack went wrong and resume from there.

/// An error in a `.mva` structure.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum FormatError {
    /// Fewer bytes than the structure needs.
    #[error("need {needed} bytes, got {got}")]
    TooShort {
        /// Bytes the structure needs.
        needed: usize,
        /// Bytes available.
        got: usize,
    },
    /// The file does not start with the file magic.
    #[error("not a .mva file: bad magic")]
    BadMagic,
    /// The file header's size field is not 32.
    #[error("file header size is {0}, expected 32")]
    BadHeaderSize(u16),
    /// The format version is not one this reader knows.
    #[error("unsupported format version {0}")]
    UnsupportedVersion(u32),
    /// The file header sets a reader-affecting flag.
    #[error("file header needs features this reader does not know (flags {0:#06x})")]
    ReaderAffectingFlags(u16),
    /// A frame header does not match its checksum.
    #[error("frame header checksum mismatch at offset {offset}")]
    BadHeaderChecksum {
        /// File offset of the frame.
        offset: u64,
    },
    /// A frame does not start with the frame magic.
    #[error("bad frame magic at offset {offset}")]
    BadFrameMagic {
        /// File offset of the frame.
        offset: u64,
    },
    /// A frame's stored offset is not the offset it was read at.
    #[error("frame at offset {actual} claims to be at offset {stored}")]
    OffsetMismatch {
        /// Offset written in the frame header.
        stored: u64,
        /// Offset the frame was actually read at.
        actual: u64,
    },
    /// The type byte is `0x00`.
    #[error("invalid frame type 0x00 at offset {offset}")]
    InvalidType {
        /// File offset of the frame.
        offset: u64,
    },
    /// A frame of a type this reader does not know, with the
    /// must-understand bit set.
    #[error("unknown critical frame type {item_type:#04x} at offset {offset}")]
    UnknownCritical {
        /// File offset of the frame.
        offset: u64,
        /// The type byte.
        item_type: u8,
    },
    /// A frame's payload is longer than its type allows.
    #[error("frame type {item_type:#04x} at offset {offset} declares {len} payload bytes, more than the cap of {cap}")]
    PayloadTooLarge {
        /// File offset of the frame.
        offset: u64,
        /// The type byte.
        item_type: u8,
        /// Declared payload length.
        len: u32,
        /// Largest allowed payload for this type.
        cap: u32,
    },
    /// A frame runs past the end of the file.
    #[error("frame at offset {offset} needs {needed} bytes, only {available} are left before the end of the file")]
    TruncatedFrame {
        /// File offset of the frame.
        offset: u64,
        /// Bytes the frame needs beyond its header.
        needed: u64,
        /// Bytes available beyond the header.
        available: u64,
    },
    /// A frame payload does not match its checksum.
    #[error("frame payload checksum mismatch at offset {offset}")]
    BadPayloadChecksum {
        /// File offset of the frame.
        offset: u64,
    },
    /// An entry payload is well-checksummed but does not follow the rules.
    #[error("invalid entry at offset {offset}: {reason}")]
    InvalidEntry {
        /// File offset of the entry frame.
        offset: u64,
        /// What is wrong.
        reason: &'static str,
    },
    /// A commit record is well-checksummed but does not follow the rules.
    #[error("invalid commit record at offset {offset}: {reason}")]
    InvalidCommitRecord {
        /// File offset of the commit record frame.
        offset: u64,
        /// What is wrong.
        reason: &'static str,
    },
    /// A commit record disagrees with the frames it claims to commit.
    #[error("commit record at offset {offset} does not match the frames before it")]
    CommitMismatch {
        /// File offset of the commit record frame.
        offset: u64,
    },
    /// One commit holds more pending entry payload than allowed.
    #[error("commit at offset {offset} holds more pending entry bytes than allowed")]
    PendingLimit {
        /// File offset of the entry that crossed the limit.
        offset: u64,
    },
    /// The pack holds more committed entries than allowed.
    #[error(
        "pack holds more than {} committed entries",
        crate::constants::MAX_COMMITTED_ENTRIES
    )]
    TooManyEntries,
    /// A frame follows the commit record that sealed the pack.
    #[error("frame at offset {offset} follows the commit record that sealed the pack")]
    FramesAfterSeal {
        /// File offset of the offending frame.
        offset: u64,
    },
    /// A stored name is not an acceptable relative path.
    #[error("invalid name: {0}")]
    InvalidPath(&'static str),
    /// A block payload is well-checksummed but does not follow the rules.
    #[error("invalid block at offset {offset}: {reason}")]
    InvalidBlock {
        /// File offset of the block frame.
        offset: u64,
        /// What is wrong.
        reason: &'static str,
    },
    /// A nanoseconds field is outside 0 to 999,999,999.
    #[error("nanoseconds {0} is outside 0 to 999,999,999")]
    InvalidNanoseconds(u32),
    /// An optional field is longer than allowed.
    #[error("optional field of {0} bytes is longer than allowed")]
    OptionalFieldTooLong(usize),
    /// A codec parameter block is longer than allowed.
    #[error("codec params of {0} bytes are longer than allowed")]
    CodecParamsTooLong(usize),
    /// A codec ID is not in the registry.
    #[error("unknown codec ID {0:#04x}")]
    UnknownCodec(u8),
    /// A user-data record is well-checksummed but does not follow the rules
    /// of section 13.
    #[error("invalid user data at offset {offset}: {reason}")]
    InvalidUserData {
        /// File offset of the user-data frame.
        offset: u64,
        /// What is wrong.
        reason: &'static str,
    },
    /// A user-data record in a file that is not marked as the journal.
    #[error("user data at offset {offset} in a file that is not the journal")]
    UserDataOutsideJournal {
        /// File offset of the user-data frame.
        offset: u64,
    },
    /// A block or an entry in the journal, which holds only user data.
    #[error("frame type {item_type:#04x} at offset {offset} is not user data, in a journal")]
    PackItemInJournal {
        /// File offset of the frame.
        offset: u64,
        /// The type byte.
        item_type: u8,
    },
    /// A user-data record's subject is not the one its kind and action take.
    #[error("the subject does not go with a {action} record of kind {kind}")]
    UserSubjectMismatch {
        /// The record's kind.
        kind: crate::Kind,
        /// The record's action.
        action: crate::Action,
    },
    /// Text in a user-data record is longer than allowed.
    #[error("user text of {0} bytes is longer than allowed")]
    UserTextTooLong(usize),
    /// Text in a user-data record holds a NUL byte.
    #[error("user text holds a NUL byte")]
    UserTextHasNul,
    /// An album's ID is 0.
    #[error("an album's ID must not be 0")]
    AlbumIdZero,
    /// A thumbnail record in a sidecar declares an image longer than the cap.
    #[error(
        "a thumbnail record declares {len} image bytes, more than the cap of {}",
        crate::constants::MAX_THUMBNAIL_LEN
    )]
    ThumbnailTooLong {
        /// The declared length.
        len: u32,
    },
    /// A thumbnail record's image does not match its checksum.
    #[error("thumbnail record checksum mismatch")]
    BadThumbnailChecksum,
}

impl FormatError {
    /// The file offset this error is about, when it has one.
    ///
    /// For damage inside the log this is where a recovery scan must start.
    #[must_use]
    pub const fn offset(&self) -> Option<u64> {
        match *self {
            Self::BadHeaderChecksum { offset }
            | Self::BadFrameMagic { offset }
            | Self::InvalidType { offset }
            | Self::UnknownCritical { offset, .. }
            | Self::PayloadTooLarge { offset, .. }
            | Self::TruncatedFrame { offset, .. }
            | Self::BadPayloadChecksum { offset }
            | Self::InvalidEntry { offset, .. }
            | Self::InvalidCommitRecord { offset, .. }
            | Self::CommitMismatch { offset }
            | Self::PendingLimit { offset }
            | Self::FramesAfterSeal { offset }
            | Self::InvalidBlock { offset, .. }
            | Self::InvalidUserData { offset, .. }
            | Self::UserDataOutsideJournal { offset }
            | Self::PackItemInJournal { offset, .. } => Some(offset),
            Self::OffsetMismatch { actual, .. } => Some(actual),
            _ => None,
        }
    }
}
