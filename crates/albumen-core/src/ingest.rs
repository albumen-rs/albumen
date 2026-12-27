//! Ingest: adding original files to a pack.
//!
//! The rules, each of which exists to protect a photograph:
//!
//! - An input file is **never** modified or deleted.
//! - A file whose BLAKE3 hash is already in the pack is not stored again.
//!   It gets a second entry naming the existing block.
//! - Nothing is stored until it has been decoded again and found identical
//!   to the original. A codec that cannot do that is not used.
//! - A file is compressed only if that makes it smaller. A JPEG is tried
//!   with Lepton first; one Lepton refuses, and every other file, gets zstd
//!   if that makes it smaller. A file already in a compressed format (PNG,
//!   WebP, HEIC, AVIF, video) is not tried at all.
//! - A file that cannot be stored is skipped and reported, with its name.
//!   One bad file never stops an import.
//! - A commit is never left half done. Entries are committed whenever one
//!   more could make the commit too large for the log, and once more at the
//!   end. If the process dies, the pack holds whole commits and nothing else.
//! - A full pack is left alone. The next original goes into the next pack of
//!   the same name: `photos.mva`, `photos-1.mva`, `photos-2.mva`.
//! - A pack is never stored in itself or in another pack of its sequence.

use std::collections::HashMap;
use std::fs;
use std::io;
use std::path::{Component, Path, PathBuf};
use std::time::UNIX_EPOCH;

use albumen_codecs::{codec_for, is_precompressed, Codec, Lepton, Zstd};
use albumen_format::{
    CodecId, Entry, MAX_BLOCK_PAYLOAD_LEN, MAX_CODEC_PARAMS_LEN, MAX_COMMITTED_ENTRIES,
    MAX_ENTRY_PAYLOAD_LEN, MAX_PENDING_ENTRIES_BYTES,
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
    /// Start the next pack once the current one has grown past this. A
    /// single original may exceed it, in a pack of its own.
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

/// What an ingest wrote to one pack.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PackReport {
    /// The pack.
    pub path: PathBuf,
    /// Whether this ingest created the pack.
    pub created: bool,
    /// Originals stored, with a block of their own.
    pub added: u64,
    /// Originals that were already in this pack and got a second entry.
    pub deduplicated: u64,
    /// Bytes of the originals that were added.
    pub original_bytes: u64,
    /// Encoded bytes of the originals that were added.
    pub stored_bytes: u64,
    /// Set when opening the pack removed a torn tail: where it was saved.
    pub rescued_tail: Option<PathBuf>,
    /// Set when a flush on this volume had to fall back.
    pub reduced_durability: Option<String>,
    /// The ingest left this pack because it was full, and went on to the
    /// next one.
    pub closed: bool,
}

/// What an ingest did.
///
/// An ingest never leaves a file out because a pack was full: it starts the
/// next pack instead. [`IngestReport::skipped`] holds only files that could
/// not be stored at all.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct IngestReport {
    /// The packs written to, in the order the ingest went through them. The
    /// first is the pack that was asked for.
    pub packs: Vec<PackReport>,
    /// Files that were not added.
    pub skipped: Vec<Skipped>,
}

/// What an existing entry contributes to dedupe: where its block is.
#[derive(Clone, Copy)]
struct Existing {
    block_offset: u64,
    codec: CodecId,
}

/// An original that passed every check and is ready to be written.
struct Prepared {
    codec: CodecId,
    params: Vec<u8>,
    encoded: Vec<u8>,
    /// What the block frame will hold: codec, params, and the bytes.
    payload_len: usize,
}

/// The pack at `index` in the sequence that starts at `first`.
///
/// Index 0 is `first` itself. Index 1 is `photos-1.mva` when `first` is
/// `photos.mva`.
fn pack_at(first: &Path, index: u32) -> Result<PathBuf, CoreError> {
    if index == 0 {
        return Ok(first.to_path_buf());
    }
    let stem = first
        .file_stem()
        .ok_or_else(|| io::Error::other("the pack path has no file name"))?;
    let mut name = stem.to_os_string();
    name.push(format!("-{index}"));
    if let Some(extension) = first.extension() {
        name.push(".");
        name.push(extension);
    }
    Ok(first.with_file_name(name))
}

/// A pack opened for an ingest.
struct Opened {
    /// Index of the pack in its sequence. 0 is the pack that was asked for.
    index: u32,
    writer: PackWriter,
    /// Every original the pack already holds.
    known: HashMap<[u8; 32], Existing>,
    /// Whether the pack was just created.
    created: bool,
}

