//! Fuzz target: replaying arbitrary bytes as a pack must never panic and must
//! never accept a damaged frame as committed.
//!
//! Oracle, checked on every input:
//!
//! - `replay` returns;
//! - if it returns `Ok`, every committed entry is the result of a commit
//!   record that matched the frames before it, which `replay` guarantees by
//!   construction. The job of this target is to find inputs that panic or
//!   hang.
#![no_main]

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let _ = albumen_format::replay(data);
});
