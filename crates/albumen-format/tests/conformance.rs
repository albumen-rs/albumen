//! The frozen conformance vectors of `spec/SPEC.md` section 12.
//!
//! Every `.mva` file in `spec/test-vectors` is replayed and checked against
//! its sidecar. The valid vectors are then put through the mechanical
//! damage suites: truncation at every offset, every single bit flip,
//! same-size frame substitution, and a displaced frame. The same suites run
//! dynamically over a built pack in `replay.rs`; here they run over frozen
//! bytes, so a future or independent implementation can be measured
//! against exactly what version 0 wrote.
//!
//! An error vector's sidecar names the expected outcome as an error class:
//! the token is the `FormatError` variant name without its payload. A
//! vector that is damaged in its log still parses: the class is then the
//! damage reported in [`albumen_format::Replay::damage`].
//!
//! The vectors live in the repository, not in the published crate. When
//! they are absent (a `cargo test` on an unpacked `.crate` file), the
//! suite prints a note and passes without checking anything.

use std::fs;
use std::path::PathBuf;

use albumen_format::{frame_length, replay, FormatError, FILE_HEADER_SIZE};

/// One frame of a clean vector, located in the file.
struct Frame {
    offset: usize,
    len: usize,
}

/// One `entry` line of a sidecar.
struct SideEntry {
    hash: String,
    size: u64,
    name: String,
}

#[derive(Default)]
struct Sidecar {
    header_error: Option<String>,
    damage: Option<String>,
    commits: u64,
    sealed: bool,
    committed_end: u64,
    entries_count: usize,
    entries: Vec<SideEntry>,
    pending: usize,
    user_records: usize,
}

struct Vector {
    name: String,
    bytes: Vec<u8>,
    sidecar: Sidecar,
}

fn vectors_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../spec/test-vectors")
}