/// Whether `path` is the pack `first` or a later pack in its sequence.
///
/// Packs are named by the rule in [`pack_at`], and an import is often run
/// over a folder that holds them. Such a file is never an original to store.
/// Only a file with exactly such a name, in the same folder, counts: another
/// extension, a leading zero, or any other difference makes it an ordinary
/// file.
#[must_use]
pub fn is_pack_in_sequence(first: &Path, path: &Path) -> bool {
    if !same_folder(first, path) {
        return false;
    }
    let stem = first.file_stem().map(|s| s.to_string_lossy());
    let name = path.file_stem().map(|s| s.to_string_lossy());
    let (Some(stem), Some(name)) = (stem, name) else {
        return false;
    };
    let Some(rest) = name.strip_prefix(stem.as_ref()) else {
        return false;
    };
    let named_like_a_pack = rest.is_empty() || rest.strip_prefix('-').is_some_and(is_number);
    named_like_a_pack && path.extension() == first.extension()
}

/// A number as [`pack_at`] writes it: digits only, and no leading zero.
fn is_number(text: &str) -> bool {
    !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit()) && !text.starts_with('0')
}

/// Whether two paths are in the same folder, going by what each of them says.
fn same_folder(a: &Path, b: &Path) -> bool {
    fn folder(path: &Path) -> Option<Vec<Component<'_>>> {
        path.parent().map(|parent| {
            parent
                .components()
                .filter(|c| *c != Component::CurDir)
                .collect()
        })
    }
    matches!((folder(a), folder(b)), (Some(a), Some(b)) if a == b)
}

/// Opens the first pack from `from` on that does not exist or still has
/// room.
///
/// A pack has room while it is under `target_bytes` and under the entry
/// cap. So a later run of the same command goes on where the last one
/// stopped, and never writes to a pack after one that still has room.
fn open_with_room(first: &Path, from: u32, target_bytes: u64) -> Result<Opened, CoreError> {
    for index in from.. {
        let path = pack_at(first, index)?;
        if !path.exists() {
            let writer = PackWriter::create(&path)?;
            return Ok(Opened {
                index,
                writer,
                known: HashMap::new(),
                created: true,
            });
        }
        let contents = PackReader::open(&path)?.read_to_end()?;
        let full = contents.committed_end >= target_bytes
            || contents.entries.len() >= MAX_COMMITTED_ENTRIES;
        if full {
            continue;
        }
        let mut known = HashMap::new();
        for entry in &contents.entries {
            known.insert(
                entry.original_blake3,
                Existing {
                    block_offset: entry.block_offset,
                    codec: entry.codec,
                },
            );
        }
        let writer = PackWriter::open(&path)?;
        return Ok(Opened {
            index,
            writer,
            known,
            created: false,
        });
    }
    Err(CoreError::Io(io::Error::other(
        "no pack in the sequence has room",
    )))
}

/// Adds files to a pack, starting the next pack in its sequence whenever
/// one is full.
///
/// A pack is full at its target size or at the entry cap. An original goes
/// into the next pack when the current one is at its target. A duplicate
/// stays with the block it names until that pack reaches its entry cap,
/// since an entry can only name a block in its own pack.
///
/// # Errors
///
/// If no pack can be created or opened, or if a commit fails. A file that
/// cannot be stored is not an error: it is in [`IngestReport::skipped`].
pub fn ingest(
    pack: &Path,
    items: &[IngestItem],
    options: IngestOptions,
) -> Result<IngestReport, CoreError> {
    let mut session = Session::start(pack, options.target_bytes)?;
    session.add(items)?;
    session.finish()
}

/// One ingest, on the pack it is writing now.
struct Session<'a> {
    /// The pack that was asked for.
    first: &'a Path,
    /// Index of the pack being written. 0 is `first`.
    index: u32,
    target_bytes: u64,
    writer: PackWriter,
    /// Every original this pack holds.
    known: HashMap<[u8; 32], Existing>,
    /// Whether anything was written to this pack since it was opened. Only
    /// such a pack can be at its target: one that was just opened had room.
    /// So an original larger than the target gets a pack of its own, not an
    /// endless run of empty packs.
    wrote_here: bool,
    current: PackReport,
    packs: Vec<PackReport>,
    skipped: Vec<Skipped>,
}

impl<'a> Session<'a> {
    fn start(first: &'a Path, target_bytes: u64) -> Result<Self, CoreError> {
        let opened = open_with_room(first, 0, target_bytes)?;
        Ok(Self {
            current: Self::report_for(first, &opened)?,
            first,
            index: opened.index,
            target_bytes,
            writer: opened.writer,
            known: opened.known,
            wrote_here: false,
            packs: Vec::new(),
            skipped: Vec::new(),
        })
    }

