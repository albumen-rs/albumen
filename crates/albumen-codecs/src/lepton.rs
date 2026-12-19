//! `Lepton`: JPEG-specific lossless recompression.
//!
//! Not implemented. This module only reserves the codec ID so the registry and
//! the block header can refer to it.
//!
//! TODO: evaluate a permissively licensed Lepton implementation (no GPL,
//! AGPL, or LGPL), then add it as a build dependency and implement `encode`
//! and `decode`. It must fall back to `Stored` or `Zstd` for any JPEG it
//! cannot reproduce bit-for-bit.

use crate::{Codec, CodecError};
use albumen_format::CodecId;

/// JPEG-specific lossless recompression (stub).
#[derive(Debug, Clone, Copy, Default)]
pub struct Lepton;

impl Codec for Lepton {
    fn id(&self) -> CodecId {
        CodecId::Lepton
    }

    fn encode(&self, _input: &[u8]) -> Result<Vec<u8>, CodecError> {
        Err(CodecError::Unsupported(self.id()))
    }

    fn decode(&self, _input: &[u8]) -> Result<Vec<u8>, CodecError> {
        Err(CodecError::Unsupported(self.id()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encode_and_decode_are_unsupported() {
        let codec = Lepton;
        assert!(matches!(
            codec.encode(b"x"),
            Err(CodecError::Unsupported(CodecId::Lepton))
        ));
        assert!(matches!(
            codec.decode(b"x"),
            Err(CodecError::Unsupported(CodecId::Lepton))
        ));
    }
}
