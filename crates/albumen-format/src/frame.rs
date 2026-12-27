//! The frame: the fixed wrapper around every item in the log.
//!
//! Layout (`spec/SPEC.md` section 5), all integers little-endian:
//!
//! | Offset | Size  | Field            |
//! | ------ | ----- | ---------------- |
//! | 0      | 4     | frame magic      |
//! | 4      | 1     | type             |
//! | 5      | 1     | flags            |
//! | 6      | 2     | zero             |
//! | 8      | 8     | frame offset     |
//! | 16     | 4     | payload length   |
//! | 20     | 16    | header checksum  |
//! | 36     | len   | payload          |
//! | 36+len | 32    | payload checksum |

use crate::constants::{
    payload_cap, FRAME_HEADER_SIZE, FRAME_LENGTH_FIELD, FRAME_MAGIC, FRAME_OFFSET_FIELD,
    HEADER_CHECKSUM_SIZE, PAYLOAD_CHECKSUM_SIZE,
};
use crate::error::FormatError;

/// Everything a frame header says, once validated at a position.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FrameHeader {
    /// The type byte. See [`crate::ItemType`] and [`crate::TypeClass`].
    pub item_type: u8,
    /// The flags byte. Zero unless defined for the type.
    pub flags: u8,
    /// The file offset of the frame's first byte.
    pub offset: u64,
    /// The payload length in bytes.
    pub payload_len: u32,
}

/// BLAKE3 of the first 20 header bytes, truncated to 16.
fn header_checksum(header: &[u8]) -> [u8; HEADER_CHECKSUM_SIZE] {
    let digest = blake3::hash(&header[..FRAME_LENGTH_FIELD + 4]);
    let mut checksum = [0u8; HEADER_CHECKSUM_SIZE];
    checksum.copy_from_slice(&digest.as_bytes()[..HEADER_CHECKSUM_SIZE]);
    checksum
}

/// The full BLAKE3 of a payload.
#[must_use]
pub fn payload_checksum(payload: &[u8]) -> [u8; PAYLOAD_CHECKSUM_SIZE] {
    *blake3::hash(payload).as_bytes()
}

/// Builds a frame header: the first 36 bytes of a frame.
///
/// A writer that streams a large payload calls this, then writes the payload
/// and [`payload_checksum`] itself instead of building the whole frame in
/// memory with [`encode_frame`].
#[must_use]
pub fn encode_frame_header(
    item_type: u8,
    flags: u8,
    offset: u64,
    payload_len: u32,
) -> [u8; FRAME_HEADER_SIZE] {
    let mut out = [0u8; FRAME_HEADER_SIZE];
    let header = FrameHeader {
        item_type,
        flags,
        offset,
        payload_len,
    };
    out[..FRAME_LENGTH_FIELD + 4].copy_from_slice(&header.encode_without_checksum());
    let checksum = header_checksum(&out);
    out[FRAME_LENGTH_FIELD + 4..].copy_from_slice(&checksum);
    out
}

/// Builds a complete frame: header, payload, payload checksum.
#[must_use]
pub fn encode_frame(item_type: u8, flags: u8, offset: u64, payload: &[u8]) -> Vec<u8> {
    let payload_len = u32::try_from(payload.len()).expect("payload length fits in u32");
    let mut out = Vec::with_capacity(FRAME_HEADER_SIZE + payload.len() + PAYLOAD_CHECKSUM_SIZE);
    out.extend_from_slice(&encode_frame_header(item_type, flags, offset, payload_len));
    out.extend_from_slice(payload);
    out.extend_from_slice(&payload_checksum(payload));
    out
}

impl FrameHeader {
    /// Serialises the first 20 bytes, without the checksum.
    fn encode_without_checksum(&self) -> [u8; FRAME_LENGTH_FIELD + 4] {
        let mut out = [0u8; FRAME_LENGTH_FIELD + 4];
        out[0..4].copy_from_slice(&FRAME_MAGIC);
        out[4] = self.item_type;
        out[5] = self.flags;
        out[FRAME_OFFSET_FIELD..FRAME_OFFSET_FIELD + 8].copy_from_slice(&self.offset.to_le_bytes());
        out[FRAME_LENGTH_FIELD..FRAME_LENGTH_FIELD + 4]
            .copy_from_slice(&self.payload_len.to_le_bytes());
        out
    }

