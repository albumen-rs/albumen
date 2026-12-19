//! Fuzz target: parsing a block header must never panic.
#![no_main]

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let _ = albumen_format::BlockHeader::decode(data);
});