/// The token for an error class: the `FormatError` variant name without its
/// payload. Must stay in step with the token list in the vectors' README.
fn error_class(err: &FormatError) -> &'static str {
    match err {
        FormatError::TooShort { .. } => "TooShort",
        FormatError::BadMagic => "BadMagic",
        FormatError::BadHeaderSize(_) => "BadHeaderSize",
        FormatError::UnsupportedVersion(_) => "UnsupportedVersion",
        FormatError::ReaderAffectingFlags(_) => "ReaderAffectingFlags",
        FormatError::BadHeaderChecksum { .. } => "BadHeaderChecksum",
        FormatError::BadFrameMagic { .. } => "BadFrameMagic",
        FormatError::OffsetMismatch { .. } => "OffsetMismatch",
        FormatError::InvalidType { .. } => "InvalidType",
        FormatError::UnknownCritical { .. } => "UnknownCritical",
        FormatError::PayloadTooLarge { .. } => "PayloadTooLarge",
        FormatError::TruncatedFrame { .. } => "TruncatedFrame",
        FormatError::BadPayloadChecksum { .. } => "BadPayloadChecksum",
        FormatError::InvalidEntry { .. } => "InvalidEntry",
        FormatError::InvalidCommitRecord { .. } => "InvalidCommitRecord",
        FormatError::CommitMismatch { .. } => "CommitMismatch",
        FormatError::PendingLimit { .. } => "PendingLimit",
        FormatError::TooManyEntries => "TooManyEntries",
        FormatError::FramesAfterSeal { .. } => "FramesAfterSeal",
        FormatError::InvalidPath(_) => "InvalidPath",
        FormatError::InvalidBlock { .. } => "InvalidBlock",
        FormatError::InvalidNanoseconds(_) => "InvalidNanoseconds",
        FormatError::OptionalFieldTooLong(_) => "OptionalFieldTooLong",
        FormatError::CodecParamsTooLong(_) => "CodecParamsTooLong",
        FormatError::UnknownCodec(_) => "UnknownCodec",
        FormatError::InvalidUserData { .. } => "InvalidUserData",
        FormatError::UserDataOutsideJournal { .. } => "UserDataOutsideJournal",
        FormatError::PackItemInJournal { .. } => "PackItemInJournal",
        FormatError::UserSubjectMismatch { .. } => "UserSubjectMismatch",
        FormatError::UserTextTooLong(_) => "UserTextTooLong",
        FormatError::UserTextHasNul => "UserTextHasNul",
        FormatError::AlbumIdZero => "AlbumIdZero",
        FormatError::ThumbnailTooLong { .. } => "ThumbnailTooLong",
        FormatError::BadThumbnailChecksum => "BadThumbnailChecksum",
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn parse_sidecar(text: &str, name: &str) -> Sidecar {
    let mut sidecar = Sidecar::default();
    let mut seen_format_version = false;
    for line in text.lines() {
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some(rest) = line.strip_prefix("entry ") {
            let mut parts = rest.splitn(3, ' ');
            let hash = parts.next().expect("hash").to_string();
            let size = parts.next().expect("size").parse::<u64>().expect("size");
            let shown_name = parts.next().expect("name").to_string();
            assert_eq!(hash.len(), 64, "{name}: hash is not 64 hex digits");
            sidecar.entries.push(SideEntry {
                hash,
                size,
                name: shown_name,
            });
            continue;
        }
        let (key, value) = line
            .split_once(": ")
            .unwrap_or_else(|| panic!("{name}: not a key or an entry line: {line}"));
        match key {
            "format-version" => {
                assert_eq!(value, "0", "{name}: unknown format version {value}");
                seen_format_version = true;
            }
            "header-error" => {
                if value != "none" {
                    sidecar.header_error = Some(value.to_string());
                }
            }
            "damage" => {
                if value != "none" {
                    sidecar.damage = Some(value.to_string());
                }
            }
            "commits" => sidecar.commits = value.parse().expect("commits"),
            "sealed" => {
                sidecar.sealed = match value {
                    "yes" => true,
                    "no" => false,
                    other => panic!("{name}: sealed is {other}"),
                }
            }
            "committed-end" => sidecar.committed_end = value.parse().expect("committed-end"),
            "entries" => {
                sidecar.entries_count = value.parse::<usize>().expect("entries");
            }
            "pending" => sidecar.pending = value.parse().expect("pending"),
            "user-records" => sidecar.user_records = value.parse().expect("user-records"),
            other => panic!("{name}: unknown sidecar key {other}"),
        }
    }
    assert!(
        seen_format_version,
        "{name}: sidecar does not say its format version"
    );
    assert_eq!(
        sidecar.entries_count,
        sidecar.entries.len(),
        "{name}: entries count does not match the entry lines"
    );
    sidecar
}

fn load_vectors() -> Vec<Vector> {
    let dir = vectors_dir();
    if !dir.is_dir() {
        // The repository carries the vectors; a published crate does not.
        eprintln!(
            "conformance: {} is missing (a published crate ships without \
             the repository's spec folder); skipping",
            dir.display()
        );
        return Vec::new();
    }
    let mut vectors = Vec::new();
    let mut paths: Vec<_> = fs::read_dir(&dir)
        .expect("vectors dir")
        .map(|entry| entry.expect("entry").path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "mva"))
        .collect();
    paths.sort();
    for path in paths {
        let name = path
            .file_stem()
            .expect("stem")
            .to_string_lossy()
            .to_string();
        let sidecar_path = path.with_extension("txt");
        let sidecar_text = fs::read_to_string(&sidecar_path)
            .unwrap_or_else(|err| panic!("{name}: no sidecar: {err}"));
        vectors.push(Vector {
            name,
            bytes: fs::read(&path).expect("vector bytes"),
            sidecar: parse_sidecar(
                &sidecar_text,
                path.file_name().expect("name").to_string_lossy().as_ref(),
            ),
        });
    }
    assert!(
        !vectors.is_empty(),
        "conformance: no vectors found in {}",
        dir.display()
    );
    vectors
}

