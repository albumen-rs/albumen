//! The Albumen benchmark harness.
//!
//! Measures a directory of photographs the way Albumen really handles
//! them: one pack run, one index, thumbnails, then every original
//! decoded back and checked. The numbers feed the expectations table in
//! the root `README.md`, so every number published there must be
//! reproducible from this crate against the corpus in `albumen-corpus`.
//!
//! Run: `cargo run --release -p albumen-bench -- <photos-dir>`.
//! A run writes packs, an index, unpacked copies and thumbnail sidecars
//! into a work directory of its own, and leaves the photos untouched.
//!
//! Timings are one sequential pass, not an average: the report says how
//! long each phase took over the whole corpus. MB means 10^6 bytes.
//! Lepton uses its own internal thread pool; zstd runs at level 3,
//! single-threaded, exactly as ingest runs it. No phase is run twice,
//! because a benchmark that takes twice as long to be more precise
//! about one machine's caches is not what the README needs.
//!
//! Experimental, 0.x, no stability guarantee.

#![forbid(unsafe_code)]
#![warn(missing_docs)]

use std::collections::BTreeMap;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::Instant;

use albumen_codecs::{codec_for, detect::is_precompressed, CodecError};
use albumen_core::{
    index_photos, ingest, rebuild_index, rebuild_thumbnails, sidecar_path, unpack, verify, Index,
    IndexedEntry, IngestItem, IngestOptions, ThumbStore,
};
use albumen_format::CodecId;

/// A photograph in the corpus directory.
#[derive(Debug, Clone)]
pub struct CorpusFile {
    /// The file on disk. Never modified.
    pub path: PathBuf,
    /// The path stored under, relative to the corpus root.
    pub name: String,
    /// Size in bytes.
    pub size: u64,
    /// BLAKE3 of the bytes.
    pub hash: [u8; 32],
    /// What the magic bytes say: `jpeg`, `png`, `gif`, `webp`, `tiff`,
    /// `bmp`, or `other`.
    pub format: &'static str,
}

/// Everything that can go wrong on a run.
#[derive(Debug, thiserror::Error)]
pub enum BenchError {
    /// The corpus directory or the work directory could not be used.
    #[error("{0}")]
    Io(#[from] std::io::Error),
    /// A pack operation failed.
    #[error(transparent)]
    Core(#[from] albumen_core::CoreError),
    /// The index could not be built or read.
    #[error(transparent)]
    Index(#[from] albumen_core::IndexError),
    /// A codec refused or failed on a corpus file.
    #[error(transparent)]
    Codec(#[from] CodecError),
    /// A check that must hold did not: a round trip did not give the
    /// bytes back, or verify did not call a pack healthy, or a corpus
    /// file never reached a pack.
    #[error("{0}")]
    Broken(String),
}

/// What the magic bytes say about a file.
#[must_use]
pub fn detect_format(bytes: &[u8]) -> &'static str {
    if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        "jpeg"
    } else if bytes.starts_with(&[0x89, b'P', b'N', b'G']) {
        "png"
    } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        "gif"
    } else if bytes.len() > 12 && bytes.starts_with(b"RIFF") && &bytes[8..12] == b"WEBP" {
        "webp"
    } else if bytes.starts_with(b"II*\0") || bytes.starts_with(b"MM\0*") {
        "tiff"
    } else if bytes.starts_with(b"BM") {
        "bmp"
    } else {
        "other"
    }
}

fn hash_bytes(bytes: &[u8]) -> [u8; 32] {
    let mut hasher = blake3::Hasher::new();
    hasher.update(bytes);
    let mut out = [0u8; 32];
    out.copy_from_slice(hasher.finalize().as_bytes());
    out
}

/// Reads and hashes every file under `root`, recursively, sorted by the
/// path stored under.
///
/// Hidden files are skipped: they are editor and download leftovers,
/// not photographs.
///
/// # Errors
///
/// If the directory cannot be walked or a file cannot be read.
pub fn inventory(root: &Path) -> Result<Vec<CorpusFile>, BenchError> {
    let mut files = Vec::new();
    walk(root, root, &mut files)?;
    files.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(files)
}

fn walk(root: &Path, dir: &Path, files: &mut Vec<CorpusFile>) -> std::io::Result<()> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        if path.is_dir() {
            walk(root, &path, files)?;
            continue;
        }
        if entry
            .file_name()
            .to_str()
            .is_some_and(|name| name.starts_with('.'))
        {
            continue;
        }
        let mut bytes = Vec::new();
        fs::File::open(&path)?.read_to_end(&mut bytes)?;
        let name = path
            .strip_prefix(root)
            .expect("walk paths come from the root")
            .to_string_lossy()
            .replace('\\', "/");
        files.push(CorpusFile {
            path,
            name,
            size: bytes.len() as u64,
            hash: hash_bytes(&bytes),
            format: detect_format(&bytes),
        });
    }
    Ok(())
}

/// Storage of one file type over the corpus: what went in, what the
/// packs hold, and which codecs did the work.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FormatStats {
    /// The file type, as [`detect_format`] names it.
    pub format: &'static str,
    /// Committed entries of this type, duplicates included.
    pub files: u64,
    /// Distinct hashes of this type among the entries.
    pub distinct: u64,
    /// Sum of the originals' sizes, once per hash.
    pub original_bytes: u64,
    /// Sum of the block payloads, once per hash: entries that share a
    /// block with an earlier entry are not billed twice.
    pub stored_bytes: u64,
    /// Committed entries per codec name (`Stored`, `Zstd`, `Lepton`).
    pub codecs: BTreeMap<String, u64>,
}

