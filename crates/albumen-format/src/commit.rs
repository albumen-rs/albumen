//! The commit record payload: the frame that makes a commit durable.
//!
//! | Size | Field            |
//! | ---- | ---------------- |
//! | 8    | commit sequence  |
//! | 8    | first entry offset |
//! | 4    | entry count      |
//! | 2    | flags            |
//! | 32   | commit checksum  |
//! | 10   | zero             |

use crate::constants::COMMIT_RECORD_PAYLOAD_LEN;
use crate::error::FormatError;

/// Commit flag bit 0: the pack is sealed. No writer may append after this
/// commit record.
pub const COMMIT_FLAG_SEALED: u16 = 1 << 0;

/// The payload of a commit record frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CommitRecord {
    /// Starts at 1 and increases by exactly 1 per commit.
    pub sequence: u64,
    /// File offset of the first entry frame of this commit. Zero for a
    /// commit with no entries; readers do not check it then.
    pub first_entry_offset: u64,
    /// Number of entry frames in this commit.
    pub entry_count: u32,
    /// Only bit 0 is defined: [`COMMIT_FLAG_SEALED`].
    pub flags: u16,
    /// BLAKE3 of every byte from the end of the previous commit record frame
    /// up to the start of this one.
    pub commit_checksum: [u8; 32],
}

impl CommitRecord {
    /// Serialises the record. Its payload is always exactly 64 bytes.
    #[must_use]
    pub fn encode(&self) -> [u8; COMMIT_RECORD_PAYLOAD_LEN] {
        let mut out = [0u8; COMMIT_RECORD_PAYLOAD_LEN];
        out[0..8].copy_from_slice(&self.sequence.to_le_bytes());
        out[8..16].copy_from_slice(&self.first_entry_offset.to_le_bytes());
        out[16..20].copy_from_slice(&self.entry_count.to_le_bytes());
        out[20..22].copy_from_slice(&self.flags.to_le_bytes());
        out[22..54].copy_from_slice(&self.commit_checksum);
        out
    }

    /// Parses a validated commit record payload. It must be exactly 64 bytes.
    ///
    /// # Errors
    ///
    /// [`FormatError::InvalidCommitRecord`] if the size is wrong or an
    /// undefined flag bit is set.
    pub fn decode(payload: &[u8]) -> Result<Self, FormatError> {
        decode(payload, 0)
    }

    /// Parses a validated commit record payload, reporting any problem at
    /// `offset`.
    pub(crate) fn decode_at(payload: &[u8], offset: u64) -> Result<Self, FormatError> {
        decode(payload, offset)
    }
}

fn decode(payload: &[u8], offset: u64) -> Result<CommitRecord, FormatError> {
    let invalid = |reason: &'static str| FormatError::InvalidCommitRecord { offset, reason };
    let bytes: [u8; COMMIT_RECORD_PAYLOAD_LEN] = payload
        .get(..COMMIT_RECORD_PAYLOAD_LEN)
        .filter(|_| payload.len() == COMMIT_RECORD_PAYLOAD_LEN)
        .ok_or_else(|| invalid("payload is not exactly 64 bytes"))?
        .try_into()
        .expect("slice is exactly COMMIT_RECORD_PAYLOAD_LEN bytes");
    let flags = u16::from_le_bytes([bytes[20], bytes[21]]);
    if flags & !COMMIT_FLAG_SEALED != 0 {
        return Err(invalid("undefined flag bits are set"));
    }
    if bytes[54..] != [0u8; 10] {
        return Err(invalid("reserved bytes are not zero"));
    }
    Ok(CommitRecord {
        sequence: u64::from_le_bytes(bytes[0..8].try_into().expect("8")),
        first_entry_offset: u64::from_le_bytes(bytes[8..16].try_into().expect("8")),
        entry_count: u32::from_le_bytes(bytes[16..20].try_into().expect("4")),
        flags,
        commit_checksum: bytes[22..54].try_into().expect("32"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> CommitRecord {
        CommitRecord {
            sequence: 7,
            first_entry_offset: 200,
            entry_count: 3,
            flags: 0,
            commit_checksum: *blake3::hash(b"frames").as_bytes(),
        }
    }

    #[test]
    fn encode_decode_round_trip() {
        for flags in [0u16, COMMIT_FLAG_SEALED] {
            let record = CommitRecord { flags, ..sample() };
            assert_eq!(record.encode().len(), 64);
            assert_eq!(CommitRecord::decode(&record.encode()), Ok(record));
        }
    }

    #[test]
    fn encoded_layout_is_stable() {
        let bytes = sample().encode();
        assert_eq!(&bytes[0..8], &7u64.to_le_bytes());
        assert_eq!(&bytes[8..16], &200u64.to_le_bytes());
        assert_eq!(&bytes[16..20], &3u32.to_le_bytes());
        assert_eq!(&bytes[20..22], &[0, 0]);
        assert_eq!(&bytes[22..54], blake3::hash(b"frames").as_bytes());
        assert_eq!(&bytes[54..], &[0u8; 10]);
    }

    #[test]
    fn decode_rejects_wrong_size_and_bad_bits() {
        let bytes = sample().encode();
        for cut in 0..bytes.len() {
            assert!(CommitRecord::decode(&bytes[..cut]).is_err());
        }
        let mut longer = bytes.to_vec();
        longer.push(0);
        assert!(CommitRecord::decode(&longer).is_err());

        let mut bad = bytes;
        bad[21] = 0x80;
        assert!(CommitRecord::decode(&bad).is_err());
        let mut bad = bytes;
        bad[54] = 1;
        assert!(CommitRecord::decode(&bad).is_err());
    }
}