fn valid_vectors(vectors: &[Vector]) -> Vec<&Vector> {
    vectors
        .iter()
        .filter(|vector| vector.sidecar.header_error.is_none() && vector.sidecar.damage.is_none())
        .collect()
}

/// Walks a clean vector's frames from the file header on.
fn clean_frames(bytes: &[u8]) -> Vec<Frame> {
    let mut frames = Vec::new();
    let mut pos = FILE_HEADER_SIZE;
    while pos < bytes.len() {
        let len = frame_length(&bytes[pos..], pos as u64).expect("vector frames are clean");
        frames.push(Frame { offset: pos, len });
        pos += len;
    }
    assert_eq!(
        pos,
        bytes.len(),
        "vector frames end exactly at the file end"
    );
    frames
}

/// How many entries the pack holds after each commit record. A damaged or
/// truncated variant may only report an entry count from this set.
fn commit_boundaries(bytes: &[u8], frames: &[Frame]) -> Vec<usize> {
    let mut bounds = vec![0usize];
    for frame in frames {
        let is_commit = bytes[frame.offset + 4] == albumen_format::ItemType::CommitRecord.to_u8();
        if !is_commit {
            continue;
        }
        let count = replay(&bytes[..frame.offset + frame.len])
            .expect("prefix replay")
            .entries
            .len();
        bounds.push(count);
    }
    bounds
}

/// The one assertion every damaged variant must satisfy.
fn assert_clean_prefix(
    full: &albumen_format::Replay,
    bounds: &[usize],
    result: &albumen_format::Replay,
    what: &str,
) {
    assert!(
        bounds.contains(&result.entries.len()),
        "{what}: {} committed entries is not a commit boundary",
        result.entries.len()
    );
    assert!(
        (result.commits as usize) < bounds.len(),
        "{what}: {} commits is more than the vector has",
        result.commits
    );
    if result.commits < full.commits {
        assert!(!result.sealed, "{what}: a partial prefix cannot be sealed");
    }
    for (i, entry) in result.entries.iter().enumerate() {
        assert_eq!(
            entry, &full.entries[i],
            "{what}: committed entry {i} differs from the vector's"
        );
    }
    for (i, record) in result.user_records.iter().enumerate() {
        assert_eq!(
            record, &full.user_records[i],
            "{what}: user record {i} differs from the vector's"
        );
    }
}

// --- the suites ------------------------------------------------------------

#[test]
fn every_vector_parses_and_matches_its_sidecar() {
    for vector in load_vectors() {
        let what = vector.name.as_str();
        match replay(&vector.bytes) {
            Err(err) => {
                let expected = vector
                    .sidecar
                    .header_error
                    .unwrap_or_else(|| panic!("{what}: replay refused a vector that is ok"));
                assert_eq!(error_class(&err), expected, "{what}: wrong header error");
            }
            Ok(result) => {
                assert!(
                    vector.sidecar.header_error.is_none(),
                    "{what}: replay accepted a vector that must be refused"
                );
                match (&result.damage, vector.sidecar.damage.as_deref()) {
                    (None, None) => {}
                    (Some(damage), Some(expected)) => {
                        assert_eq!(error_class(damage), expected, "{what}: wrong damage class");
                    }
                    (damage, expected) => {
                        panic!("{what}: damage {damage:?} does not match expected {expected:?}")
                    }
                }
                assert_eq!(result.commits, vector.sidecar.commits, "{what}: commits");
                assert_eq!(result.sealed, vector.sidecar.sealed, "{what}: sealed");
                assert_eq!(
                    result.committed_end, vector.sidecar.committed_end,
                    "{what}: committed_end"
                );
                assert_eq!(
                    result.entries.len(),
                    vector.sidecar.entries.len(),
                    "{what}: entry count"
                );
                assert_eq!(
                    result.pending.len(),
                    vector.sidecar.pending,
                    "{what}: pending"
                );
                assert_eq!(
                    result.user_records.len(),
                    vector.sidecar.user_records,
                    "{what}: user records"
                );
                for (entry, expected) in result.entries.iter().zip(&vector.sidecar.entries) {
                    assert_eq!(
                        hex(&entry.original_blake3),
                        expected.hash,
                        "{what}: hash of {:?}",
                        expected.name
                    );
                    assert_eq!(
                        entry.original_size, expected.size,
                        "{what}: size of {:?}",
                        expected.name
                    );
                    let shown = match std::str::from_utf8(&entry.name) {
                        Ok(text) => text.to_string(),
                        Err(_) => format!("hex:{}", hex(&entry.name)),
                    };
                    assert_eq!(shown, expected.name, "{what}: name");
                }
            }
        }
    }
}

