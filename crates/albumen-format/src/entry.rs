//! The entry payload: the description of one original file.
//!
//! | Size  | Field           |
//! | ----- | --------------- |
//! | 8     | block offset    |
//! | 8     | original size   |
//! | 8     | modified time   |
//! | 4     | nanoseconds     |
//! | 1     | name encoding   |
//! | 2+m   | name            |
//! | 32    | original BLAKE3 |
//! | 1     | codec ID        |
//! | rest  | optional fields |

use crate::constants::{MAX_NAME_LEN, MAX_OPTIONAL_FIELD_LEN};
use crate::error::FormatError;
use crate::CodecId;

/// Size of every entry field before the optional fields, not counting the
/// name.
const FIXED_LEN: usize = 8 + 8 + 8 + 4 + 1 + 2 + 32 + 1;

/// Largest valid value of the nanoseconds field.
const MAX_NANOS: u32 = 999_999_999;

/// How the bytes of a name are to be interpreted. A name is never assumed to
/// be UTF-8.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum NameEncoding {
    /// Valid UTF-8.
    Utf8 = 0,
    /// Raw bytes that are not valid UTF-8 (Linux and other Unix).
    Raw = 1,
    /// WTF-8: UTF-8 that may hold unpaired surrogates (Windows).
    Wtf8 = 2,
}

impl NameEncoding {
    /// The byte stored in the entry.
    #[must_use]
    pub const fn to_u8(self) -> u8 {
        self as u8
    }

    /// Converts a stored byte into an encoding.
    #[must_use]
    pub const fn from_u8(byte: u8) -> Option<Self> {
        match byte {
            0 => Some(Self::Utf8),
            1 => Some(Self::Raw),
            2 => Some(Self::Wtf8),
            _ => None,
        }
    }
}

/// One optional field on an entry: `type (u8), length (u16), value`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OptionalField {
    /// The field type. `0` is invalid; `1` is reserved for creation time.
    pub kind: u8,
    /// The field's value.
    pub value: Vec<u8>,
}

/// The payload of an entry frame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    /// File offset of the block's frame (its magic).
    pub block_offset: u64,
    /// Size of the original file in bytes.
    pub original_size: u64,
    /// Modified time: seconds since the Unix epoch.
    pub modified_secs: i64,
    /// Modified time: nanoseconds after the second, 0 to 999,999,999.
    pub modified_nanos: u32,
    /// How `name` is encoded.
    pub name_encoding: NameEncoding,
    /// The original's relative path, as bytes, separated by `/`.
    pub name: Vec<u8>,
    /// BLAKE3 of the original bytes. The proof of a correct decode.
    pub original_blake3: [u8; 32],
    /// Codec of the entry's block. Must equal the block's own codec.
    pub codec: CodecId,
    /// Optional fields, in stored order.
    pub optional: Vec<OptionalField>,
}

/// Checks that a stored name is an acceptable relative path.
///
/// Rules: components are separated by `/`; no component may be empty, `.`,
/// or `..`; no component may start with a drive letter (`C:`); no byte may
/// be NUL. Names are bytes, so nothing here looks at characters.
///
/// # Errors
///
/// [`FormatError::InvalidPath`] naming the broken rule.
pub fn validate_name(name: &[u8]) -> Result<(), FormatError> {
    if name.is_empty() {
        return Err(FormatError::InvalidPath("name is empty"));
    }
    if name.len() > MAX_NAME_LEN {
        return Err(FormatError::InvalidPath("name is longer than 4096 bytes"));
    }
    if name.contains(&0) {
        return Err(FormatError::InvalidPath("name contains a NUL byte"));
    }
    for component in name.split(|b| *b == b'/') {
        if component.is_empty() {
            return Err(FormatError::InvalidPath(
                "empty path component: the path is absolute or has a doubled slash",
            ));
        }
        if component == b"." {
            return Err(FormatError::InvalidPath("path contains a . component"));
        }
        if component == b".." {
            return Err(FormatError::InvalidPath("path contains a .. component"));
        }
        if is_drive_letter(component) {
            return Err(FormatError::InvalidPath("path contains a drive letter"));
        }
    }
    Ok(())
}

/// Whether the component starts with an ASCII letter and a colon.
fn is_drive_letter(component: &[u8]) -> bool {
    matches!(component.first(), Some(b) if b.is_ascii_alphabetic())
        && component.get(1) == Some(&b':')
}

