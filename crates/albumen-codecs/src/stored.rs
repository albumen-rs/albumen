//! `Stored`: payload is the original bytes, unchanged.

use crate::{Codec, CodecError};
use albumen_format::CodecId;

/// The identity codec.
#[derive(Debug, Clone, Copy, Default)]
pub struct Stored;

impl Codec for Stored {
    fn id(&self) -> CodecId {
        CodecId::Stored
    }

    fn encode(&self, input: &[u8]) -> Result<Vec<u8>, CodecError> {
        Ok(input.to_vec())
    }

    fn decode(&self, input: &[u8]) -> Result<Vec<u8>, CodecError> {
        Ok(input.to_vec())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip() {
        let codec = Stored;
        for input in [&b""[..], b"albumen", &[0u8, 255, 1, 2]] {
            let encoded = codec.encode(input).expect("encode");
            assert_eq!(encoded, input);
            assert_eq!(codec.decode(&encoded).expect("decode"), input);
        }
    }
}