#[test]
fn truncation_at_every_offset_leaves_a_clean_prefix() {
    for vector in valid_vectors(&load_vectors()) {
        let full = replay(&vector.bytes).expect("replay");
        let frames = clean_frames(&vector.bytes);
        let ends: Vec<usize> = frames.iter().map(|f| f.offset + f.len).collect();
        let bounds = commit_boundaries(&vector.bytes, &frames);
        let len = vector.bytes.len();
        for cut in 0..=len {
            let what = format!("{} cut {cut}", vector.name);
            let result = replay(&vector.bytes[..cut]);
            if cut < FILE_HEADER_SIZE {
                assert!(
                    matches!(result, Err(FormatError::TooShort { .. })),
                    "{what}: {result:?}"
                );
                continue;
            }
            let result = result.unwrap_or_else(|err| panic!("{what}: {err}"));
            assert_clean_prefix(&full, &bounds, &result, &what);
            if cut == FILE_HEADER_SIZE {
                // A header and nothing else is a valid, empty file.
                assert_eq!(result.damage, None, "{what}");
                assert_eq!(result.pending, vec![], "{what}");
            } else if cut < len {
                // A cut inside a frame damages it and is reported. A cut
                // exactly on a frame boundary damages nothing: the file
                // then looks like an interrupted commit.
                let on_frame_boundary = ends.contains(&cut);
                assert_eq!(
                    result.damage.is_some(),
                    !on_frame_boundary,
                    "{what}: damage must be reported exactly when the cut is inside a frame"
                );
                if let Some(damage) = &result.damage {
                    let at = damage.offset().expect("damage offset");
                    assert!(at < cut as u64, "{what}: damage at {at} is after the cut");
                }
            } else {
                assert_eq!(result.damage, None, "{what}");
                // The whole vector replays: pending is whatever the vector
                // itself ends with (valid-pending-tail ends mid-commit).
                assert_eq!(result.pending.len(), full.pending.len(), "{what}");
            }
            assert!(
                result.entries.len() + result.pending.len()
                    <= full.entries.len() + full.pending.len(),
                "{what}: {} committed and {} pending exceed the vector's {} entries and {} pending",
                result.entries.len(),
                result.pending.len(),
                full.entries.len(),
                full.pending.len()
            );
        }
    }
}

#[test]
fn bit_flip_at_every_offset_leaves_a_clean_prefix() {
    for vector in valid_vectors(&load_vectors()) {
        let full = replay(&vector.bytes).expect("replay");
        let bounds = commit_boundaries(&vector.bytes, &clean_frames(&vector.bytes));
        let mut damaged = 0;
        for index in 0..vector.bytes.len() {
            for bit in 0..8u8 {
                let mut bytes = vector.bytes.clone();
                bytes[index] ^= 1 << bit;
                let what = format!("{} byte {index} bit {bit}", vector.name);
                let result = replay(&bytes);
                if index < FILE_HEADER_SIZE {
                    // The file header: either refused, or its padding, or a
                    // reader-safe flag. The one exception is the journal
                    // flag, which turns the file into the other kind and
                    // makes its first frame damage.
                    match result {
                        Err(_) => {}
                        Ok(result) if result.is_journal() != full.is_journal() => {
                            assert_eq!(result.commits, 0, "{what}");
                            assert!(result.damage.is_some(), "{what}");
                        }
                        Ok(result) => {
                            assert_eq!(result.entries, full.entries, "{what}");
                            if (14..16).contains(&index) {
                                assert!(
                                    result.is_read_only() || result.is_journal(),
                                    "{what}: a set flag must at least make the file read-only"
                                );
                            }
                        }
                    }
                    continue;
                }
                let result = result.expect("the file header is intact");
                assert_clean_prefix(&full, &bounds, &result, &what);
                let damage = result
                    .damage
                    .unwrap_or_else(|| panic!("{what}: damage must be detected"));
                let at = damage.offset().expect("damage has an offset");
                assert!(
                    at as usize <= index,
                    "{what}: damage reported at {at}, after the flipped byte"
                );
                damaged += 1;
            }
        }
        // Every byte after the file header is covered by a checksum.
        assert_eq!(
            damaged,
            (vector.bytes.len() - FILE_HEADER_SIZE) * 8,
            "{}",
            vector.name
        );
    }
}

