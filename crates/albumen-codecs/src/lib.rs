//! Lossless codecs for the `.mva` format, one module per codec.
//!
//! A codec transforms original bytes into stored bytes and back. Every codec
//! must be **lossless**: `decode(encode(x))` is `x`, byte for byte. A codec
//! that cannot keep that promise for a given input must refuse it with an
//! error rather than store something that decodes differently.
//!
//! Experimental, 0.x, no stability guarantee.

#![forbid(unsafe_code)]
#![warn(missing_docs)]

pub mod detect;
pub mod lepton;
pub mod stored;
pub mod zstd;

use albumen_format::CodecId;

pub use crate::detect::is_precompressed;
pub use crate::zstd::Zstd;
pub use lepton::Lepton;
pub use stored::Stored;

/// Errors reported by codecs.
#[derive(Debug, thiserror::Error)]
pub enum CodecError {
    /// The codec is registered but not implemented in this build.
    #[error("codec `{0}` is not supported yet")]
    Unsupported(CodecId),
    /// The payload is not a valid stream for this codec.
    #[error("invalid {codec} stream: {source}")]
    InvalidStream {
        /// Codec that rejected the payload.
        codec: CodecId,
        /// Underlying decoder error.
        #[source]
        source: std::io::Error,
    },
    /// Encoding failed.
    #[error("{codec} encoding failed: {source}")]
    Encode {
        /// Codec that failed.
        codec: CodecId,
        /// Underlying encoder error.
        #[source]
        source: std::io::Error,
    },
}

/// A lossless codec.
pub trait Codec {
    /// Identifier stored in the block header.
    fn id(&self) -> CodecId;

    /// Encodes original bytes into stored bytes.
    ///
    /// # Errors
    ///
    /// Returns an error if the input cannot be encoded. It never returns
    /// bytes that would not decode back to the input.
    fn encode(&self, input: &[u8]) -> Result<Vec<u8>, CodecError>;

    /// Decodes stored bytes back into the original bytes.
    ///
    /// Decoding must treat `input` as untrusted: a malformed stream yields an
    /// error, never a panic or unbounded memory use.
    ///
    /// # Errors
    ///
    /// Returns an error if the input is not a valid stream for this codec.
    fn decode(&self, input: &[u8]) -> Result<Vec<u8>, CodecError>;
}

/// Looks up the codec registered under `id`.
///
/// Returns `None` for IDs outside the registry. The returned codec may still
/// answer [`CodecError::Unsupported`] from `encode` and `decode`.
#[must_use]
pub fn codec_for(id: CodecId) -> Box<dyn Codec + Send + Sync> {
    match id {
        CodecId::Stored => Box::new(Stored),
        CodecId::Zstd => Box::new(Zstd::default()),
        CodecId::Lepton => Box::new(Lepton),
    }
}