impl FormatStats {
    /// Space saved over storing every original as-is, in percent.
    #[must_use]
    pub fn saved_pct(&self) -> f64 {
        saved_pct(self.original_bytes, self.stored_bytes)
    }
}

/// Space saved over storing every original as-is, in percent. Negative
/// when encoding grew the bytes, which a micro-benchmark can honestly
/// report; the pack itself never keeps a bigger encoding. `100.0` when
/// there are no bytes, which never happens in a real report.
#[must_use]
pub fn saved_pct(original: u64, stored: u64) -> f64 {
    if original == 0 {
        return 100.0;
    }
    (i128::from(original) - i128::from(stored)) as f64 * 100.0 / original as f64
}

/// Joins the pack's committed entries against the corpus by hash, and
/// totals them per file type.
///
/// Entries whose hash the corpus does not hold are ignored: a run
/// always packs the corpus it inventoried, so that would mean the
/// caller mixed directories.
#[must_use]
pub fn storage_by_format(corpus: &[CorpusFile], entries: &[IndexedEntry]) -> Vec<FormatStats> {
    let mut formats: BTreeMap<&'static str, FormatStats> = BTreeMap::new();
    let mut formats_by_hash: BTreeMap<[u8; 32], &'static str> = BTreeMap::new();
    let mut counted_hashes: std::collections::HashSet<[u8; 32]> = std::collections::HashSet::new();
    for file in corpus {
        formats_by_hash.entry(file.hash).or_insert(file.format);
    }
    for entry in entries {
        let Some(format) = formats_by_hash.get(&entry.hash) else {
            continue;
        };
        let stats = formats.entry(format).or_insert_with(|| FormatStats {
            format,
            ..FormatStats::default()
        });
        stats.files += 1;
        // Every entry names a block, but entries whose hash the pack
        // already held share that block with the first entry. The
        // original and its stored bytes are counted once per hash;
        // counting them per entry would bill dedupe as storage.
        if counted_hashes.insert(entry.hash) {
            stats.distinct += 1;
            stats.original_bytes += entry.original_length;
            stats.stored_bytes += entry.payload_length;
        }
        let codec = match CodecId::from_u8(entry.codec_id) {
            Some(CodecId::Stored) => "Stored",
            Some(CodecId::Zstd) => "Zstd",
            Some(CodecId::Lepton) => "Lepton",
            None => "unknown",
        };
        *stats.codecs.entry(codec.to_string()).or_insert(0) += 1;
    }
    formats.into_values().collect()
}

/// How long one phase took, and how many original bytes it worked over.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PhaseStat {
    /// The phase: `pack`, `index`, `verify`, `unpack`, `thumbnails`,
    /// `photos`.
    pub name: &'static str,
    /// Seconds, one pass.
    pub seconds: f64,
    /// Original bytes the phase worked over.
    pub original_bytes: u64,
}

impl PhaseStat {
    /// Original MB (10^6) per second.
    #[must_use]
    pub fn mb_per_s(&self) -> f64 {
        if self.seconds <= 0.0 {
            0.0
        } else {
            self.original_bytes as f64 / 1e6 / self.seconds
        }
    }
}

/// Encode and decode time over the corpus for one codec.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct CodecStats {
    /// Files the codec ran over.
    pub files: u64,
    /// Files the codec refused, counted but not timed. Only Lepton can
    /// refuse, and the pack run stored those another way.
    pub refused: u64,
    /// Total encode seconds.
    pub encode_seconds: f64,
    /// Total decode seconds.
    pub decode_seconds: f64,
    /// Sum of the originals' sizes.
    pub original_bytes: u64,
    /// Sum of the encoded sizes.
    pub stored_bytes: u64,
}

impl CodecStats {
    /// Original MB (10^6) per second of encoding.
    #[must_use]
    pub fn encode_mb_per_s(&self) -> f64 {
        if self.encode_seconds <= 0.0 {
            0.0
        } else {
            self.original_bytes as f64 / 1e6 / self.encode_seconds
        }
    }

    /// Original MB (10^6) per second of decoding.
    #[must_use]
    pub fn decode_mb_per_s(&self) -> f64 {
        if self.decode_seconds <= 0.0 {
            0.0
        } else {
            self.original_bytes as f64 / 1e6 / self.decode_seconds
        }
    }

    /// Space saved by encoding, in percent.
    #[must_use]
    pub fn saved_pct(&self) -> f64 {
        saved_pct(self.original_bytes, self.stored_bytes)
    }
}

