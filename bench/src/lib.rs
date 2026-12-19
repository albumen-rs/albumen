//! Benchmark harness for Albumen codecs. Placeholder.
//!
//! # Intended shape
//!
//! TODO: measure, per file type, over the photo corpus in `albumen-corpus`:
//!
//! - compression ratio (stored bytes / original bytes),
//! - encode and decode throughput in MB/s, single-threaded and multi-threaded,
//! - time to scan a pack's index.
//!
//! Results feed the expectations table in the root `README.md`, so every
//! number published there must be reproducible from this crate.

#![forbid(unsafe_code)]
