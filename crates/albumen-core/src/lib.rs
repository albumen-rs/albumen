//! Albumen archive operations: ingest, dedupe, verify, and recover.
//!
//! Everything in this crate is a stub. Each function documents its intended
//! behaviour so the contract is fixed before it is implemented.
//!
//! Experimental, 0.x, no stability guarantee.

#![forbid(unsafe_code)]
#![warn(missing_docs)]

use std::path::Path;

use albumen_format::CodecId;

/// Errors reported by archive operations.
#[derive(Debug, thiserror::Error)]
pub enum CoreError {
    /// The operation is specified but not implemented yet.
    #[error("`{0}` is not implemented yet")]
    NotImplemented(&'static str),
    /// The path does not exist or cannot be read.
    #[error("cannot read `{path}`: {source}")]
    Read {
        /// Path that could not be read.
        path: String,
        /// Underlying I/O error.
        #[source]
        source: std::io::Error,
    },
}

/// Outcome of ingesting files into a pack.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IngestReport {
    /// Files added to the pack.
    pub added: u64,
    /// Files skipped because an identical file (same BLAKE3 hash) is already stored.
    pub deduplicated: u64,
}

/// Outcome of checking one stored entry against its recorded hash.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifyEntry {
    /// Original file name recorded in the entry table.
    pub original_name: String,
    /// BLAKE3 hash recorded when the entry was written.
    pub expected_blake3: String,
    /// Codec named in the entry's block header.
    pub codec: CodecId,
    /// Whether decoding reproduced the recorded hash.
    pub ok: bool,
}

/// Outcome of checking a whole pack.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct VerifyReport {
    /// Entries that decoded to their recorded hash.
    pub verified: Vec<VerifyEntry>,
    /// Entries that did not.
    pub failed: Vec<VerifyEntry>,
}

/// Adds files to a `.mva` pack.
///
/// # Intended behaviour
///
/// For each input file: hash it with BLAKE3, skip it if the pack already
/// contains an entry with the same hash (dedupe), otherwise choose a codec
/// for its type, encode it, and append it as a new block. The original bytes,
/// name, size, timestamps, and hash are recorded in the entry table. Input
/// files are never modified or deleted.
///
/// # Errors
///
/// Currently always returns [`CoreError::NotImplemented`].
pub fn ingest(_pack: &Path, _inputs: &[std::path::PathBuf]) -> Result<IngestReport, CoreError> {
    Err(CoreError::NotImplemented("ingest"))
}

/// Verifies that every entry in a pack decodes back to its original bytes.
///
/// # Intended behaviour
///
/// For each entry: decode the block with the codec named in its header, then
/// hash the decoded bytes with BLAKE3 and compare with the original BLAKE3
/// hash recorded in the entry table. An entry is `ok` only if the hashes are
/// equal. A bad block checksum, a codec error, or a hash mismatch is reported
/// in `failed`; nothing is ever reported as verified unless the hashes match.
///
/// # Errors
///
/// Currently always returns [`CoreError::NotImplemented`].
pub fn verify(_pack: &Path) -> Result<VerifyReport, CoreError> {
    Err(CoreError::NotImplemented("verify"))
}

/// Builds a human-readable health report for a pack.
///
/// # Intended behaviour
///
/// Run [`verify`], then describe the pack: entry count, per-codec byte
/// counts, compression ratio, and every failed entry with its name and
/// expected hash. The report is printed by the CLI and is the starting point
/// for the recovery procedure.
///
/// # Errors
///
/// Currently always returns [`CoreError::NotImplemented`].
pub fn report(_pack: &Path) -> Result<String, CoreError> {
    Err(CoreError::NotImplemented("report"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stubs_report_not_implemented() {
        let pack = Path::new("unused.mva");
        assert!(matches!(
            ingest(pack, &[]),
            Err(CoreError::NotImplemented(_))
        ));
        assert!(matches!(verify(pack), Err(CoreError::NotImplemented(_))));
        assert!(matches!(report(pack), Err(CoreError::NotImplemented(_))));
    }
}
