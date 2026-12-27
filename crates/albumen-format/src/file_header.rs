//! The file header: the 32 bytes at offset 0 of every pack.

use crate::constants::{FILE_HEADER_SIZE, FORMAT_VERSION, MAGIC};
use crate::error::FormatError;

/// Header flag bit 0: the pack has an optional index. Reserved. Writers must
/// not set it in this version.
pub const FILE_HEADER_FLAG_OPTIONAL_INDEX: u16 = 1 << 0;

/// Header flag bit 1: the file is the user-data journal. It holds only
/// user-data records and commit records (`spec/SPEC.md` section 13). A
/// writer of originals must refuse it; the journal writer must require it.
pub const FILE_HEADER_FLAG_JOURNAL: u16 = 1 << 1;

/// Bits 8 to 15: reader-affecting features. A reader must refuse the pack.
const READER_AFFECTING_MASK: u16 = 0xFF00;

/// The file header. It holds no offsets and never changes after creation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FileHeader {
    /// Format version. `0` in this version.
    pub format_version: u32,
    /// Flag bits. See the tables in `spec/SPEC.md` section 4.
    pub flags: u16,
}

impl FileHeader {
    /// A header for a new pack in the current format, with no flags.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            format_version: FORMAT_VERSION,
            flags: 0,
        }
    }

    /// A header for a new journal: the pack's header with the journal flag.
    #[must_use]
    pub const fn journal() -> Self {
        Self {
            format_version: FORMAT_VERSION,
            flags: FILE_HEADER_FLAG_JOURNAL,
        }
    }

    /// Whether the file is the user-data journal.
    #[must_use]
    pub const fn is_journal(&self) -> bool {
        self.flags & FILE_HEADER_FLAG_JOURNAL != 0
    }

    /// Serialises the header.
    #[must_use]
    pub fn encode(&self) -> [u8; FILE_HEADER_SIZE] {
        let mut out = [0u8; FILE_HEADER_SIZE];
        out[0..8].copy_from_slice(&MAGIC);
        out[8..12].copy_from_slice(&self.format_version.to_le_bytes());
        out[12..14].copy_from_slice(
            &u16::try_from(FILE_HEADER_SIZE)
                .expect("header size fits in u16")
                .to_le_bytes(),
        );
        out[14..16].copy_from_slice(&self.flags.to_le_bytes());
        out
    }

    /// Parses a header from the first 32 bytes of a file.
    ///
    /// # Errors
    ///
    /// [`FormatError::TooShort`] if there are fewer than 32 bytes,
    /// [`FormatError::BadMagic`], [`FormatError::BadHeaderSize`], or
    /// [`FormatError::UnsupportedVersion`]. Flags are not judged here: see
    /// [`Self::is_readable`] and [`Self::is_writable`].
    pub fn decode(bytes: &[u8]) -> Result<Self, FormatError> {
        let header: [u8; FILE_HEADER_SIZE] = bytes
            .get(..FILE_HEADER_SIZE)
            .ok_or(FormatError::TooShort {
                needed: FILE_HEADER_SIZE,
                got: bytes.len(),
            })?
            .try_into()
            .expect("slice is exactly FILE_HEADER_SIZE bytes");
        if header[0..8] != MAGIC {
            return Err(FormatError::BadMagic);
        }
        let size = u16::from_le_bytes([header[12], header[13]]);
        if usize::from(size) != FILE_HEADER_SIZE {
            return Err(FormatError::BadHeaderSize(size));
        }
        let format_version = u32::from_le_bytes([header[8], header[9], header[10], header[11]]);
        if format_version != FORMAT_VERSION {
            return Err(FormatError::UnsupportedVersion(format_version));
        }
        Ok(Self {
            format_version,
            flags: u16::from_le_bytes([header[14], header[15]]),
        })
    }

    /// Whether a reader may open the pack: no reader-affecting flag is set.
    #[must_use]
    pub const fn is_readable(&self) -> bool {
        self.flags & READER_AFFECTING_MASK == 0
    }

    /// Whether a writer may append to the pack: no flag at all is set.
    #[must_use]
    pub const fn is_writable(&self) -> bool {
        self.flags == 0
    }
}

impl Default for FileHeader {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encode_decode_round_trip() {
        for flags in [0u16, FILE_HEADER_FLAG_OPTIONAL_INDEX, 0x00FE, 0x8000] {
            let header = FileHeader {
                format_version: FORMAT_VERSION,
                flags,
            };
            assert_eq!(FileHeader::decode(&header.encode()), Ok(header));
        }
    }

    #[test]
    fn encoded_layout_is_stable() {
        let bytes = FileHeader::new().encode();
        assert_eq!(bytes.len(), 32);
        assert_eq!(&bytes[0..8], b"MVA\x1aPACK");
        assert_eq!(&bytes[8..12], &[0, 0, 0, 0]);
        assert_eq!(&bytes[12..14], &[32, 0]);
        assert_eq!(&bytes[14..], &[0; 18]);
    }

    #[test]
    fn decode_rejects_bad_input() {
        assert_eq!(
            FileHeader::decode(&[0u8; 31]),
            Err(FormatError::TooShort {
                needed: 32,
                got: 31
            })
        );
        assert_eq!(
            FileHeader::decode(&[]),
            Err(FormatError::TooShort { needed: 32, got: 0 })
        );

        let mut bytes = FileHeader::new().encode();
        bytes[0] = b'X';
        assert_eq!(FileHeader::decode(&bytes), Err(FormatError::BadMagic));

        let mut bytes = FileHeader::new().encode();
        bytes[12] = 33;
        assert_eq!(
            FileHeader::decode(&bytes),
            Err(FormatError::BadHeaderSize(33))
        );

        let mut bytes = FileHeader::new().encode();
        bytes[8] = 1;
        assert_eq!(
            FileHeader::decode(&bytes),
            Err(FormatError::UnsupportedVersion(1))
        );
    }

    #[test]
    fn decode_ignores_trailing_bytes() {
        let mut bytes = FileHeader::new().encode().to_vec();
        bytes.extend_from_slice(&[0u8; 40]);
        assert_eq!(FileHeader::decode(&bytes), Ok(FileHeader::new()));
    }

    #[test]
    fn flag_rules() {
        let with = |flags| FileHeader {
            format_version: FORMAT_VERSION,
            flags,
        };
        let clean = with(0);
        assert!(clean.is_readable() && clean.is_writable());

        let reader_safe = with(FILE_HEADER_FLAG_OPTIONAL_INDEX | 1 << 7);
        assert!(reader_safe.is_readable());
        assert!(!reader_safe.is_writable());

        let reader_affecting = with(1 << 8);
        assert!(!reader_affecting.is_readable());
        assert!(!reader_affecting.is_writable());
    }
}