    /// The report for a pack that was just opened.
    fn report_for(first: &Path, opened: &Opened) -> Result<PackReport, CoreError> {
        Ok(PackReport {
            path: pack_at(first, opened.index)?,
            created: opened.created,
            rescued_tail: opened.writer.rescued_tail().map(Path::to_path_buf),
            reduced_durability: opened.writer.reduced_durability().map(|e| e.to_string()),
            ..PackReport::default()
        })
    }

    fn add(&mut self, items: &[IngestItem]) -> Result<(), CoreError> {
        for item in items {
            let name = item.stored_as.to_string_lossy().into_owned();
            if is_pack_in_sequence(self.first, &item.source) {
                self.skip(
                    name,
                    "it is a pack in the sequence being written, so it is never added".into(),
                );
                continue;
            }
            let (name_bytes, encoding) = match path_to_name(&item.stored_as) {
                Ok(name) => name,
                Err(err) => {
                    self.skip(name, err.to_string());
                    continue;
                }
            };
            let original = match fs::read(&item.source) {
                Ok(bytes) => bytes,
                Err(err) => {
                    self.skip(
                        name,
                        format!("cannot read {}: {err}", item.source.display()),
                    );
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

            // Check the file before looking for a pack, so that one that
            // cannot be kept starts no empty pack.
            let duplicate = self.known.contains_key(&digest);
            let mut prepared = None;
            if !duplicate {
                match prepare(&original, &digest) {
                    Ok(ready) => prepared = Some(ready),
                    Err(reason) => {
                        self.skip(name, reason);
                        continue;
                    }
                }
            }
            let full = if duplicate {
                self.at_entry_cap()
            } else {
                self.reached_target()
            };
            if full {
                self.rollover()?;
            }

            let Some(existing) = self.known.get(&digest).copied() else {
                let ready = match prepared {
                    Some(ready) => ready,
                    // A duplicate whose pack was full. Its block is in that
                    // pack, so here it is an original of its own.
                    None => match prepare(&original, &digest) {
                        Ok(ready) => ready,
                        Err(reason) => {
                            self.skip(name, reason);
                            continue;
                        }
                    },
                };
                if !self.add_original(&entry, &name, ready)? {
                    break;
                }
                continue;
            };

            let entry = Entry {
                block_offset: existing.block_offset,
                codec: existing.codec,
                ..entry.clone()
            };
            if let Err(err) = self.writer.add_entry(&entry) {
                // The checks above should make `TooManyEntries` impossible.
                self.skip(name, format!("cannot add the entry: {err}"));
                break;
            }
            self.current.deduplicated += 1;
            self.wrote_here = true;
            self.commit_if_needed()?;
        }
        Ok(())
    }

    /// Writes the block and the entry of an original that is ready. Returns
    /// whether the ingest can go on: it cannot after a failed write.
    fn add_original(
        &mut self,
        entry: &Entry,
        name: &str,
        ready: Prepared,
    ) -> Result<bool, CoreError> {
        let Prepared {
            codec,
            params,
            encoded,
            payload_len,
        } = ready;
        let block_offset = match self.writer.add_block(codec, &params, &encoded) {
            Ok(offset) => offset,
            Err(err) => {
                // The writer is poisoned. Stop; the final commit will fail
                // and the pack stays as it was.
                self.skip(name.to_owned(), format!("cannot write the block: {err}"));
                return Ok(false);
            }
        };
        let entry = Entry {
            block_offset,
            codec,
            ..entry.clone()
        };
        match self.writer.add_entry(&entry) {
            Ok(_) => {
                self.current.added += 1;
                self.current.original_bytes += entry.original_size;
                self.current.stored_bytes += payload_len as u64;
                self.known.insert(
                    entry.original_blake3,
                    Existing {
                        block_offset,
                        codec,
                    },
                );
            }
            // The checks above should make `TooManyEntries` impossible.
            Err(err) => self.skip(name.to_owned(), format!("cannot add the entry: {err}")),
        }
        self.wrote_here = true;
        self.commit_if_needed()?;
        Ok(true)
    }

    /// Whether one more entry would push this pack past the entry cap.
    fn at_entry_cap(&self) -> bool {
        self.writer.committed_entries() + self.writer.pending_entries() >= MAX_COMMITTED_ENTRIES
    }

    /// Whether this pack is at its target size.
    fn reached_target(&self) -> bool {
        self.wrote_here && self.writer.offset() >= self.target_bytes
    }

    /// Commits when one more entry could make this commit hold more entry
    /// payload than the log allows. The walk treats such a commit as damage.
    fn commit_if_needed(&mut self) -> Result<(), CoreError> {
        if self.writer.pending_entries() > 0
            && self.writer.pending_entry_bytes() + MAX_ENTRY_PAYLOAD_LEN as usize
                > MAX_PENDING_ENTRIES_BYTES
        {
            self.writer.commit()?;
        }
        Ok(())
    }

    /// Commits the current pack and opens the next one with room.
    fn rollover(&mut self) -> Result<(), CoreError> {
        if self.writer.pending_entries() > 0 {
            self.writer.commit()?;
        }
        self.current.closed = true;
        self.close_pack();

        let opened = open_with_room(self.first, self.index + 1, self.target_bytes)?;
        self.current = Self::report_for(self.first, &opened)?;
        self.index = opened.index;
        self.writer = opened.writer;
        self.known = opened.known;
        self.wrote_here = false;
        Ok(())
    }

    /// Ends the report of the current pack with what its writer learned.
    fn close_pack(&mut self) {
        if self.current.reduced_durability.is_none() {
            self.current.reduced_durability =
                self.writer.reduced_durability().map(|e| e.to_string());
        }
        self.packs.push(std::mem::take(&mut self.current));
    }

    fn skip(&mut self, name: String, reason: String) {
        self.skipped.push(Skipped { name, reason });
    }

    fn finish(mut self) -> Result<IngestReport, CoreError> {
        if self.writer.pending_entries() > 0 {
            self.writer.commit()?;
        }
        self.close_pack();
        Ok(IngestReport {
            packs: self.packs,
            skipped: self.skipped,
        })
    }
}

/// Checks that an original can be stored, and prepares its block: the codec
/// is chosen here, and trusted only after decoding back. Returns why the
/// file cannot be kept, if it cannot.
fn prepare(original: &[u8], digest: &[u8; 32]) -> Result<Prepared, String> {
    let (codec, params, encoded) = encode_best(original);
    let payload_len = 2 + params.len() + encoded.len();
    if payload_len as u64 > u64::from(MAX_BLOCK_PAYLOAD_LEN) {
        return Err(format!(
            "the file is too large for one block ({payload_len} bytes encoded)"
        ));
    }
    let round_trip = codec_for(codec).decode(&encoded).ok().is_some_and(|bytes| {
        bytes.len() == original.len() && blake3::hash(&bytes).as_bytes() == digest
    });
    if !round_trip {
        // Never store bytes that do not come back as the original.
        return Err(format!("codec {codec} did not reproduce the file"));
    }
    Ok(Prepared {
        codec,
        params,
        encoded,
        payload_len,
    })
}

/// Chooses the smallest of what the codecs can make of a file.
///
/// A JPEG is tried with Lepton first. A JPEG Lepton refuses, and every other
/// file, is encoded with zstd and keeps it only if it made the file smaller;
/// otherwise the original bytes are stored unchanged. A file that is already
/// in a compressed format is not tried: zstd would not make it smaller.
fn encode_best(original: &[u8]) -> (CodecId, Vec<u8>, Vec<u8>) {
    let fallback = encode_with_zstd(original);
    if !Lepton::takes(original) {
        return fallback;
    }
    // A refusal is not an error: the file is kept, stored another way.
    match Lepton.encode(original) {
        Ok(encoded) if encoded.len() < fallback.2.len() => (CodecId::Lepton, Vec::new(), encoded),
        _ => fallback,
    }
}

fn encode_with_zstd(original: &[u8]) -> (CodecId, Vec<u8>, Vec<u8>) {
    if is_precompressed(original) {
        return (CodecId::Stored, Vec::new(), original.to_vec());
    }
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

#[cfg(test)]
mod tests {
    use super::is_pack_in_sequence;
    use std::path::Path;

    #[test]
    fn a_pack_and_its_sequence_are_told_apart_from_other_files() {
        let in_sequence = [
            ("photos.mva", "photos.mva"),
            ("photos.mva", "photos-1.mva"),
            ("photos.mva", "photos-250.mva"),
            ("photos.mva", "./photos-1.mva"),
            ("trip.tar.mva", "trip.tar-2.mva"),
            ("photos", "photos-3"),
        ];
        for (first, path) in in_sequence {
            assert!(
                is_pack_in_sequence(Path::new(first), Path::new(path)),
                "{path}"
            );
        }

        // Anything else is an ordinary file, and is added.
        let not_in_sequence = [
            ("photos.mva", "photos-01.mva"),
            ("photos.mva", "photos-.mva"),
            ("photos.mva", "photos-1.mvax"),
            ("photos.mva", "photos-1.txt"),
            ("photos.mva", "photos-1.backup.mva"),
            ("photos.mva", "my-photos-1.mva"),
            ("photos.mva", "photos-1a.mva"),
            ("photos.mva", "PHOTOS-1.mva"),
            ("other/photos.mva", "photos-1.mva"),
            ("a/photos.mva", "b/photos-1.mva"),
            ("photos.mva", ""),
        ];
        for (first, path) in not_in_sequence {
            assert!(
                !is_pack_in_sequence(Path::new(first), Path::new(path)),
                "{path}"
            );
        }
    }
}