/// One full run over a corpus directory.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Report {
    /// The corpus, per file type.
    pub storage: Vec<FormatStats>,
    /// How long each phase took.
    pub phases: Vec<PhaseStat>,
    /// Lepton over the corpus's JPEGs.
    pub lepton: CodecStats,
    /// zstd at level 3 over the corpus's files that are neither
    /// precompressed nor JPEG: the files the size contest can help.
    pub zstd: CodecStats,
    /// Files in the corpus inventory.
    pub corpus_files: u64,
    /// Distinct hashes in the corpus inventory.
    pub corpus_distinct: u64,
    /// Sum of the corpus's file sizes.
    pub corpus_bytes: u64,
    /// Committed entries the packs hold.
    pub entries: u64,
    /// Files `unpack` wrote back.
    pub unpacked: u64,
    /// Thumbnails the sidecars hold after the run.
    pub thumbnails: u64,
    /// Entries that are images, and whose thumbnail failed. A run that
    /// reports for the README should have none.
    pub thumbnail_failures: u64,
    /// Rows the index's photo metadata gained.
    pub photo_rows: u64,
    /// When the run happened, verbatim from the caller, for the report
    /// header.
    pub when: String,
}

/// Runs the whole pass over `photo_dir`, doing all work in `work`.
///
/// The photos are never modified. The work directory must be empty or
/// absent; the caller cleans it up.
///
/// # Errors
///
/// If any phase fails, or a check that must hold does not: a codec
/// round trip that did not give the bytes back, verify calling a pack
/// unhealthy, or a corpus file that never reached a pack.
pub fn run(photo_dir: &Path, work: &Path, when: String) -> Result<Report, BenchError> {
    let mut report = Report {
        when,
        ..Report::default()
    };

    // 1. Inventory.
    let corpus = inventory(photo_dir)?;
    report.corpus_files = corpus.len() as u64;
    report.corpus_bytes = corpus.iter().map(|f| f.size).sum();
    let mut hashes: BTreeMap<[u8; 32], ()> = BTreeMap::new();
    for file in &corpus {
        hashes.insert(file.hash, ());
    }
    report.corpus_distinct = hashes.len() as u64;
    if corpus.is_empty() {
        return Err(BenchError::Broken(format!(
            "no photographs under {}",
            photo_dir.display()
        )));
    }

    // 2. Pack once, at the default 64 MiB target.
    let pack_path = work.join("bench.mva");
    let items: Vec<IngestItem> = corpus
        .iter()
        .map(|file| IngestItem {
            source: file.path.clone(),
            stored_as: PathBuf::from(&file.name),
        })
        .collect();
    let pack_start = Instant::now();
    let packed = ingest(&pack_path, &items, IngestOptions::default())?;
    let pack_seconds = pack_start.elapsed().as_secs_f64();
    if !packed.skipped.is_empty() {
        return Err(BenchError::Broken(format!(
            "{} corpus files were not stored: {}",
            packed.skipped.len(),
            packed
                .skipped
                .iter()
                .map(|s| s.name.clone())
                .collect::<Vec<_>>()
                .join(", ")
        )));
    }
    let packs: Vec<PathBuf> = packed.packs.iter().map(|p| p.path.clone()).collect();
    report.phases.push(PhaseStat {
        name: "pack",
        seconds: pack_seconds,
        original_bytes: report.corpus_bytes,
    });

    // 3. Index the packs, then read every committed entry back.
    let index_path = work.join("index.sqlite");
    let index_start = Instant::now();
    rebuild_index(&index_path, &packs)?;
    let entries = Index::open(&index_path)?.entries()?;
    report.phases.push(PhaseStat {
        name: "index",
        seconds: index_start.elapsed().as_secs_f64(),
        original_bytes: report.corpus_bytes,
    });
    report.entries = entries.len() as u64;
    report.storage = storage_by_format(&corpus, &entries);

    // 4. Verify: decode every entry and check its hash.
    let verify_start = Instant::now();
    for pack in &packs {
        let rep = verify(pack)?;
        if !rep.is_healthy() {
            return Err(BenchError::Broken(format!(
                "verify called {} unhealthy: {} failed of {}",
                pack.display(),
                rep.failed(),
                rep.verified()
            )));
        }
    }
    report.phases.push(PhaseStat {
        name: "verify",
        seconds: verify_start.elapsed().as_secs_f64(),
        original_bytes: report.corpus_bytes,
    });

    // 5. Unpack everything back, never overwriting.
    let unpack_dir = work.join("unpacked");
    let unpack_start = Instant::now();
    let mut unpacked = 0u64;
    for pack in &packs {
        let rep = unpack(pack, &unpack_dir)?;
        unpacked += rep.written.len() as u64;
    }
    report.phases.push(PhaseStat {
        name: "unpack",
        seconds: unpack_start.elapsed().as_secs_f64(),
        original_bytes: report.corpus_bytes,
    });
    report.unpacked = unpacked;

    // 6. Thumbnails for every pack.
    let thumb_start = Instant::now();
    let mut thumbnails = 0u64;
    let mut thumb_failures = 0u64;
    for pack in &packs {
        let mut store = ThumbStore::open(&sidecar_path(pack))?;
        let rep = rebuild_thumbnails(pack, &mut store, false)?;
        store.make_whole()?;
        thumbnails += rep.made as u64;
        thumb_failures += rep.failed.len() as u64;
    }
    report.phases.push(PhaseStat {
        name: "thumbnails",
        seconds: thumb_start.elapsed().as_secs_f64(),
        original_bytes: report.corpus_bytes,
    });
    report.thumbnails = thumbnails;
    report.thumbnail_failures = thumb_failures;

    // 7. Photo metadata into the index.
    let photos_start = Instant::now();
    let photos = index_photos(&index_path, &packs, false)?;
    report.phases.push(PhaseStat {
        name: "photos",
        seconds: photos_start.elapsed().as_secs_f64(),
        original_bytes: report.corpus_bytes,
    });
    report.photo_rows = photos.extracted() as u64;

    // 8. Codec detail: Lepton over the JPEGs, zstd over the files that
    //    are neither precompressed nor JPEG.
    report.lepton = bench_lepton(&corpus)?;
    report.zstd = bench_zstd(&corpus)?;

    Ok(report)
}

