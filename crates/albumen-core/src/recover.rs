//! Recovering originals from a damaged pack.
//!
//! This is the recovery procedure of `spec/SPEC.md` section 10. It is used
//! when the log is damaged: the walk stops at the first bad frame, and
//! everything after it is unreachable to `unpack`.
//!
//! The rule throughout: **the hash recorded in an entry is the proof.** An
//! original is written only if decoding gives bytes with exactly that BLAKE3
//! hash and size. A frame found by scanning cannot prove it was ever
//! committed, so what it yields is reported separately as *commit
//! unverified*. Recovery never merges it silently with committed entries.

use std::fs;
use std::path::{Path, PathBuf};

use albumen_format::{classify, Entry, ItemType, TypeClass};

use crate::names::{destination_for, display_name};
use crate::verify::restore;
use crate::{CoreError, PackReader};

/// What the user asked recovery to do.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RecoverOptions {
    /// Skip frames of an unknown critical type instead of stopping. Off by
    /// default. A future critical type may mean "this entry was deleted", so
    /// skipping it can bring back entries the user removed.
    pub ignore_critical: bool,
}

/// One entry's outcome.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Recovered {
    /// The original's path as stored, for display.
    pub name: String,
    /// Where the file was written, if it was.
    pub written: Option<PathBuf>,
    /// Whether a validated commit record covers this entry.
    pub committed: bool,
    /// Why it was not written, if it was not.
    pub problem: Option<String>,
}

/// What a recovery did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RecoverReport {
    /// Every entry recovery considered, committed ones first.
    pub entries: Vec<Recovered>,
    /// Where the log is damaged, if it is.
    pub damage: Option<String>,
    /// Frames of an unknown critical type that were skipped because
    /// `ignore_critical` was set.
    pub skipped_critical: usize,
    /// Recovery stopped at a frame of an unknown critical type. Nothing
    /// after it was reached.
    pub stopped_at_critical: Option<u64>,
}

impl RecoverReport {
    /// Entries that were written.
    #[must_use]
    pub fn written(&self) -> usize {
        self.entries.iter().filter(|e| e.written.is_some()).count()
    }

    /// Written entries whose commit could not be verified.
    #[must_use]
    pub fn unverified(&self) -> usize {
        self.entries
            .iter()
            .filter(|e| e.written.is_some() && !e.committed)
            .count()
    }

    /// Entries that were not written.
    #[must_use]
    pub fn failed(&self) -> usize {
        self.entries.iter().filter(|e| e.written.is_none()).count()
    }
}

/// Extracts every original it can from a pack into `dest`.
///
/// Committed entries come first, exactly as `unpack` would treat them. Then,
/// if the log is damaged, the bytes after the damage are scanned for intact
/// frames at their true offsets, and any entries found there are recovered
/// too, marked as commit-unverified. Each file is written only after it has
/// decoded to its recorded hash and size. An existing file is never
/// overwritten.
///
/// # Errors
///
/// If the pack cannot be opened or `dest` cannot be created. A single entry
/// that cannot be recovered is not an error: it is in the report.
pub fn recover(
    pack: &Path,
    dest: &Path,
    options: RecoverOptions,
) -> Result<RecoverReport, CoreError> {
    fs::create_dir_all(dest)?;
    let mut reader = PackReader::open(pack)?;
    let contents = reader.read_to_end()?;
    let mut report = RecoverReport {
        damage: contents.damage.map(|err| err.to_string()),
        ..RecoverReport::default()
    };

    // Committed entries, then those of an interrupted commit that were read
    // whole before the damage.
    let mut candidates: Vec<(Entry, bool)> = contents
        .entries
        .iter()
        .cloned()
        .map(|entry| (entry, true))
        .collect();
    candidates.extend(contents.pending.iter().cloned().map(|entry| (entry, false)));

    if let Some(damage) = contents.damage {
        let from = damage.offset().unwrap_or(contents.committed_end);
        let found = scan_past_damage(&mut reader, from, options, &mut report)?;
        candidates.extend(found.into_iter().map(|entry| (entry, false)));
    }

    for (entry, committed) in candidates {
        let name = display_name(&entry);
        let outcome = restore(&mut reader, &entry).and_then(|bytes| {
            if bytes.len() as u64 != entry.original_size
                || blake3::hash(&bytes).as_bytes() != &entry.original_blake3
            {
                // Nothing that does not match its recorded hash is written.
                return Ok(None);
            }
            let path = destination_for(&entry, dest)?;
            crate::verify::write_new(&path, &bytes, &entry)?;
            Ok(Some(path))
        });
        let (written, problem) = match outcome {
            Ok(Some(path)) => (Some(path), None),
            Ok(None) => (
                None,
                Some("it does not match its recorded hash; not written".to_string()),
            ),
            Err(err) => (None, Some(err.to_string())),
        };
        report.entries.push(Recovered {
            name,
            written,
            committed,
            problem,
        });
    }
    Ok(report)
}

/// Walks the frames after the damage and returns every entry found there.
///
/// Sequential reading is impossible after the damage, so this alternates
/// between reading frame to frame and scanning for the next frame whose
/// header is valid at its true offset.
fn scan_past_damage<R: std::io::Read + std::io::Seek>(
    reader: &mut PackReader<R>,
    from: u64,
    options: RecoverOptions,
    report: &mut RecoverReport,
) -> Result<Vec<Entry>, CoreError> {
    let mut found = Vec::new();
    let mut pos = from;
    while let Some(header) = reader.next_frame_header(pos)? {
        match classify(header.item_type) {
            // Not a frame at all: the bytes only looked like one.
            TypeClass::Invalid => {
                pos = header.offset + 1;
                continue;
            }
            TypeClass::Critical => {
                if !options.ignore_critical {
                    // A critical type this reader does not know may change
                    // what the entries after it mean. Stop here.
                    report.stopped_at_critical = Some(header.offset);
                    break;
                }
                report.skipped_critical += 1;
                pos = skip(reader, header.offset)?;
                continue;
            }
            TypeClass::Ancillary => {
                pos = skip(reader, header.offset)?;
                continue;
            }
            TypeClass::Known(ItemType::Block | ItemType::CommitRecord | ItemType::UserData) => {
                // Verified by `frame_at`, then not needed here: an entry
                // names its block by offset, and `restore` reads it. User
                // data says nothing about any entry, so it is stepped over.
                match reader.frame_at(header.offset) {
                    Ok(frame) => pos = header.offset + frame.frame_len as u64,
                    Err(_) => pos = header.offset + 1,
                }
            }
            TypeClass::Known(ItemType::Entry) => match reader.frame_at(header.offset) {
                Ok(frame) => match Entry::decode(&frame.payload) {
                    Ok(entry) => {
                        found.push(entry);
                        pos = header.offset + frame.frame_len as u64;
                    }
                    Err(_) => pos = header.offset + 1,
                },
                Err(_) => pos = header.offset + 1,
            },
        }
    }
    Ok(found)
}

/// Steps over a frame that is skipped: reads it to verify it, and returns
/// the offset just past it. If it is not whole, the scan resumes one byte
/// after its header.
fn skip<R: std::io::Read + std::io::Seek>(
    reader: &mut PackReader<R>,
    at: u64,
) -> Result<u64, CoreError> {
    Ok(match reader.frame_at(at) {
        Ok(frame) => at + frame.frame_len as u64,
        Err(_) => at + 1,
    })
}