    /// Validates a frame header read at `actual_offset`.
    ///
    /// Checks, in order: the header checksum, the magic, and that the stored
    /// offset equals `actual_offset`. The type and the length cap are checked
    /// by [`Self::check_type_and_length`], so that a caller can tell an
    /// unknown type from a corrupt one.
    ///
    /// # Errors
    ///
    /// [`FormatError::TooShort`], [`FormatError::BadHeaderChecksum`],
    /// [`FormatError::BadFrameMagic`], or [`FormatError::OffsetMismatch`].
    pub fn decode(bytes: &[u8], actual_offset: u64) -> Result<Self, FormatError> {
        let header: [u8; FRAME_HEADER_SIZE] = bytes
            .get(..FRAME_HEADER_SIZE)
            .ok_or(FormatError::TooShort {
                needed: FRAME_HEADER_SIZE,
                got: bytes.len(),
            })?
            .try_into()
            .expect("slice is exactly FRAME_HEADER_SIZE bytes");

        if header[20..] != header_checksum(&header) {
            return Err(FormatError::BadHeaderChecksum {
                offset: actual_offset,
            });
        }
        if header[0..4] != FRAME_MAGIC {
            return Err(FormatError::BadFrameMagic {
                offset: actual_offset,
            });
        }
        let offset = u64::from_le_bytes(
            header[FRAME_OFFSET_FIELD..FRAME_OFFSET_FIELD + 8]
                .try_into()
                .expect("8 bytes"),
        );
        if offset != actual_offset {
            return Err(FormatError::OffsetMismatch {
                stored: offset,
                actual: actual_offset,
            });
        }
        Ok(Self {
            item_type: header[4],
            flags: header[5],
            offset,
            payload_len: u32::from_le_bytes(
                header[FRAME_LENGTH_FIELD..FRAME_LENGTH_FIELD + 4]
                    .try_into()
                    .expect("4 bytes"),
            ),
        })
    }

    /// Checks that the type is one this reader may handle, and that the
    /// payload length is within the cap for its type. Both are checked before
    /// any payload is read.
    ///
    /// # Errors
    ///
    /// [`FormatError::InvalidType`] for `0x00`,
    /// [`FormatError::UnknownCritical`] for an unknown type with the
    /// must-understand bit, or [`FormatError::PayloadTooLarge`].
    pub fn check_type_and_length(&self) -> Result<(), FormatError> {
        match crate::constants::classify(self.item_type) {
            crate::TypeClass::Invalid => Err(FormatError::InvalidType {
                offset: self.offset,
            }),
            crate::TypeClass::Critical => Err(FormatError::UnknownCritical {
                offset: self.offset,
                item_type: self.item_type,
            }),
            crate::TypeClass::Known(_) | crate::TypeClass::Ancillary => {
                let cap = payload_cap(self.item_type);
                if self.payload_len > cap {
                    Err(FormatError::PayloadTooLarge {
                        offset: self.offset,
                        item_type: self.item_type,
                        len: self.payload_len,
                        cap,
                    })
                } else {
                    Ok(())
                }
            }
        }
    }