fn bench_lepton(corpus: &[CorpusFile]) -> Result<CodecStats, BenchError> {
    let mut stats = CodecStats::default();
    let lepton = codec_for(CodecId::Lepton);
    for file in corpus.iter().filter(|f| f.format == "jpeg") {
        let mut bytes = Vec::new();
        fs::File::open(&file.path)?.read_to_end(&mut bytes)?;
        let start = Instant::now();
        let encoded = match lepton.encode(&bytes) {
            Ok(encoded) => encoded,
            Err(CodecError::Refused { .. } | CodecError::NotAJpeg(_)) => {
                stats.refused += 1;
                continue;
            }
            Err(err) => return Err(err.into()),
        };
        stats.encode_seconds += start.elapsed().as_secs_f64();
        let start = Instant::now();
        let decoded = lepton.decode(&encoded)?;
        stats.decode_seconds += start.elapsed().as_secs_f64();
        if decoded != bytes {
            return Err(BenchError::Broken(format!(
                "Lepton round trip did not give the bytes back: {}",
                file.name
            )));
        }
        stats.files += 1;
        stats.original_bytes += bytes.len() as u64;
        stats.stored_bytes += encoded.len() as u64;
    }
    Ok(stats)
}

fn bench_zstd(corpus: &[CorpusFile]) -> Result<CodecStats, BenchError> {
    let mut stats = CodecStats::default();
    let zstd = codec_for(CodecId::Zstd);
    for file in corpus.iter().filter(|f| f.format != "jpeg") {
        let mut bytes = Vec::new();
        fs::File::open(&file.path)?.read_to_end(&mut bytes)?;
        if is_precompressed(&bytes) {
            continue;
        }
        let start = Instant::now();
        let encoded = zstd.encode(&bytes)?;
        stats.encode_seconds += start.elapsed().as_secs_f64();
        let start = Instant::now();
        let decoded = zstd.decode(&encoded)?;
        stats.decode_seconds += start.elapsed().as_secs_f64();
        if decoded != bytes {
            return Err(BenchError::Broken(format!(
                "zstd round trip did not give the bytes back: {}",
                file.name
            )));
        }
        stats.files += 1;
        stats.original_bytes += bytes.len() as u64;
        stats.stored_bytes += encoded.len() as u64;
    }
    Ok(stats)
}

/// Renders the report as markdown, the shape the README table is
/// transcribed from.
#[must_use]
pub fn markdown(report: &Report) -> String {
    use std::fmt::Write as _;
    let mut out = String::new();
    let _ = writeln!(
        out,
        "# Albumen benchmark report\n\nCorpus: {} files, {} distinct, {:.1} MB. \
         Packs: {} committed entries. Unpacked: {} files. Thumbnails: {}. \
         Photo rows: {}.\n\nOne sequential pass, {}.",
        report.corpus_files,
        report.corpus_distinct,
        report.corpus_bytes as f64 / 1e6,
        report.entries,
        report.unpacked,
        report.thumbnails,
        report.photo_rows,
        report.when,
    );
    if report.thumbnail_failures > 0 {
        let _ = writeln!(out, "Thumbnail failures: {}.", report.thumbnail_failures);
    }

    out.push_str("\n## Storage by file type\n\n");
    out.push_str("| Type | Entries | Distinct | Original MB | Stored MB | Saved | Codecs |\n");
    out.push_str("| --- | --- | --- | --- | --- | --- | --- |\n");
    for stats in &report.storage {
        let codecs = stats
            .codecs
            .iter()
            .map(|(name, count)| format!("{name} x{count}"))
            .collect::<Vec<_>>()
            .join(", ");
        let _ = writeln!(
            out,
            "| {} | {} | {} | {:.1} | {:.1} | {:.1}% | {} |",
            stats.format,
            stats.files,
            stats.distinct,
            stats.original_bytes as f64 / 1e6,
            stats.stored_bytes as f64 / 1e6,
            stats.saved_pct(),
            if codecs.is_empty() { "-" } else { &codecs },
        );
    }
    let total_original: u64 = report.storage.iter().map(|s| s.original_bytes).sum();
    let total_stored: u64 = report.storage.iter().map(|s| s.stored_bytes).sum();
    let _ = writeln!(
        out,
        "\nOverall: {:.1} MB -> {:.1} MB, {:.1}% saved.\n",
        total_original as f64 / 1e6,
        total_stored as f64 / 1e6,
        saved_pct(total_original, total_stored),
    );

    out.push_str("## End-to-end phases\n\n");
    out.push_str("| Phase | Seconds | MB/s of originals |\n");
    out.push_str("| --- | --- | --- |\n");
    for phase in &report.phases {
        let _ = writeln!(
            out,
            "| {} | {:.2} | {:.1} |",
            phase.name,
            phase.seconds,
            phase.mb_per_s()
        );
    }

    out.push_str("\n## Codec detail\n");
    out.push_str(&codec_detail_line("Lepton (JPEGs)", &report.lepton));
    out.push('\n');
    out.push_str(&codec_detail_line(
        "zstd level 3 (not precompressed, not JPEG)",
        &report.zstd,
    ));
    out.push('\n');
    out
}

