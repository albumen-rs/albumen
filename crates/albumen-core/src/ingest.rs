//! Ingest: adding original files to a pack.
//!
//! The rules, each of which exists to protect a photograph:
//!
//! - An input file is **never** modified or deleted.
//! - A file whose BLAKE3 hash is already in the pack is not stored again.
//!   It gets a second entry naming the existing block.
//! - Nothing is stored until it has been decoded again and found identical
//!   to the original. A codec that cannot do that is not used.
//! - A file that cannot be stored is skipped and reported, with its name.
//!   One bad file never stops an import.
//! - A commit is never left half done. Entries are committed whenever one
//!   more could make the commit too large for the log, and once more at the
//!   end. If the process dies, the pack holds whole commits and nothing else.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use albumen_codecs::{codec_for, Codec, Zstd};
use albumen_format::{
    CodecId, Entry, MAX_BLOCK_PAYLOAD_LEN, MAX_CODEC_PARAMS_LEN, MAX_ENTRY_PAYLOAD_LEN,
    MAX_PENDING_ENTRIES_BYTES,
};

use crate::names::path_to_name;
use crate::{CoreError, PackReader, PackWriter};

/// The zstd level used when zstd is the codec. Stored as the block's params.
const ZSTD_LEVEL: i32 = albumen_codecs::zstd::DEFAULT_LEVEL;

/// Where a pack aims to stop growing. It is a target, not a cap.
pub const DEFAULT_TARGET_BYTES: u64 = 64 * 1024 * 1024;

/// One file to add, and the relative path to store it under.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IngestItem {
    /// The file on disk. Never modified.
    pub source: PathBuf,
    /// The path to store, relative to the root that was ingested.
    pub stored_as: PathBuf,
}

/// What the caller wants from an ingest.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IngestOptions {
    /// Stop adding originals once the pack has grown past this. Existing
    /// duplicates are still added. A single original may exceed it.
    pub target_bytes: u64,
}

impl Default for IngestOptions {
    fn default() -> Self {
        Self {
            target_bytes: DEFAULT_TARGET_BYTES,
        }
    }
}

/// A file that was not added, and why.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Skipped {
    /// The path that was to be stored.
    pub name: String,
    /// Why it was not added.
    pub reason: String,
}

/// What an ingest did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct IngestReport {
    /// The pack that was written.
    pub pack: PathBuf,
    /// Whether this ingest created the pack.
    pub created: bool,
    /// Originals stored, with a block of their own.
    pub added: u64,
    /// Originals that were already in the pack and got a second entry.
    pub deduplicated: u64,
    /// Bytes of the originals that were added.
    pub original_bytes: u64,
    /// Encoded bytes of the originals that were added.
    pub stored_bytes: u64,
    /// Files that were not added.
    pub skipped: Vec<Skipped>,
    /// Set when opening the pack removed a torn tail: where it was saved.
    pub rescued_tail: Option<PathBuf>,
    /// Set when a flush on this volume had to fall back.
    pub reduced_durability: Option<String>,
    /// The pack reached its target size or its entry cap. Start a new one.
    pub full: bool,
}

/// What an existing entry contributes to dedupe: where its block is.
#[derive(Clone, Copy)]
struct Existing {
    block_offset: u64,
    codec: CodecId,
}

