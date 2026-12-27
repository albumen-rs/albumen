//! The `<pack>.thumbs` sidecar (`spec/SPEC.md` section 8).
//!
//! The sidecar is a cache beside a pack: an 8-byte header, then records
//! appended one after another. A record names its original by BLAKE3 hash,
//! holds the WebP thumbnail, and a checksum over both. It has none of a
//! pack's guarantees: nothing in it is irreplaceable, so there are no
//! commits and no flushes, and a reader stops at the first record that is
//! short or fails its checksum.
//!
//! This module is the layout only. Files are read and written by
//! `albumen-core`.

use crate::constants::MAX_THUMBNAIL_LEN;
use crate::FormatError;

/// Magic at the start of a sidecar: `MVT\x1a`.
pub const THUMBS_MAGIC: [u8; 4] = *b"MVT\x1a";

/// The only sidecar version.
pub const THUMBS_VERSION: u16 = 1;

/// Length of the sidecar header.
pub const THUMBS_HEADER_LEN: usize = 8;

/// Bytes of a record that are not the image: `n`, the key, the checksum.
pub const THUMBS_RECORD_OVERHEAD: usize = 4 + 32 + 32;

/// The header a writer puts at offset 0: magic, version 1, two zero bytes.
pub const THUMBS_HEADER: [u8; THUMBS_HEADER_LEN] = [0x4D, 0x56, 0x54, 0x1A, 1, 0, 0, 0];

/// One record of a sidecar, decoded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ThumbnailRecord<'a> {
    /// The original's BLAKE3 hash.
    pub key: [u8; 32],
    /// The WebP image.
    pub image: &'a [u8],
}

/// Whether `bytes` starts with the magic and version of a sidecar.
///
/// The two bytes after the version are unspecified on read, so they are
/// not looked at. Anything under 8 bytes is not a sidecar.
#[must_use]
pub fn is_thumbs_header(bytes: &[u8]) -> bool {
    bytes.len() >= THUMBS_HEADER_LEN && bytes[..6] == THUMBS_HEADER[..6]
}

/// The bytes of one record.
///
/// # Errors
///
/// If `image` is longer than [`MAX_THUMBNAIL_LEN`].
pub fn encode_thumbnail_record(key: &[u8; 32], image: &[u8]) -> Result<Vec<u8>, FormatError> {
    let n = checked_len(image)?;
    let mut out = Vec::with_capacity(THUMBS_RECORD_OVERHEAD + image.len());
    out.extend_from_slice(&n.to_le_bytes());
    out.extend_from_slice(key);
    out.extend_from_slice(image);
    out.extend_from_slice(&checksum(key, image));
    Ok(out)
}

/// Decodes the record at the start of `bytes`.
///
/// `Ok(None)` means the bytes hold less than one whole record; whether more
/// bytes exist is for the caller, who knows the file, to say. The image is
/// checked against the cap before anything is read past `n`.
///
/// # Errors
///
/// If `n` is over the cap, or the checksum does not match.
pub fn decode_thumbnail_record(bytes: &[u8]) -> Result<Option<ThumbnailRecord<'_>>, FormatError> {
    let Some(head) = bytes.get(..4) else {
        return Ok(None);
    };
    let n = u32::from_le_bytes([head[0], head[1], head[2], head[3]]);
    if n > MAX_THUMBNAIL_LEN {
        return Err(FormatError::ThumbnailTooLong { len: n });
    }
    let n = n as usize;
    let Some(record) = bytes.get(..THUMBS_RECORD_OVERHEAD + n) else {
        return Ok(None);
    };
    let mut key = [0u8; 32];
    key.copy_from_slice(&record[4..36]);
    let image = &record[36..36 + n];
    if record[36 + n..] != checksum(&key, image) {
        return Err(FormatError::BadThumbnailChecksum);
    }
    Ok(Some(ThumbnailRecord { key, image }))
}

fn checked_len(image: &[u8]) -> Result<u32, FormatError> {
    let n = u32::try_from(image.len()).unwrap_or(u32::MAX);
    if n > MAX_THUMBNAIL_LEN {
        return Err(FormatError::ThumbnailTooLong { len: n });
    }
    Ok(n)
}

fn checksum(key: &[u8; 32], image: &[u8]) -> [u8; 32] {
    let mut hasher = blake3::Hasher::new();
    hasher.update(key);
    hasher.update(image);
    *hasher.finalize().as_bytes()
}

#[cfg(test)]
mod tests {
    use super::*;

    const KEY: [u8; 32] = [7u8; 32];

    #[test]
    fn record_round_trips() {
        for image in [&b""[..], b"RIFF....WEBP", &vec![9u8; 70_000][..]] {
            let bytes = encode_thumbnail_record(&KEY, image).expect("encodes");
            assert_eq!(bytes.len(), THUMBS_RECORD_OVERHEAD + image.len());
            let record = decode_thumbnail_record(&bytes)
                .expect("decodes")
                .expect("whole");
            assert_eq!(record.key, KEY);
            assert_eq!(record.image, image);
        }
    }