#[test]
fn same_size_substitution_is_rejected() {
    for vector in valid_vectors(&load_vectors()) {
        let full = replay(&vector.bytes).expect("replay");
        let bounds = commit_boundaries(&vector.bytes, &clean_frames(&vector.bytes));
        let frames = clean_frames(&vector.bytes);
        // The first pair of frames that are the same length but not the
        // same bytes. Copying one over the other keeps every per-frame
        // check happy; only the commit checksum can notice.
        for i in 0..frames.len() {
            for j in i + 1..frames.len() {
                let (a, b) = (&frames[i], &frames[j]);
                if a.len != b.len {
                    continue;
                }
                let a_bytes = &vector.bytes[a.offset..a.offset + a.len];
                let b_bytes = &vector.bytes[b.offset..b.offset + b.len];
                if a_bytes == b_bytes {
                    continue;
                }
                // Rebuild b's frame at a's offset: valid header checksum,
                // valid payload checksum, correct stored offset. A reader
                // must reject it on the commit checksum alone.
                let payload_len = u32::from_le_bytes(b_bytes[16..20].try_into().expect("4 bytes"));
                let mut substituted = albumen_format::encode_frame_header(
                    b_bytes[4],
                    b_bytes[5],
                    a.offset as u64,
                    payload_len,
                )
                .to_vec();
                substituted.extend_from_slice(&b_bytes[36..36 + payload_len as usize]);
                substituted.extend_from_slice(
                    &b_bytes[36 + payload_len as usize..36 + payload_len as usize + 32],
                );
                assert_eq!(substituted.len(), a.len, "{}", vector.name);
                let mut damaged_bytes = vector.bytes.clone();
                damaged_bytes[a.offset..a.offset + a.len].copy_from_slice(&substituted);
                let what = format!("{} frame {} over frame {}", vector.name, i, j);
                let result = replay(&damaged_bytes).expect("replay");
                assert!(
                    result.damage.is_some(),
                    "{what}: the substituted frame was accepted"
                );
                assert_clean_prefix(&full, &bounds, &result, &what);
                return;
            }
        }
    }
}

#[test]
fn displaced_frame_is_rejected() {
    for vector in valid_vectors(&load_vectors()) {
        let frames = clean_frames(&vector.bytes);
        if frames.len() < 2 {
            continue;
        }
        let full = replay(&vector.bytes).expect("replay");
        let bounds = commit_boundaries(&vector.bytes, &frames);
        // Move the first frame to the end of the file. Every frame is
        // intact, but the frame that follows it is no longer where it says
        // it is.
        let first = &frames[0];
        let mut moved = vector.bytes.clone();
        let frame_bytes = vector.bytes[first.offset..first.offset + first.len].to_vec();
        moved.drain(first.offset..first.offset + first.len);
        moved.extend_from_slice(&frame_bytes);
        let result = replay(&moved).expect("replay");
        assert!(
            result.damage.is_some(),
            "{}: the displaced frame was accepted",
            vector.name
        );
        assert_clean_prefix(
            &full,
            &bounds,
            &result,
            &format!("{} displaced first frame", vector.name),
        );
    }
}
