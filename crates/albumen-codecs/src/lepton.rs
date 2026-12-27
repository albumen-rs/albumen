//! `Lepton`: JPEG-specific lossless recompression, about 20% on photographs.
//!
//! The codec is [Lepton](https://github.com/dropbox/lepton) as implemented by
//! the `lepton_jpeg` crate. Albumen does not define its bitstream; `SPEC.md`
//! section 7.1 names the reference encoder and its settings, which are the
//! ones used here. A JPEG the encoder refuses is an error from `encode`, and
//! ingest stores it another way.

use std::io::Cursor;

use crate::{Codec, CodecError};
use albumen_format::CodecId;
use lepton_jpeg::{
    decode_lepton, encode_lepton, EnabledFeatures, LeptonThreadPriority, SimpleThreadPool,
};

/// The thread pool each encode and decode owns for its own duration.
///
/// The crate also offers one shared pool. Its work queue is bounded, and
/// every caller draws on the same queue, so two files handled at once can be
/// refused with "thread pool work queue is full". A pool of one's own cannot
/// run into that, and it costs one pool per file.
fn new_pool() -> SimpleThreadPool {
    SimpleThreadPool::new(LeptonThreadPriority::Normal)
}

/// The marker every JPEG file begins with.
const JPEG_MARKER: &[u8] = &[0xff, 0xd8, 0xff];

/// JPEG-specific lossless recompression.
///
/// It has no parameters: its settings are fixed by the format specification.
#[derive(Debug, Clone, Copy, Default)]
pub struct Lepton;

impl Lepton {
    /// Tells whether `input` begins like a JPEG, which is the only kind of
    /// file this codec takes.
    #[must_use]
    pub fn takes(input: &[u8]) -> bool {
        input.starts_with(JPEG_MARKER)
    }
}

impl Codec for Lepton {
    fn id(&self) -> CodecId {
        CodecId::Lepton
    }

    fn encode(&self, input: &[u8]) -> Result<Vec<u8>, CodecError> {
        if !Self::takes(input) {
            return Err(CodecError::NotAJpeg(self.id()));
        }
        let features = EnabledFeatures::compat_lepton_vector_write();
        let pool = new_pool();
        let mut encoded = Cursor::new(Vec::new());
        encode_lepton(&mut Cursor::new(input), &mut encoded, &features, &pool)
            .map_err(Self::refused)?;
        Ok(encoded.into_inner())
    }

    fn decode(&self, input: &[u8]) -> Result<Vec<u8>, CodecError> {
        // Reading accepts any file a conforming encoder wrote, with either
        // encoding option, so the read preset is used and not the write one.
        let features = EnabledFeatures::compat_lepton_vector_read();
        let pool = new_pool();
        let mut decoded = Vec::new();
        decode_lepton(&mut Cursor::new(input), &mut decoded, &features, &pool)
            .map_err(Self::invalid)?;
        Ok(decoded)
    }
}

impl Lepton {
    fn refused(source: lepton_jpeg::LeptonError) -> CodecError {
        CodecError::Refused {
            codec: CodecId::Lepton,
            reason: source.to_string(),
        }
    }

    fn invalid(source: lepton_jpeg::LeptonError) -> CodecError {
        CodecError::InvalidStream {
            codec: CodecId::Lepton,
            source: std::io::Error::other(source.to_string()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_jpeg_is_taken() {
        assert!(Lepton::takes(&[0xff, 0xd8, 0xff, 0xe0]));
        assert!(!Lepton::takes(b"\xff\xd8"));
        assert!(!Lepton::takes(&[0xff, 0xd9, 0xff]));
        assert!(!Lepton::takes(b""));
        assert!(matches!(
            Lepton.encode(b"not a jpeg"),
            Err(CodecError::NotAJpeg(CodecId::Lepton))
        ));
    }
}