    #[test]
    fn length_is_little_endian_and_comes_first() {
        let bytes = encode_thumbnail_record(&KEY, &[1, 2, 3]).expect("encodes");
        assert_eq!(&bytes[..4], &[3, 0, 0, 0]);
        assert_eq!(&bytes[4..36], KEY);
        assert_eq!(&bytes[36..39], &[1, 2, 3]);
        assert_eq!(checksum(&KEY, &[1, 2, 3])[..], bytes[39..]);
    }

    #[test]
    fn every_prefix_is_short_never_an_error() {
        let bytes = encode_thumbnail_record(&KEY, &[1, 2, 3]).expect("encodes");
        for len in 0..bytes.len() {
            assert_eq!(decode_thumbnail_record(&bytes[..len]), Ok(None));
        }
    }

    #[test]
    fn a_record_after_a_valid_one_is_found_at_its_offset() {
        let a = encode_thumbnail_record(&KEY, &[1, 2, 3]).expect("encodes");
        let mut file = THUMBS_HEADER.to_vec();
        file.extend_from_slice(&a);
        file.extend_from_slice(&encode_thumbnail_record(&[8u8; 32], &[4]).expect("encodes"));
        let first = decode_thumbnail_record(&file[THUMBS_HEADER_LEN..])
            .expect("decodes")
            .expect("whole");
        assert_eq!(first.image, &[1, 2, 3]);
        let second = decode_thumbnail_record(&file[THUMBS_HEADER_LEN + a.len()..])
            .expect("decodes")
            .expect("whole");
        assert_eq!(second.key, [8u8; 32]);
        assert_eq!(second.image, &[4]);
    }

    #[test]
    fn damage_is_an_error_or_a_short_record() {
        let bytes = encode_thumbnail_record(&KEY, &[1, 2, 3]).expect("encodes");
        // A flipped bit in the key or the image fails the checksum.
        for at in [4, 36, 37] {
            let mut bad = bytes.clone();
            bad[at] ^= 1;
            assert_eq!(
                decode_thumbnail_record(&bad),
                Err(FormatError::BadThumbnailChecksum)
            );
        }
        // A flipped bit in the checksum does too.
        let mut bad = bytes.clone();
        bad[40] ^= 1;
        assert_eq!(
            decode_thumbnail_record(&bad),
            Err(FormatError::BadThumbnailChecksum)
        );
        // A length changed to something larger than the bytes present is
        // short, and the reader before it stops there.
        let mut bad = bytes.clone();
        bad[0] = 200;
        assert_eq!(decode_thumbnail_record(&bad), Ok(None));
    }

    #[test]
    fn a_length_over_the_cap_is_refused_before_anything_is_read() {
        let mut bad = vec![0u8; 4];
        bad[..4].copy_from_slice(&(MAX_THUMBNAIL_LEN + 1).to_le_bytes());
        assert_eq!(
            decode_thumbnail_record(&bad),
            Err(FormatError::ThumbnailTooLong {
                len: MAX_THUMBNAIL_LEN + 1
            })
        );
        bad[..4].copy_from_slice(&u32::MAX.to_le_bytes());
        assert_eq!(
            decode_thumbnail_record(&bad),
            Err(FormatError::ThumbnailTooLong { len: u32::MAX })
        );
    }

    #[test]
    fn a_record_at_exactly_the_cap_is_accepted_and_one_over_is_not_written() {
        let at_cap = encode_thumbnail_record(&KEY, &vec![0u8; MAX_THUMBNAIL_LEN as usize])
            .expect("the cap itself is allowed");
        let decoded = decode_thumbnail_record(&at_cap)
            .expect("decodes")
            .expect("whole record");
        assert_eq!(decoded.image.len(), MAX_THUMBNAIL_LEN as usize);
        assert_eq!(
            encode_thumbnail_record(&KEY, &vec![0u8; MAX_THUMBNAIL_LEN as usize + 1]),
            Err(FormatError::ThumbnailTooLong {
                len: MAX_THUMBNAIL_LEN + 1
            })
        );
    }

    #[test]
    fn header_check() {
        assert!(is_thumbs_header(&THUMBS_HEADER));
        assert!(is_thumbs_header(THUMBS_HEADER.as_slice()));
        // The last two bytes are unspecified on read.
        let mut loose = THUMBS_HEADER;
        loose[7] = 0xFF;
        assert!(is_thumbs_header(&loose));
        // Another version is not a sidecar.
        let mut v2 = THUMBS_HEADER;
        v2[4] = 2;
        assert!(!is_thumbs_header(&v2));
        assert!(!is_thumbs_header(b"MVA\x1aPACK"));
        assert!(!is_thumbs_header(&THUMBS_HEADER[..7]));
        assert!(!is_thumbs_header(b""));
    }
}