fn codec_detail_line(name: &str, stats: &CodecStats) -> String {
    format!(
        "{name}: {} files ({} refused), encode {:.1} MB/s, decode {:.1} MB/s, \
         saved {:.1}%.",
        stats.files,
        stats.refused,
        stats.encode_mb_per_s(),
        stats.decode_mb_per_s(),
        stats.saved_pct(),
    )
}

/// A 991-byte baseline JPEG, 64x48, gradient: the smallest photograph
/// the tests can pack. Made once with Pillow and frozen here so the
/// tests need no fixtures on disk.
pub const TINY_JPEG: &[u8] = &[
    0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x10, 0x4A, 0x46, 0x49, 0x46, 0x00, 0x01, 0x01, 0x00, 0x00, 0x01,
    0x00, 0x01, 0x00, 0x00, 0xFF, 0xDB, 0x00, 0x43, 0x00, 0x05, 0x03, 0x04, 0x04, 0x04, 0x03, 0x05,
    0x04, 0x04, 0x04, 0x05, 0x05, 0x05, 0x06, 0x07, 0x0C, 0x08, 0x07, 0x07, 0x07, 0x07, 0x0F, 0x0B,
    0x0B, 0x09, 0x0C, 0x11, 0x0F, 0x12, 0x12, 0x11, 0x0F, 0x11, 0x11, 0x13, 0x16, 0x1C, 0x17, 0x13,
    0x14, 0x1A, 0x15, 0x11, 0x11, 0x18, 0x21, 0x18, 0x1A, 0x1D, 0x1D, 0x1F, 0x1F, 0x1F, 0x13, 0x17,
    0x22, 0x24, 0x22, 0x1E, 0x24, 0x1C, 0x1E, 0x1F, 0x1E, 0xFF, 0xDB, 0x00, 0x43, 0x01, 0x05, 0x05,
    0x05, 0x07, 0x06, 0x07, 0x0E, 0x08, 0x08, 0x0E, 0x1E, 0x14, 0x11, 0x14, 0x1E, 0x1E, 0x1E, 0x1E,
    0x1E, 0x1E, 0x1E, 0x1E, 0x1E, 0x1E, 0x1E, 0x1E, 0x1E, 0x1E, 0x1E, 0x1E, 0x1E, 0x1E, 0x1E, 0x1E,
    0x1E, 0x1E, 0x1E, 0x1E, 0x1E, 0x1E, 0x1E, 0x1E, 0x1E, 0x1E, 0x1E, 0x1E, 0x1E, 0x1E, 0x1E, 0x1E,
    0x1E, 0x1E, 0x1E, 0x1E, 0x1E, 0x1E, 0x1E, 0x1E, 0x1E, 0x1E, 0x1E, 0x1E, 0x1E, 0x1E, 0xFF, 0xC0,
    0x00, 0x11, 0x08, 0x00, 0x30, 0x00, 0x40, 0x03, 0x01, 0x22, 0x00, 0x02, 0x11, 0x01, 0x03, 0x11,
    0x01, 0xFF, 0xC4, 0x00, 0x1F, 0x00, 0x00, 0x01, 0x05, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08, 0x09,
    0x0A, 0x0B, 0xFF, 0xC4, 0x00, 0xB5, 0x10, 0x00, 0x02, 0x01, 0x03, 0x03, 0x02, 0x04, 0x03, 0x05,
    0x05, 0x04, 0x04, 0x00, 0x00, 0x01, 0x7D, 0x01, 0x02, 0x03, 0x00, 0x04, 0x11, 0x05, 0x12, 0x21,
    0x31, 0x41, 0x06, 0x13, 0x51, 0x61, 0x07, 0x22, 0x71, 0x14, 0x32, 0x81, 0x91, 0xA1, 0x08, 0x23,
    0x42, 0xB1, 0xC1, 0x15, 0x52, 0xD1, 0xF0, 0x24, 0x33, 0x62, 0x72, 0x82, 0x09, 0x0A, 0x16, 0x17,
    0x18, 0x19, 0x1A, 0x25, 0x26, 0x27, 0x28, 0x29, 0x2A, 0x34, 0x35, 0x36, 0x37, 0x38, 0x39, 0x3A,
    0x43, 0x44, 0x45, 0x46, 0x47, 0x48, 0x49, 0x4A, 0x53, 0x54, 0x55, 0x56, 0x57, 0x58, 0x59, 0x5A,
    0x63, 0x64, 0x65, 0x66, 0x67, 0x68, 0x69, 0x6A, 0x73, 0x74, 0x75, 0x76, 0x77, 0x78, 0x79, 0x7A,
    0x83, 0x84, 0x85, 0x86, 0x87, 0x88, 0x89, 0x8A, 0x92, 0x93, 0x94, 0x95, 0x96, 0x97, 0x98, 0x99,
    0x9A, 0xA2, 0xA3, 0xA4, 0xA5, 0xA6, 0xA7, 0xA8, 0xA9, 0xAA, 0xB2, 0xB3, 0xB4, 0xB5, 0xB6, 0xB7,
    0xB8, 0xB9, 0xBA, 0xC2, 0xC3, 0xC4, 0xC5, 0xC6, 0xC7, 0xC8, 0xC9, 0xCA, 0xD2, 0xD3, 0xD4, 0xD5,
    0xD6, 0xD7, 0xD8, 0xD9, 0xDA, 0xE1, 0xE2, 0xE3, 0xE4, 0xE5, 0xE6, 0xE7, 0xE8, 0xE9, 0xEA, 0xF1,
    0xF2, 0xF3, 0xF4, 0xF5, 0xF6, 0xF7, 0xF8, 0xF9, 0xFA, 0xFF, 0xC4, 0x00, 0x1F, 0x01, 0x00, 0x03,
    0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01,
    0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08, 0x09, 0x0A, 0x0B, 0xFF, 0xC4, 0x00, 0xB5, 0x11, 0x00,
    0x02, 0x01, 0x02, 0x04, 0x04, 0x03, 0x04, 0x07, 0x05, 0x04, 0x04, 0x00, 0x01, 0x02, 0x77, 0x00,
    0x01, 0x02, 0x03, 0x11, 0x04, 0x05, 0x21, 0x31, 0x06, 0x12, 0x41, 0x51, 0x07, 0x61, 0x71, 0x13,
    0x22, 0x32, 0x81, 0x08, 0x14, 0x42, 0x91, 0xA1, 0xB1, 0xC1, 0x09, 0x23, 0x33, 0x52, 0xF0, 0x15,
    0x62, 0x72, 0xD1, 0x0A, 0x16, 0x24, 0x34, 0xE1, 0x25, 0xF1, 0x17, 0x18, 0x19, 0x1A, 0x26, 0x27,
    0x28, 0x29, 0x2A, 0x35, 0x36, 0x37, 0x38, 0x39, 0x3A, 0x43, 0x44, 0x45, 0x46, 0x47, 0x48, 0x49,
    0x4A, 0x53, 0x54, 0x55, 0x56, 0x57, 0x58, 0x59, 0x5A, 0x63, 0x64, 0x65, 0x66, 0x67, 0x68, 0x69,
    0x6A, 0x73, 0x74, 0x75, 0x76, 0x77, 0x78, 0x79, 0x7A, 0x82, 0x83, 0x84, 0x85, 0x86, 0x87, 0x88,
    0x89, 0x8A, 0x92, 0x93, 0x94, 0x95, 0x96, 0x97, 0x98, 0x99, 0x9A, 0xA2, 0xA3, 0xA4, 0xA5, 0xA6,
    0xA7, 0xA8, 0xA9, 0xAA, 0xB2, 0xB3, 0xB4, 0xB5, 0xB6, 0xB7, 0xB8, 0xB9, 0xBA, 0xC2, 0xC3, 0xC4,
    0xC5, 0xC6, 0xC7, 0xC8, 0xC9, 0xCA, 0xD2, 0xD3, 0xD4, 0xD5, 0xD6, 0xD7, 0xD8, 0xD9, 0xDA, 0xE2,
    0xE3, 0xE4, 0xE5, 0xE6, 0xE7, 0xE8, 0xE9, 0xEA, 0xF2, 0xF3, 0xF4, 0xF5, 0xF6, 0xF7, 0xF8, 0xF9,
    0xFA, 0xFF, 0xDA, 0x00, 0x0C, 0x03, 0x01, 0x00, 0x02, 0x11, 0x03, 0x11, 0x00, 0x3F, 0x00, 0xF9,
    0x32, 0xDA, 0xC7, 0xA7, 0x15, 0xA5, 0x6D, 0x63, 0xD3, 0xE5, 0xAD, 0x6B, 0x6B, 0x1E, 0x9C, 0x56,
    0x9D, 0xB5, 0x8F, 0x4F, 0x96, 0xB3, 0x8D, 0x53, 0x2C, 0x16, 0x61, 0xB6, 0xA6, 0x45, 0xB5, 0x8F,
    0x4F, 0x96, 0xB4, 0xED, 0xAC, 0x7A, 0x7C, 0xB5, 0xAD, 0x6D, 0x63, 0xD3, 0xE5, 0xAD, 0x2B, 0x6B,
    0x1F, 0xF6, 0x6B, 0xA2, 0x35, 0x4F, 0xAF, 0xC1, 0x66, 0x1E, 0x66, 0x4D, 0xB5, 0x8F, 0x4F, 0x96,
    0xB4, 0xAD, 0xAC, 0x7A, 0x7C, 0xB5, 0xAD, 0x6D, 0x63, 0xD3, 0x8A, 0xD3, 0xB6, 0xB1, 0xE9, 0xF2,
    0xD7, 0x4C, 0x6A, 0x9F, 0x5F, 0x82, 0xCC, 0x36, 0xD4, 0xC8, 0xB6, 0xB1, 0xE9, 0xF2, 0xD6, 0x95,
    0xB5, 0x8F, 0x4E, 0x2B, 0x5E, 0xDA, 0xC7, 0xA7, 0xCB, 0x5A, 0x56, 0xD6, 0x3D, 0x38, 0xAE, 0x88,
    0xD5, 0x3E, 0xBF, 0x05, 0x98, 0x6D, 0xA9, 0xE5, 0x16, 0xD6, 0x3D, 0x3E, 0x5A, 0xD2, 0xB6, 0xB1,
    0xE9, 0xC5, 0x6B, 0x5B, 0x58, 0xF4, 0xE2, 0xB4, 0xED, 0xAC, 0x7A, 0x71, 0x5F, 0x2B, 0x1A, 0xA7,
    0xF1, 0xC6, 0x0B, 0x30, 0xF3, 0x32, 0x2D, 0xAC, 0x7A, 0x7C, 0xB5, 0xA7, 0x6D, 0x63, 0xD3, 0xE5,
    0xAD, 0x6B, 0x6B, 0x1E, 0x9F, 0x2D, 0x69, 0x5B, 0x58, 0xF4, 0xF9, 0x6B, 0xA2, 0x35, 0x4F, 0xAF,
    0xC1, 0x66, 0x1B, 0x6A, 0x64, 0xDB, 0x58, 0xF4, 0xF9, 0x6B, 0x4A, 0xDA, 0xC7, 0xA7, 0xCB, 0x5A,
    0xD6, 0xD6, 0x3F, 0xEC, 0xD6, 0x95, 0xB5, 0x8F, 0x4E, 0x2B, 0xA6, 0x35, 0x4F, 0xAF, 0xC1, 0x66,
    0x1B, 0x6A, 0x64, 0xDB, 0x58, 0xF4, 0xF9, 0x6B, 0x4A, 0xDA, 0xC7, 0xA7, 0xCB, 0x5A, 0xF6, 0xD6,
    0x3D, 0x3E, 0x5A, 0xD2, 0xB6, 0xB1, 0xE9, 0xF2, 0xD7, 0x44, 0x6A, 0x9F, 0x5F, 0x82, 0xCC, 0x36,
    0xD4, 0xF2, 0x8B, 0x6B, 0x1E, 0x9F, 0x2D, 0x69, 0x5B, 0x58, 0xF4, 0xF9, 0x6B, 0x5A, 0xDA, 0xC7,
    0xA7, 0xCB, 0x5A, 0x76, 0xD6, 0x3D, 0x38, 0xAF, 0x95, 0x8D, 0x53, 0xF8, 0xE3, 0x05, 0x98, 0x79,
    0x99, 0x16, 0xD6, 0x3D, 0x38, 0xAD, 0x3B, 0x6B, 0x1E, 0x9F, 0x2D, 0x6B, 0x5B, 0x58, 0xF4, 0xE2,
    0xB4, 0xAD, 0xAC, 0x7A, 0x7C, 0xB5, 0xD3, 0x1A, 0xA7, 0xD7, 0xE0, 0xB3, 0x0D, 0xB5, 0x32, 0x6D,
    0xAC, 0x7A, 0x7C, 0xB5, 0xA5, 0x6D, 0x63, 0xD3, 0xE5, 0xAD, 0x6B, 0x6B, 0x1E, 0x9F, 0x2D, 0x69,
    0x5B, 0x58, 0xFF, 0x00, 0xB3, 0x5D, 0x11, 0xAA, 0x7D, 0x86, 0x0B, 0x30, 0xDB, 0x53, 0x26, 0xDA,
    0xC7, 0xA7, 0xCB, 0x5A, 0x56, 0xD6, 0x3D, 0x3E, 0x5A, 0xD7, 0xB6, 0xB1, 0xE9, 0xC5, 0x69, 0x5B,
    0x58, 0xF4, 0xF9, 0x6B, 0xA2, 0x35, 0x4F, 0xAF, 0xC1, 0x66, 0x1B, 0x6A, 0x7F, 0xFF, 0xD9,
];

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_root(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("albumen-bench-test-{}", name));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn write_png(path: &Path) {
        image::DynamicImage::new_rgb8(16, 16)
            .save_with_format(path, image::ImageFormat::Png)
            .unwrap();
    }

    #[test]
    fn format_detection_from_magic() {
        assert_eq!(detect_format(TINY_JPEG), "jpeg");
        assert_eq!(detect_format(b"\x89PNG\r\n\x1a\nrest"), "png");
        assert_eq!(detect_format(b"GIF89a......."), "gif");
        assert_eq!(detect_format(b"GIF87a......."), "gif");
        let webp = b"RIFF\x00\x00\x00\x00WEBPVP8 ".to_vec();
        assert_eq!(detect_format(&webp), "webp");
        let riff_other = b"RIFF\x00\x00\x00\x00ABCDVP8 ".to_vec();
        assert_eq!(detect_format(&riff_other), "other");
        assert_eq!(detect_format(b"RIFFshort"), "other");
        assert_eq!(detect_format(b"II*\0rest"), "tiff");
        assert_eq!(detect_format(b"MM\0*rest"), "tiff");
        assert_eq!(detect_format(b"BM\xff\xffrest"), "bmp");
        assert_eq!(detect_format(b"no magic at all"), "other");
    }

    #[test]
    fn inventory_hashes_and_dedupes() {
        let root = temp_root("inventory");
        fs::write(root.join("photo.jpg"), TINY_JPEG).unwrap();
        fs::write(root.join("same-bytes.jpg"), TINY_JPEG).unwrap();
        write_png(&root.join("photo.png"));
        fs::create_dir(root.join("nested")).unwrap();
        fs::write(root.join("nested").join("deeper.jpg"), TINY_JPEG).unwrap();
        fs::write(root.join(".hidden"), b"leftover").unwrap();

        let files = inventory(&root).unwrap();
        assert_eq!(files.len(), 4, "the hidden file is skipped");
        assert_eq!(files.iter().filter(|f| f.format == "jpeg").count(), 3);
        assert_eq!(files.iter().filter(|f| f.format == "png").count(), 1);
        let hashes: std::collections::HashSet<_> = files.iter().map(|f| f.hash).collect();
        assert_eq!(hashes.len(), 2, "jpeg bytes repeat three times, png once");
        assert_eq!(files[0].name, "nested/deeper.jpg", "sorted by stored path");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn storage_totals_join_entries_to_formats() {
        let root = temp_root("storage");
        fs::write(root.join("a.jpg"), TINY_JPEG).unwrap();
        fs::write(root.join("b.jpg"), TINY_JPEG).unwrap();
        let corpus = inventory(&root).unwrap();
        let hash = corpus[0].hash;
        let entry = |copies: usize, payload: u64, codec: u8, name: &[u8]| IndexedEntry {
            hash,
            pack: PathBuf::from("nowhere.mva"),
            frame_offset: 0,
            payload_length: payload,
            original_length: TINY_JPEG.len() as u64,
            codec_id: codec,
            name: name.to_vec(),
            name_encoding: 0,
            copies,
        };
        // Two corpus files with identical bytes: the second entry shares
        // the first's block, and the hash is counted once.
        let stats = storage_by_format(
            &corpus,
            &[entry(2, 900, 2, b"a.jpg"), entry(2, 900, 2, b"b.jpg")],
        );
        assert_eq!(stats.len(), 1);
        let jpeg = &stats[0];
        assert_eq!(jpeg.format, "jpeg");
        assert_eq!(jpeg.files, 2, "both entries counted");
        assert_eq!(jpeg.distinct, 1, "one hash");
        assert_eq!(
            jpeg.original_bytes,
            TINY_JPEG.len() as u64,
            "the original is counted once"
        );
        assert_eq!(jpeg.stored_bytes, 900, "the shared block is billed once");
        assert_eq!(jpeg.codecs.get("Lepton"), Some(&2), "both entries ran it");
        // A single ordinary entry.
        let stats = storage_by_format(&corpus, &[entry(1, 900, 2, b"a.jpg")]);
        let jpeg = &stats[0];
        assert_eq!(jpeg.files, 1);
        assert_eq!(jpeg.distinct, 1);
        assert_eq!(jpeg.original_bytes, TINY_JPEG.len() as u64);
        assert_eq!(jpeg.stored_bytes, 900);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn a_full_run_over_synthetic_photos_stores_and_reads_back() {
        let root = temp_root("run-photos");
        fs::write(root.join("tiny.jpg"), TINY_JPEG).unwrap();
        write_png(&root.join("tiny.png"));
        let work = temp_root("run-work");
        let report = run(&root, &work, "test".to_string()).unwrap();

        assert_eq!(report.corpus_files, 2);
        assert_eq!(report.corpus_distinct, 2);
        assert_eq!(report.entries, 2, "each distinct original one entry");
        assert_eq!(report.unpacked, 2);
        assert_eq!(
            report.thumbnail_failures, 0,
            "no thumbnail may fail silently"
        );
        assert!(
            report.thumbnails == 2,
            "the JPEG and the flat PNG both get a thumbnail (report: {:?}, storage: {:?})",
            report,
            report.storage,
        );
        assert!(report.phases.iter().all(|p| p.seconds >= 0.0));
        let jpeg = report
            .storage
            .iter()
            .find(|s| s.format == "jpeg")
            .expect("jpeg packed");
        assert_eq!(jpeg.original_bytes, TINY_JPEG.len() as u64);
        assert!(
            jpeg.codecs.contains_key("Lepton") || jpeg.codecs.contains_key("Zstd"),
            "a tiny JPEG goes to Lepton or the zstd contest, got {:?}",
            jpeg.codecs
        );
        // A flat 16x16 PNG grows under zstd, so the pack stores it as-is.
        let png = report.storage.iter().find(|s| s.format == "png").unwrap();
        assert_eq!(png.codecs.get("Stored"), Some(&1), "got {:?}", png.codecs);

        let text = markdown(&report);
        assert!(text.contains("# Albumen benchmark report"));
        assert!(text.contains("| jpeg |"));
        assert!(text.contains("| pack |"));
        assert!(text.contains("Lepton (JPEGs)"));
        let _ = fs::remove_dir_all(&root);
        let _ = fs::remove_dir_all(&work);
    }

    #[test]
    fn an_empty_corpus_is_reported_not_panicked() {
        let root = temp_root("empty");
        let work = temp_root("empty-work");
        let err = run(&root, &work, "test".to_string()).unwrap_err();
        assert!(err.to_string().contains("no photographs"));
        let _ = fs::remove_dir_all(&root);
        let _ = fs::remove_dir_all(&work);
    }
}
