//! The block payload: one original file, encoded by a codec.

use crate::constants::MAX_CODEC_PARAMS_LEN;
use crate::error::FormatError;
use crate::CodecId;

/// The payload of a block frame.
///
/// | Size | Field        |
/// | ---- | ------------ |
/// | 1    | codec ID     |
/// | 1+n  | codec params |
/// | rest | encoded bytes |
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Block {
    /// Codec that encoded the bytes.
    pub codec: CodecId,
    /// Parameters for the codec. Their meaning belongs to the codec.
    pub params: Vec<u8>,
    /// The original bytes as the codec encoded them.
    pub data: Vec<u8>,
}

impl Block {
    /// Serialises the payload.
    ///
    /// # Errors
    ///
    /// [`FormatError::CodecParamsTooLong`] if `params` is longer than
    /// [`MAX_CODEC_PARAMS_LEN`].
    pub fn encode(&self) -> Result<Vec<u8>, FormatError> {
        let params_len = u8::try_from(self.params.len())
            .map_err(|_| FormatError::CodecParamsTooLong(self.params.len()))?;
        let mut out = Vec::with_capacity(2 + self.params.len() + self.data.len());
        out.push(self.codec.to_u8());
        out.push(params_len);
        out.extend_from_slice(&self.params);
        out.extend_from_slice(&self.data);
        Ok(out)
    }

    /// Parses a validated block payload.
    ///
    /// # Errors
    ///
    /// [`FormatError::TooShort`], [`FormatError::CodecParamsTooLong`], or
    /// [`FormatError::UnknownCodec`].
    pub fn decode(payload: &[u8]) -> Result<Self, FormatError> {
        let (&codec_byte, rest) = payload
            .split_first()
            .ok_or(FormatError::TooShort { needed: 2, got: 0 })?;
        let (&params_len, rest) = rest
            .split_first()
            .ok_or(FormatError::TooShort { needed: 2, got: 1 })?;
        let codec = CodecId::from_u8(codec_byte).ok_or(FormatError::UnknownCodec(codec_byte))?;
        let params_len = usize::from(params_len);
        if params_len > MAX_CODEC_PARAMS_LEN {
            return Err(FormatError::CodecParamsTooLong(params_len));
        }
        let params = rest
            .get(..params_len)
            .ok_or(FormatError::TooShort {
                needed: 2 + params_len,
                got: payload.len(),
            })?
            .to_vec();
        Ok(Self {
            codec,
            params,
            data: rest[params_len..].to_vec(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encode_decode_round_trip() {
        for codec in [CodecId::Stored, CodecId::Zstd, CodecId::Lepton] {
            for (params, data) in [
                (vec![], vec![]),
                (vec![], b"original bytes".to_vec()),
                (vec![3, 1], [0u8, 255, 7].repeat(10)),
                (vec![0xAB; MAX_CODEC_PARAMS_LEN], b"x".to_vec()),
            ] {
                let block = Block {
                    codec,
                    params,
                    data,
                };
                let encoded = block.encode().expect("encode");
                assert_eq!(Block::decode(&encoded), Ok(block));
            }
        }
    }

    #[test]
    fn encoded_layout_is_stable() {
        let block = Block {
            codec: CodecId::Zstd,
            params: vec![3, 0],
            data: b"data".to_vec(),
        };
        assert_eq!(
            block.encode().expect("encode"),
            vec![1, 2, 3, 0, b'd', b'a', b't', b'a']
        );
    }

    #[test]
    fn decode_rejects_bad_input() {
        assert_eq!(
            Block::decode(&[]),
            Err(FormatError::TooShort { needed: 2, got: 0 })
        );
        assert_eq!(
            Block::decode(&[1]),
            Err(FormatError::TooShort { needed: 2, got: 1 })
        );
        assert_eq!(Block::decode(&[3, 0]), Err(FormatError::UnknownCodec(3)));
        assert_eq!(
            Block::decode(&[0, 5, 1, 2]),
            Err(FormatError::TooShort { needed: 7, got: 4 })
        );
    }

    #[test]
    fn codec_params_length_is_capped() {
        let block = Block {
            codec: CodecId::Zstd,
            params: vec![0; MAX_CODEC_PARAMS_LEN + 1],
            data: vec![],
        };
        assert_eq!(
            block.encode(),
            Err(FormatError::CodecParamsTooLong(MAX_CODEC_PARAMS_LEN + 1))
        );
    }
}