    /// Checks a frame's payload checksum.
    ///
    /// # Errors
    ///
    /// [`FormatError::BadPayloadChecksum`] if it does not match.
    pub fn check_payload(
        &self,
        payload: &[u8],
        checksum: &[u8; PAYLOAD_CHECKSUM_SIZE],
    ) -> Result<(), FormatError> {
        if checksum != &payload_checksum(payload) {
            return Err(FormatError::BadPayloadChecksum {
                offset: self.offset,
            });
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::constants::FRAME_OVERHEAD;

    #[test]
    fn encode_decode_round_trip() {
        for item_type in [0x81u8, 0x82, 0x83, 0x01, 0xC0] {
            for payload in [&b""[..], b"albumen", &[0u8, 255, 1, 2]] {
                let frame = encode_frame(item_type, 0, 4096, payload);
                assert_eq!(frame.len(), FRAME_OVERHEAD + payload.len());
                let header = FrameHeader::decode(&frame, 4096).expect("decode");
                assert_eq!(header.item_type, item_type);
                assert_eq!(header.payload_len as usize, payload.len());
                let body = &frame[FRAME_HEADER_SIZE..FRAME_HEADER_SIZE + payload.len()];
                let checksum: [u8; PAYLOAD_CHECKSUM_SIZE] = frame
                    [FRAME_HEADER_SIZE + payload.len()..]
                    .try_into()
                    .expect("32 bytes");
                header.check_payload(body, &checksum).expect("checksum");
            }
        }
    }

    #[test]
    fn encoded_layout_is_stable() {
        let frame = encode_frame(0x81, 0, 0x0102_0304_0506_0708, b"albumen test payload");
        assert_eq!(&frame[0..4], b"MVL\x1a");
        assert_eq!(frame[4], 0x81);
        assert_eq!(frame[5], 0);
        assert_eq!(&frame[6..8], &[0, 0]);
        assert_eq!(&frame[8..16], &0x0102_0304_0506_0708u64.to_le_bytes());
        assert_eq!(&frame[16..20], &20u32.to_le_bytes());
        assert_eq!(
            &frame[20..36],
            &header_checksum(frame[..36].try_into().expect("36"))
        );
        assert_eq!(&frame[36..56], b"albumen test payload");
        assert_eq!(
            &frame[56..88],
            blake3::hash(b"albumen test payload").as_bytes()
        );
        assert_eq!(frame.len(), 88);
    }

    #[test]
    fn checksum_covers_length_and_offset() {
        // A changed length must fail the header checksum, never make the
        // reader jump somewhere wrong.
        let mut frame = encode_frame(0x82, 0, 32, b"0123456789");
        frame[16] = 0xFF;
        assert_eq!(
            FrameHeader::decode(&frame, 32),
            Err(FormatError::BadHeaderChecksum { offset: 32 })
        );

        let mut frame = encode_frame(0x82, 0, 32, b"0123456789");
        frame[9] = 1;
        assert_eq!(
            FrameHeader::decode(&frame, 32),
            Err(FormatError::BadHeaderChecksum { offset: 32 })
        );
    }

    #[test]
    fn a_displaced_frame_is_rejected() {
        // The frame is intact, but it is not where it says it is. This is
        // what rejects frames found inside a nested .mva payload.
        let frame = encode_frame(0x82, 0, 1000, b"payload");
        assert!(FrameHeader::decode(&frame, 1000).is_ok());
        assert_eq!(
            FrameHeader::decode(&frame, 999),
            Err(FormatError::OffsetMismatch {
                stored: 1000,
                actual: 999
            })
        );
        assert_eq!(
            FrameHeader::decode(&frame, 1037),
            Err(FormatError::OffsetMismatch {
                stored: 1000,
                actual: 1037
            })
        );
    }

    #[test]
    fn decode_rejects_bad_input() {
        assert_eq!(
            FrameHeader::decode(&[0u8; 35], 0),
            Err(FormatError::TooShort {
                needed: 36,
                got: 35
            })
        );

        let mut frame = encode_frame(0x81, 0, 32, b"x");
        frame[20] ^= 1;
        assert_eq!(
            FrameHeader::decode(&frame, 32),
            Err(FormatError::BadHeaderChecksum { offset: 32 })
        );

        let mut frame = encode_frame(0x81, 0, 32, b"x");
        frame[0] = b'X';
        // The magic is inside the checksummed bytes, so the checksum fails first.
        assert_eq!(
            FrameHeader::decode(&frame, 32),
            Err(FormatError::BadHeaderChecksum { offset: 32 })
        );
    }

    #[test]
    fn type_and_length_rules() {
        let header = |item_type: u8, payload_len: u32| FrameHeader {
            item_type,
            flags: 0,
            offset: 32,
            payload_len,
        };
        for known in [0x81u8, 0x82, 0x83, 0x84, 0x01, 0x7F] {
            header(known, 0).check_type_and_length().expect("allowed");
        }
        assert_eq!(
            header(0x00, 0).check_type_and_length(),
            Err(FormatError::InvalidType { offset: 32 })
        );
        for critical in [0x85u8, 0xC0, 0xFF] {
            assert_eq!(
                header(critical, 0).check_type_and_length(),
                Err(FormatError::UnknownCritical {
                    offset: 32,
                    item_type: critical
                })
            );
        }
        assert_eq!(
            header(0x82, 8 * 1024 + 1).check_type_and_length(),
            Err(FormatError::PayloadTooLarge {
                offset: 32,
                item_type: 0x82,
                len: 8 * 1024 + 1,
                cap: 8 * 1024,
            })
        );
        // The cap is a maximum. A commit record's exact length is enforced
        // when the record itself is parsed.
        header(0x83, 63)
            .check_type_and_length()
            .expect("within the cap");
        header(0x83, 64)
            .check_type_and_length()
            .expect("within the cap");
        assert_eq!(
            header(0x83, 65).check_type_and_length(),
            Err(FormatError::PayloadTooLarge {
                offset: 32,
                item_type: 0x83,
                len: 65,
                cap: 64,
            })
        );
        header(0x84, 8 * 1024)
            .check_type_and_length()
            .expect("within the cap");
        assert_eq!(
            header(0x84, 8 * 1024 + 1).check_type_and_length(),
            Err(FormatError::PayloadTooLarge {
                offset: 32,
                item_type: 0x84,
                len: 8 * 1024 + 1,
                cap: 8 * 1024,
            })
        );
    }

    #[test]
    fn payload_checksum_is_checked() {
        let header = FrameHeader::decode(&encode_frame(0x81, 0, 32, b"abc"), 32).expect("decode");
        let good = payload_checksum(b"abc");
        header.check_payload(b"abc", &good).expect("match");
        assert_eq!(
            header.check_payload(b"abd", &good),
            Err(FormatError::BadPayloadChecksum { offset: 32 })
        );
    }
}
