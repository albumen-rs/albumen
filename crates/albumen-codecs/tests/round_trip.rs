//! Round-trip guarantee of the codec layer.
//!
//! The one property Albumen must never break: bytes in, encode, decode,
//! bytes out, identical.

#![cfg(test)]

use albumen_codecs::{codec_for, Codec, Stored, Zstd};
use albumen_format::CodecId;
use blake3::hash;

fn blake3_hex(bytes: &[u8]) -> String {
    hash(bytes).to_hex().to_string()
}

#[test]
fn bytes_in_zstd_encode_decode_blake3_equal() {
    let original: Vec<u8> = (0..200_000u32)
        .map(|i| (i.wrapping_mul(2_654_435_761) >> 13) as u8)
        .collect();
    let expected = blake3_hex(&original);

    let codec = Zstd::default();
    let encoded = codec.encode(&original).expect("encode");
    let decoded = codec.decode(&encoded).expect("decode");

    assert_eq!(blake3_hex(&decoded), expected);
    assert_eq!(decoded, original);
}

#[test]
fn every_registered_codec_round_trips_or_refuses() {
    let original = b"original bytes\x00\xff".repeat(1_000);
    for id in [CodecId::Stored, CodecId::Zstd, CodecId::Lepton] {
        let codec = codec_for(id);
        let encoded = match codec.encode(&original) {
            Ok(encoded) => encoded,
            Err(_) => continue,
        };
        let decoded = codec.decode(&encoded).expect("decode of own output");
        assert_eq!(blake3_hex(&decoded), blake3_hex(&original), "{id}");
    }
}

#[test]
fn stored_leaves_bytes_untouched() {
    let codec = Stored;
    assert_eq!(codec.encode(b"abc").expect("encode"), b"abc");
}
