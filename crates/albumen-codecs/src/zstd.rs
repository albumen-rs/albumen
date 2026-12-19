//! `Zstd`: generic lossless compression, a thin wrapper over the `zstd` crate.
//!
//! TODO: tune the level against the photo corpus once benchmarks exist. The
//! stored-bytes format is Zstandard's own; Albumen adds no framing here.

use std::io::Read;

use crate::{Codec, CodecError};
use albumen_format::CodecId;

/// Default compression level. 3 is Zstandard's own default.
pub const DEFAULT_LEVEL: i32 = 3;

/// Generic Zstandard compression.
#[derive(Debug, Clone, Copy)]
pub struct Zstd {
    /// Compression level, from -7 (fastest) to 22 (smallest).
    level: i32,
}

impl Default for Zstd {
    fn default() -> Self {
        Self {
            level: DEFAULT_LEVEL,
        }
    }
}

impl Zstd {
    /// Creates a codec using a specific compression level.
    #[must_use]
    pub const fn with_level(level: i32) -> Self {
        Self { level }
    }
}

impl Codec for Zstd {
    fn id(&self) -> CodecId {
        CodecId::Zstd
    }

    fn encode(&self, input: &[u8]) -> Result<Vec<u8>, CodecError> {
        zstd::bulk::compress(input, self.level).map_err(|source| CodecError::Encode {
            codec: self.id(),
            source,
        })
    }

    fn decode(&self, input: &[u8]) -> Result<Vec<u8>, CodecError> {
        // Streaming decompression, without a size hint: the declared content
        // size in a crafted frame is untrusted and must not drive allocation.
        let mut decoder =
            zstd::stream::Decoder::new(input).map_err(|source| CodecError::InvalidStream {
                codec: self.id(),
                source,
            })?;
        let mut out = Vec::new();
        decoder
            .read_to_end(&mut out)
            .map_err(|source| CodecError::InvalidStream {
                codec: self.id(),
                source,
            })?;
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip() {
        let codec = Zstd::default();
        let input = b"albumen albumen albumen albumen".repeat(100);
        let encoded = codec.encode(&input).expect("encode");
        assert_eq!(codec.decode(&encoded).expect("decode"), input);
    }

    #[test]
    fn round_trip_empty() {
        let codec = Zstd::default();
        let encoded = codec.encode(b"").expect("encode");
        assert_eq!(codec.decode(&encoded).expect("decode"), b"");
    }

    #[test]
    fn round_trip_is_bit_exact_for_awkward_bytes() {
        let codec = Zstd::default();
        let input: Vec<u8> = (0..70_000).map(|i| (i * 7 % 251) as u8).collect();
        let encoded = codec.encode(&input).expect("encode");
        assert_eq!(codec.decode(&encoded).expect("decode"), input);
    }

    #[test]
    fn decode_rejects_garbage() {
        let codec = Zstd::default();
        assert!(codec.decode(b"not a zstd frame").is_err());
        assert!(codec.decode(&[0x28, 0xb5, 0x2f, 0xfd]).is_err());
    }

    #[test]
    fn truncated_stream_is_an_error() {
        let codec = Zstd::default();
        let input = vec![7u8; 100_000];
        let mut encoded = codec.encode(&input).expect("encode");
        encoded.truncate(encoded.len() / 2);
        assert!(codec.decode(&encoded).is_err());
    }
}