impl Entry {
    /// The encoding to use for a name: UTF-8 when it is valid UTF-8.
    #[must_use]
    pub fn encoding_for(name: &[u8]) -> NameEncoding {
        if std::str::from_utf8(name).is_ok() {
            NameEncoding::Utf8
        } else {
            NameEncoding::Raw
        }
    }

    /// Serialises the entry.
    ///
    /// # Errors
    ///
    /// [`FormatError::InvalidPath`] if the name is not an acceptable relative
    /// path, [`FormatError::InvalidNanoseconds`], or
    /// [`FormatError::OptionalFieldTooLong`].
    pub fn encode(&self) -> Result<Vec<u8>, FormatError> {
        validate_name(&self.name)?;
        if self.modified_nanos > MAX_NANOS {
            return Err(FormatError::InvalidNanoseconds(self.modified_nanos));
        }
        let mut out = Vec::with_capacity(FIXED_LEN + self.name.len() + self.optional.len() * 3);
        out.extend_from_slice(&self.block_offset.to_le_bytes());
        out.extend_from_slice(&self.original_size.to_le_bytes());
        out.extend_from_slice(&self.modified_secs.to_le_bytes());
        out.extend_from_slice(&self.modified_nanos.to_le_bytes());
        out.push(self.name_encoding.to_u8());
        out.extend_from_slice(
            &u16::try_from(self.name.len())
                .expect("name length checked by validate_name")
                .to_le_bytes(),
        );
        out.extend_from_slice(&self.name);
        out.extend_from_slice(&self.original_blake3);
        out.push(self.codec.to_u8());
        for field in &self.optional {
            let len = u16::try_from(field.value.len())
                .map_err(|_| FormatError::OptionalFieldTooLong(field.value.len()))?;
            if field.value.len() > MAX_OPTIONAL_FIELD_LEN {
                return Err(FormatError::OptionalFieldTooLong(field.value.len()));
            }
            out.push(field.kind);
            out.extend_from_slice(&len.to_le_bytes());
            out.extend_from_slice(&field.value);
        }
        Ok(out)
    }

    /// Parses a validated entry payload.
    ///
    /// Every field must fit, the optional fields must end exactly at the end
    /// of the payload, the name must be an acceptable relative path, and the
    /// nanoseconds and codec must be in range.
    ///
    /// # Errors
    ///
    /// [`FormatError::InvalidEntry`] naming what is wrong.
    pub fn decode(payload: &[u8]) -> Result<Self, FormatError> {
        decode(payload, 0)
    }

    /// Parses a validated entry payload, reporting any problem at `offset`.
    pub(crate) fn decode_at(payload: &[u8], offset: u64) -> Result<Self, FormatError> {
        decode(payload, offset)
    }
}

