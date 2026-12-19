//! Block header: the fixed-size prefix of every block.

use crate::{CodecId, MAGIC};

/// Size of an encoded [`BlockHeader`] in bytes.
pub const BLOCK_HEADER_SIZE: usize = 8 + 1 + 8 + 32;

/// Errors returned when decoding a block header.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum HeaderError {
    /// The slice is shorter than [`BLOCK_HEADER_SIZE`].
    #[error("block header needs {BLOCK_HEADER_SIZE} bytes, got {0}")]
    TooShort(usize),
    /// The leading bytes are not the magic.
    #[error("not a block: bad magic")]
    BadMagic,
    /// The codec ID is not in the registry.
    #[error("unknown codec ID {0:#04x}")]
    UnknownCodec(u8),
}

/// Header of a single block.
///
/// Encoded layout, 49 bytes, all integers little-endian:
///
/// | Offset | Size | Field      |
/// | ------ | ---- | ---------- |
/// | 0      | 8    | magic       |
/// | 8      | 1    | codec ID    |
/// | 9      | 8    | length      |
/// | 17     | 32   | checksum    |
///
/// `length` is the size of the payload that follows the header, in bytes.
/// `checksum` is the BLAKE3 hash of that payload.
///
/// TODO: the checksum currently covers the payload only. Decide whether it
/// should also cover the header fields before the format leaves 0.x.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BlockHeader {
    /// Always [`MAGIC`].
    pub magic: [u8; 8],
    /// Codec used for the payload.
    pub codec: CodecId,
    /// Payload size in bytes.
    pub length: u64,
    /// BLAKE3 hash of the payload.
    pub checksum: [u8; 32],
}

impl BlockHeader {
    /// Builds a header for a payload, computing its BLAKE3 checksum.
    #[must_use]
    pub fn for_payload(codec: CodecId, payload: &[u8]) -> Self {
        Self {
            magic: MAGIC,
            codec,
            length: payload.len() as u64,
            checksum: *blake3::hash(payload).as_bytes(),
        }
    }

    /// Serialises the header.
    #[must_use]
    pub fn encode(&self) -> [u8; BLOCK_HEADER_SIZE] {
        let mut out = [0u8; BLOCK_HEADER_SIZE];
        out[0..8].copy_from_slice(&self.magic);
        out[8] = self.codec.to_u8();
        out[9..17].copy_from_slice(&self.length.to_le_bytes());
        out[17..49].copy_from_slice(&self.checksum);
        out
    }

    /// Parses a header from exactly [`BLOCK_HEADER_SIZE`] leading bytes.
    ///
    /// # Errors
    ///
    /// Returns [`HeaderError::TooShort`] if `bytes` is too short,
    /// [`HeaderError::BadMagic`] if it does not start with [`MAGIC`], and
    /// [`HeaderError::UnknownCodec`] if the codec ID is not registered.
    pub fn decode(bytes: &[u8]) -> Result<Self, HeaderError> {
        if bytes.len() < BLOCK_HEADER_SIZE {
            return Err(HeaderError::TooShort(bytes.len()));
        }
        if bytes[0..8] != MAGIC {
            return Err(HeaderError::BadMagic);
        }
        let codec = CodecId::from_u8(bytes[8]).ok_or(HeaderError::UnknownCodec(bytes[8]))?;
        let mut magic = [0u8; 8];
        let mut checksum = [0u8; 32];
        magic.copy_from_slice(&bytes[0..8]);
        checksum.copy_from_slice(&bytes[17..49]);
        Ok(Self {
            magic,
            codec,
            length: u64::from_le_bytes(bytes[9..17].try_into().expect("8 bytes")),
            checksum,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(codec: CodecId, payload: &[u8]) -> BlockHeader {
        BlockHeader::for_payload(codec, payload)
    }

    #[test]
    fn encode_decode_round_trip() {
        for codec in [CodecId::Stored, CodecId::Zstd, CodecId::Lepton] {
            let header = sample(codec, b"albumen test payload");
            assert_eq!(BlockHeader::decode(&header.encode()), Ok(header));
        }
    }

    #[test]
    fn encode_decode_round_trip_with_empty_and_large_payloads() {
        let empty = sample(CodecId::Stored, b"");
        assert_eq!(BlockHeader::decode(&empty.encode()), Ok(empty));

        // Only the length matters here; skip hashing a multi-gigabyte buffer.
        let big = BlockHeader {
            magic: MAGIC,
            codec: CodecId::Zstd,
            length: u64::MAX,
            checksum: [0xab; 32],
        };
        assert_eq!(BlockHeader::decode(&big.encode()), Ok(big));
    }

    #[test]
    fn encoded_layout_is_stable() {
        let header = sample(CodecId::Zstd, b"albumen test payload");
        let bytes = header.encode();
        assert_eq!(bytes.len(), BLOCK_HEADER_SIZE);
        assert_eq!(&bytes[0..8], b"MVA\x1aPACK");
        assert_eq!(bytes[8], 1);
        assert_eq!(&bytes[9..17], &20u64.to_le_bytes());
        assert_eq!(
            &bytes[17..49],
            blake3::hash(b"albumen test payload").as_bytes()
        );
    }

    #[test]
    fn checksum_binds_the_payload() {
        assert_ne!(
            sample(CodecId::Stored, b"a").checksum,
            sample(CodecId::Stored, b"b").checksum
        );
    }

    #[test]
    fn decode_rejects_bad_input() {
        assert_eq!(
            BlockHeader::decode(&[0u8; 48]),
            Err(HeaderError::TooShort(48))
        );

        let mut bytes = sample(CodecId::Stored, b"x").encode();
        bytes[0] = b'X';
        assert_eq!(BlockHeader::decode(&bytes), Err(HeaderError::BadMagic));

        for id in [3u8, 0x7f, 0x80, 0xfd, 0xfe, 0xff] {
            let mut bytes = sample(CodecId::Stored, b"x").encode();
            bytes[8] = id;
            assert_eq!(
                BlockHeader::decode(&bytes),
                Err(HeaderError::UnknownCodec(id))
            );
        }
    }

    #[test]
    fn decode_ignores_trailing_bytes() {
        let header = sample(CodecId::Lepton, b"x");
        let mut bytes = header.encode().to_vec();
        bytes.extend_from_slice(b"payload follows");
        assert_eq!(BlockHeader::decode(&bytes), Ok(header));
    }
}