/// Adds files to a pack.
///
/// # Errors
///
/// If the pack cannot be created or opened, or if the final commit fails.
/// A file that cannot be stored is not an error: it is in
/// [`IngestReport::skipped`].
pub fn ingest(
    pack: &Path,
    items: &[IngestItem],
    options: IngestOptions,
) -> Result<IngestReport, CoreError> {
    let created = !pack.exists();
    let mut known: HashMap<[u8; 32], Existing> = HashMap::new();
    if !created {
        let contents = PackReader::open(pack)?.read_to_end()?;
        for entry in &contents.entries {
            known.insert(
                entry.original_blake3,
                Existing {
                    block_offset: entry.block_offset,
                    codec: entry.codec,
                },
            );
        }
    }
    let mut writer = if created {
        PackWriter::create(pack)?
    } else {
        PackWriter::open(pack)?
    };
    let mut report = IngestReport {
        pack: pack.to_path_buf(),
        created,
        rescued_tail: writer.rescued_tail().map(Path::to_path_buf),
        reduced_durability: writer.reduced_durability().map(|e| e.to_string()),
        ..IngestReport::default()
    };

    for item in items {
        if report.full {
            report.skipped.push(Skipped {
                name: item.stored_as.to_string_lossy().into_owned(),
                reason: "the pack is full".into(),
            });
            continue;
        }
        let name = item.stored_as.to_string_lossy().into_owned();
        let skip = |reason: String| Skipped {
            name: name.clone(),
            reason,
        };
        let (name_bytes, encoding) = match path_to_name(&item.stored_as) {
            Ok(name) => name,
            Err(err) => {
                report.skipped.push(skip(err.to_string()));
                continue;
            }
        };
        let original = match fs::read(&item.source) {
            Ok(bytes) => bytes,
            Err(err) => {
                report.skipped.push(skip(format!(
                    "cannot read {}: {err}",
                    item.source.display()
                )));
                continue;
            }
        };
        let modified = modified_time(&item.source);
        let digest = *blake3::hash(&original).as_bytes();
        let entry = Entry {
            block_offset: 0,
            original_size: original.len() as u64,
            modified_secs: modified.0,
            modified_nanos: modified.1,
            name_encoding: encoding,
            name: name_bytes,
            original_blake3: digest,
            codec: CodecId::Stored,
            optional: vec![],
        };

        if let Some(existing) = known.get(&digest) {
            let entry = Entry {
                block_offset: existing.block_offset,
                codec: existing.codec,
                ..entry.clone()
            };
            match writer.add_entry(&entry) {
                Ok(_) => {
                    report.deduplicated += 1;
                    commit_before_too_large(&mut writer)?;
                }
                Err(CoreError::TooManyEntries) => report.full = true,
                Err(err) => {
                    report
                        .skipped
                        .push(skip(format!("cannot add the entry: {err}")));
                    break;
                }
            }
            continue;
        }

        if writer.offset() >= options.target_bytes {
            report.full = true;
            report.skipped.push(Skipped {
                name: name.clone(),
                reason: "the pack reached its target size".into(),
            });
            continue;
        }

        // Choose a codec, and trust it only after decoding back.
        let (codec, params, encoded) = encode_best(&original);
        let payload_len = 2 + params.len() + encoded.len();
        if payload_len as u64 > u64::from(MAX_BLOCK_PAYLOAD_LEN) {
            report.skipped.push(skip(format!(
                "the file is too large for one block ({payload_len} bytes encoded)"
            )));
            continue;
        }
        let round_trip = codec_for(codec).decode(&encoded).ok().is_some_and(|bytes| {
            bytes.len() == original.len() && blake3::hash(&bytes).as_bytes() == &digest
        });
        if !round_trip {
            // Never store bytes that do not come back as the original.
            report
                .skipped
                .push(skip(format!("codec {codec} did not reproduce the file")));
            continue;
        }

        let block_offset = match writer.add_block(codec, &params, &encoded) {
            Ok(offset) => offset,
            Err(CoreError::TooManyEntries) => {
                report.full = true;
                continue;
            }
            Err(err) => {
                // The writer is poisoned. Stop; the final commit will fail
                // and the pack stays as it was.
                report
                    .skipped
                    .push(skip(format!("cannot write the block: {err}")));
                break;
            }
        };
        let entry = Entry {
            block_offset,
            codec,
            ..entry
        };
        match writer.add_entry(&entry) {
            Ok(_) => {
                report.added += 1;
                report.original_bytes += original.len() as u64;
                report.stored_bytes += payload_len as u64;
                known.insert(
                    digest,
                    Existing {
                        block_offset,
                        codec,
                    },
                );
                commit_before_too_large(&mut writer)?;
            }
            Err(CoreError::TooManyEntries) => report.full = true,
            Err(err) => {
                report
                    .skipped
                    .push(skip(format!("cannot add the entry: {err}")));
                break;
            }
        }
    }

    if writer.pending_entries() > 0 {
        writer.commit()?;
    }
    if writer.reduced_durability().is_some() && report.reduced_durability.is_none() {
        report.reduced_durability = writer.reduced_durability().map(|e| e.to_string());
    }
    drop(writer);
    Ok(report)
}

/// Commits when one more entry could make this commit hold more entry payload
/// than the log allows. The walk treats such a commit as damage, so without
/// this a pack of many small files would not read back.
fn commit_before_too_large(writer: &mut PackWriter) -> Result<(), CoreError> {
    if writer.pending_entry_bytes() + MAX_ENTRY_PAYLOAD_LEN as usize > MAX_PENDING_ENTRIES_BYTES {
        writer.commit()?;
    }
    Ok(())
}

/// Encodes with zstd and keeps it only if it made the file smaller.
/// Otherwise the original bytes are stored unchanged.
fn encode_best(original: &[u8]) -> (CodecId, Vec<u8>, Vec<u8>) {
    let params = vec![ZSTD_LEVEL as u8];
    debug_assert!(params.len() <= MAX_CODEC_PARAMS_LEN);
    if let Ok(encoded) = Zstd::default().encode(original) {
        if encoded.len() < original.len() {
            return (CodecId::Zstd, params, encoded);
        }
    }
    (CodecId::Stored, Vec::new(), original.to_vec())
}

/// A file's modification time as seconds and nanoseconds since the epoch.
/// Zero when it cannot be read or is before the epoch.
fn modified_time(path: &Path) -> (i64, u32) {
    fs::metadata(path)
        .and_then(|meta| meta.modified())
        .ok()
        .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
        .map_or((0, 0), |since| {
            (since.as_secs() as i64, since.subsec_nanos())
        })
}