fn decode(payload: &[u8], offset: u64) -> Result<Entry, FormatError> {
    let invalid = |reason: &'static str| FormatError::InvalidEntry { offset, reason };
    // The fields before the name. The name's length is inside them, so the
    // name itself, the hash, and the codec are read after it.
    const PREFIX_LEN: usize = 8 + 8 + 8 + 4 + 1 + 2;
    let prefix: [u8; PREFIX_LEN] = payload
        .get(..PREFIX_LEN)
        .ok_or_else(|| invalid("payload is shorter than the fixed fields"))?
        .try_into()
        .expect("slice is exactly PREFIX_LEN bytes");
    let rest = &payload[PREFIX_LEN..];

    let read_u64 = |from: usize| u64::from_le_bytes(prefix[from..from + 8].try_into().expect("8"));
    let block_offset = read_u64(0);
    let original_size = read_u64(8);
    let modified_secs = i64::from_le_bytes(prefix[16..24].try_into().expect("8"));
    let modified_nanos = u32::from_le_bytes(prefix[24..28].try_into().expect("4"));
    let name_encoding =
        NameEncoding::from_u8(prefix[28]).ok_or_else(|| invalid("unknown name encoding"))?;
    let name_len = usize::from(u16::from_le_bytes([prefix[29], prefix[30]]));
    if name_len > MAX_NAME_LEN {
        return Err(invalid("name is longer than 4096 bytes"));
    }
    let name = rest
        .get(..name_len)
        .ok_or_else(|| invalid("payload ends inside the name"))?
        .to_vec();
    let after_name = &rest[name_len..];
    let digest: [u8; 32] = after_name
        .get(..32)
        .ok_or_else(|| invalid("payload ends inside the original BLAKE3"))?
        .try_into()
        .expect("slice is exactly 32 bytes");
    let (&codec_byte, optional) = after_name
        .get(32..)
        .and_then(|s| s.split_first())
        .ok_or_else(|| invalid("payload ends before the codec ID"))?;
    let codec =
        CodecId::from_u8(codec_byte).ok_or_else(|| invalid("codec ID is not in the registry"))?;

    let mut fields = Vec::new();
    let mut cursor = optional;
    while !cursor.is_empty() {
        let (&kind, after_kind) = cursor
            .split_first()
            .ok_or_else(|| invalid("optional field is cut short"))?;
        let len_bytes: [u8; 2] = after_kind
            .get(..2)
            .ok_or_else(|| invalid("optional field is cut short"))?
            .try_into()
            .expect("slice is exactly 2 bytes");
        let len = usize::from(u16::from_le_bytes(len_bytes));
        if len > MAX_OPTIONAL_FIELD_LEN {
            return Err(invalid("optional field is longer than 1024 bytes"));
        }
        if kind == 0 {
            return Err(invalid("optional field type 0 is invalid"));
        }
        let value = after_kind
            .get(2..2 + len)
            .ok_or_else(|| invalid("optional field runs past the end of the entry"))?
            .to_vec();
        fields.push(OptionalField { kind, value });
        cursor = &after_kind[2 + len..];
    }

    if let Err(FormatError::InvalidPath(text)) = validate_name(&name) {
        return Err(invalid(text));
    }
    if modified_nanos > MAX_NANOS {
        return Err(invalid("nanoseconds are outside 0 to 999,999,999"));
    }

    Ok(Entry {
        block_offset,
        original_size,
        modified_secs,
        modified_nanos,
        name_encoding,
        name,
        original_blake3: digest,
        codec,
        optional: fields,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(name: &[u8]) -> Entry {
        Entry {
            block_offset: 32,
            original_size: 1234,
            modified_secs: 1_700_000_000,
            modified_nanos: 500_000_000,
            name_encoding: Entry::encoding_for(name),
            name: name.to_vec(),
            original_blake3: *blake3::hash(b"original").as_bytes(),
            codec: CodecId::Zstd,
            optional: vec![],
        }
    }

    #[test]
    fn encode_decode_round_trip() {
        for name in [
            &b"IMG_1.jpg"[..],
            b"2019/Trip/IMG 1.jpg",
            b"\xff\xfe/raw name.jpg",
            &[b'a', 0x80, 0x81, b'.', b'j', b'p', b'g'],
            b"\xed\xa0\x80/unpaired surrogate.jpg",
            "2024/Paris/\u{1F600}.jpg".as_bytes(),
        ] {
            let entry = sample(name);
            let encoded = entry.encode().expect("encode");
            assert_eq!(Entry::decode(&encoded), Ok(entry.clone()));
            assert_eq!(entry.name_encoding, Entry::encoding_for(name));
        }
    }

    #[test]
    fn optional_fields_round_trip_and_unknown_types_are_kept() {
        let mut entry = sample(b"a.jpg");
        entry.optional = vec![
            OptionalField {
                kind: 200,
                value: vec![1, 2, 3],
            },
            OptionalField {
                kind: 2,
                value: vec![],
            },
            OptionalField {
                kind: 1,
                value: vec![0x42; MAX_OPTIONAL_FIELD_LEN],
            },
        ];
        let encoded = entry.encode().expect("encode");
        assert_eq!(Entry::decode(&encoded), Ok(entry.clone()));
    }

    #[test]
    fn encoded_layout_is_stable() {
        let entry = sample(b"a.jpg");
        let bytes = entry.encode().expect("encode");
        assert_eq!(bytes.len(), FIXED_LEN + 5);
        assert_eq!(&bytes[0..8], &32u64.to_le_bytes());
        assert_eq!(&bytes[8..16], &1234u64.to_le_bytes());
        assert_eq!(&bytes[24..28], &500_000_000u32.to_le_bytes());
        assert_eq!(bytes[28], 0);
        assert_eq!(&bytes[29..31], &5u16.to_le_bytes());
        assert_eq!(&bytes[31..36], b"a.jpg");
        assert_eq!(&bytes[36..68], blake3::hash(b"original").as_bytes());
        assert_eq!(bytes[68], 1);
    }

    #[test]
    fn path_rules() {
        for good in [
            &b"a.jpg"[..],
            b"2019/Trip/IMG_1.jpg",
            b"dir with spaces/file (1).jpg",
            b"...jpg",
            b"a..b/c..d.jpg",
            b"C/d.jpg",
            b"c.jpg",
        ] {
            validate_name(good).unwrap_or_else(|e| panic!("{good:?} should be accepted: {e}"));
        }
        for (bad, why) in [
            (&b""[..], "empty"),
            (b"/absolute.jpg", "absolute"),
            (b"//server/share.jpg", "absolute"),
            (b"dir//file.jpg", "empty component"),
            (b"dir/./file.jpg", "dot"),
            (b"dir/../file.jpg", "dotdot"),
            (b"..", "dotdot"),
            (b".", "dot"),
            (b"C:/file.jpg", "drive"),
            (b"dir/c:", "drive"),
        ] {
            assert!(
                validate_name(bad).is_err(),
                "{bad:?} should be rejected ({why})"
            );
        }
        let long = vec![b'a'; MAX_NAME_LEN + 1];
        assert!(validate_name(&long).is_err());
        assert!(validate_name(&long[..MAX_NAME_LEN]).is_ok());
        assert!(validate_name(b"a\0b").is_err());
    }

    #[test]
    fn encode_rejects_bad_entries() {
        let entry = sample(b"../escape.jpg");
        assert_eq!(
            entry.encode(),
            Err(FormatError::InvalidPath("path contains a .. component"))
        );

        let mut entry = sample(b"a.jpg");
        entry.modified_nanos = 1_000_000_000;
        assert_eq!(
            entry.encode(),
            Err(FormatError::InvalidNanoseconds(1_000_000_000))
        );

        let mut entry = sample(b"a.jpg");
        entry.optional = vec![OptionalField {
            kind: 1,
            value: vec![0; MAX_OPTIONAL_FIELD_LEN + 1],
        }];
        assert_eq!(
            entry.encode(),
            Err(FormatError::OptionalFieldTooLong(
                MAX_OPTIONAL_FIELD_LEN + 1
            ))
        );
    }

    #[test]
    fn every_truncation_is_rejected_cleanly() {
        let bytes = sample(b"2019/IMG.jpg").encode().expect("encode");
        for cut in 0..bytes.len() {
            assert!(
                Entry::decode(&bytes[..cut]).is_err(),
                "a cut at {cut} must not parse"
            );
        }
    }

    #[test]
    fn decode_rejects_bad_fields() {
        let base = sample(b"2019/IMG.jpg").encode().expect("encode");

        let mut bytes = base.clone();
        bytes[28] = 7;
        assert!(matches!(
            Entry::decode(&bytes),
            Err(FormatError::InvalidEntry {
                offset: 0,
                reason: "unknown name encoding"
            })
        ));

        let mut bytes = base.clone();
        bytes[29..31].copy_from_slice(&0xFFFFu16.to_le_bytes());
        assert!(Entry::decode(&bytes).is_err());

        let mut bytes = base.clone();
        // The codec ID follows the name and the hash.
        bytes[31 + b"2019/IMG.jpg".len() + 32] = 9;
        assert!(matches!(
            Entry::decode(&bytes),
            Err(FormatError::InvalidEntry {
                offset: 0,
                reason: "codec ID is not in the registry"
            })
        ));

        let mut bytes = base.clone();
        bytes[24..28].copy_from_slice(&1_000_000_000u32.to_le_bytes());
        assert!(Entry::decode(&bytes).is_err());

        // Optional field: type 0 is invalid, and one that overruns the end
        // is invalid.
        let mut bytes = base.clone();
        bytes.extend_from_slice(&[0, 0, 0]);
        assert!(Entry::decode(&bytes).is_err());
        let mut bytes = base.clone();
        bytes.extend_from_slice(&[5, 10, 0, 1, 2]);
        assert!(Entry::decode(&bytes).is_err());
        let mut bytes = base.clone();
        bytes.extend_from_slice(&[5]);
        assert!(Entry::decode(&bytes).is_err());
        // A field that is too long is rejected before its bytes are read.
        let mut bytes = base.clone();
        bytes.extend_from_slice(&[5, 0xFF, 0x04]);
        assert!(Entry::decode(&bytes).is_err());
    }
}
