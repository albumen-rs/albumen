//! The two tests ADR 0002 requires before any other format code, plus the
//! rest of the conformance list in `spec/SPEC.md` section 12 that can run
//! without file I/O.
//!
//! The oracle, for every damaged variant of a valid pack:
//!
//! - replay never panics;
//! - the committed entries are always a clean prefix of whole commits of the
//!   undamaged pack;
//! - nothing that was damaged is accepted as committed.

use std::collections::HashMap;

use albumen_format::log::Replay;
use albumen_format::{
    encode_frame, replay, Block, CodecId, CommitRecord, Entry, FileHeader, FormatError, ItemType,
    COMMIT_FLAG_SEALED, FRAME_HEADER_SIZE,
};

/// Builds a valid pack in memory, the way a writer would: blocks, then
/// entries, then a commit record whose checksum covers everything since the
/// previous commit record.
struct PackBuilder {
    bytes: Vec<u8>,
    hasher: blake3::Hasher,
    pending_first: Option<u64>,
    pending_count: usize,
    blocks: HashMap<u64, CodecId>,
    sequence: u64,
    /// Entries per commit, so tests know where the commit boundaries are.
    commit_sizes: Vec<usize>,
    /// File offset of the end of every frame.
    frame_ends: Vec<usize>,
}

impl Default for PackBuilder {
    fn default() -> Self {
        Self::new()
    }
}

impl PackBuilder {
    fn new() -> Self {
        Self::with_header(FileHeader::new())
    }

    /// A builder whose file header is `header`: a pack's, or a journal's.
    fn with_header(header: FileHeader) -> Self {
        Self {
            bytes: header.encode().to_vec(),
            hasher: blake3::Hasher::new(),
            pending_first: None,
            pending_count: 0,
            blocks: HashMap::new(),
            sequence: 0,
            commit_sizes: Vec::new(),
            frame_ends: Vec::new(),
        }
    }

    fn offset(&self) -> u64 {
        self.bytes.len() as u64
    }

    fn push(&mut self, frame: Vec<u8>) -> u64 {
        let offset = self.offset();
        self.hasher.update(&frame);
        self.bytes.extend_from_slice(&frame);
        self.frame_ends.push(self.bytes.len());
        offset
    }

    /// Adds a block for `original` and returns its frame offset.
    fn block(&mut self, codec: CodecId, original: &[u8]) -> u64 {
        let payload = Block {
            codec,
            params: vec![],
            data: original.to_vec(),
        }
        .encode()
        .expect("encode");
        let offset = self.push(encode_frame(
            ItemType::Block.to_u8(),
            0,
            self.offset(),
            &payload,
        ));
        self.blocks.insert(offset, codec);
        offset
    }

    /// Adds an entry naming `original` at `name`, stored in `block_offset`.
    fn entry(&mut self, block_offset: u64, codec: CodecId, name: &[u8], original: &[u8]) -> u64 {
        let payload = Entry {
            block_offset,
            original_size: original.len() as u64,
            modified_secs: 1_700_000_000,
            modified_nanos: 250_000_000,
            name_encoding: Entry::encoding_for(name),
            name: name.to_vec(),
            original_blake3: *blake3::hash(original).as_bytes(),
            codec,
            optional: vec![],
        }
        .encode()
        .expect("encode");
        let offset = self.push(encode_frame(
            ItemType::Entry.to_u8(),
            0,
            self.offset(),
            &payload,
        ));
        self.pending_first.get_or_insert(offset);
        self.pending_count += 1;
        offset
    }

    /// Adds a frame of any other type. The caller is responsible for what
    /// the frame means.
    fn frame(&mut self, item_type: u8, payload: &[u8]) -> u64 {
        self.push(encode_frame(item_type, 0, self.offset(), payload))
    }

    /// Ends the commit with a correct commit record.
    fn commit(&mut self) -> u64 {
        self.commit_with_flags(0)
    }

    fn commit_with_flags(&mut self, flags: u16) -> u64 {
        let offset = self.commit_record(self.sequence + 1, self.pending_count as u32, flags);
        self.sequence += 1;
        self.pending_first = None;
        self.commit_sizes.push(self.pending_count);
        self.pending_count = 0;
        self.hasher = blake3::Hasher::new();
        offset
    }

    /// Adds a commit record frame without clearing any state, so tests can
    /// write a wrong one on purpose.
    fn commit_record(&mut self, sequence: u64, entry_count: u32, flags: u16) -> u64 {
        let record = CommitRecord {
            sequence,
            first_entry_offset: self.pending_first.unwrap_or(0),
            entry_count,
            flags,
            commit_checksum: *self.hasher.finalize().as_bytes(),
        };
        self.push(encode_frame(
            ItemType::CommitRecord.to_u8(),
            0,
            self.offset(),
            &record.encode(),
        ))
    }

    /// Cumulative entry counts at each commit boundary, starting with 0.
    fn boundaries(&self) -> Vec<usize> {
        let mut out = vec![0];
        let mut total = 0;
        for size in &self.commit_sizes {
            total += size;
            out.push(total);
        }
        out
    }
}

/// A pack with three commits, a duplicate, and a name that is not UTF-8.
fn sample_pack() -> PackBuilder {
    let mut pack = PackBuilder::new();
    let mut first_block: Option<(u64, Vec<u8>)> = None;
    for names in [
        vec![
            b"2019/Trip/IMG_0001.jpg".to_vec(),
            b"2019/Trip/IMG_0002.jpg".to_vec(),
        ],
        vec![b"\xff\xfe/raw name.jpg".to_vec()],
        vec![
            b"2019/Trip/IMG_0001.jpg".to_vec(),
            "2024/Paris/\u{1F600}.jpg".as_bytes().to_vec(),
        ],
    ] {
        let mut added = Vec::new();
        for name in &names {
            let original = format!("original bytes for {name:?}").into_bytes();
            // The last round repeats the first original: a duplicate, which
            // gets a second entry but no second block.
            let offset = match &first_block {
                Some((offset, bytes)) if *bytes == original => *offset,
                _ => {
                    let offset = pack.block(CodecId::Stored, &original);
                    if first_block.is_none() {
                        first_block = Some((offset, original.clone()));
                    }
                    offset
                }
            };
            added.push((offset, original, name.clone()));
        }
        for (offset, original, name) in &added {
            pack.entry(*offset, CodecId::Stored, name, original);
        }
        pack.commit();
    }
    pack
}

/// The one assertion every damaged variant must satisfy.
fn assert_clean_prefix(full: &Replay, boundaries: &[usize], result: &Replay, what: &str) {
    assert!(
        boundaries.contains(&result.entries.len()),
        "{what}: {} committed entries is not a commit boundary",
        result.entries.len()
    );
    assert!(
        (result.commits as usize) < boundaries.len(),
        "{what}: {} commits is more than the pack has",
        result.commits
    );
    // A pack is sealed only by its last commit, so a prefix that stopped
    // early cannot report the seal.
    if result.commits < full.commits {
        assert!(!result.sealed, "{what}: a partial prefix cannot be sealed");
    }
    for (i, entry) in result.entries.iter().enumerate() {
        assert_eq!(
            entry, &full.entries[i],
            "{what}: committed entry {i} differs from the original"
        );
    }
}

#[test]
fn replay_reads_every_commit() {
    let pack = sample_pack();
    let result = replay(&pack.bytes).expect("replay");
    assert_eq!(result.commits, 3);
    assert_eq!(result.entries.len(), 5);
    assert_eq!(result.pending, vec![]);
    assert_eq!(result.damage, None);
    assert!(!result.sealed);
    assert!(!result.is_read_only());
    assert_eq!(
        result.entries[3].block_offset,
        result.entries[0].block_offset
    );
    assert_eq!(
        result.entries[2].name_encoding,
        albumen_format::NameEncoding::Raw
    );
}

#[test]
fn truncation_at_every_offset_leaves_a_clean_prefix() {
    let pack = sample_pack();
    let full = replay(&pack.bytes).expect("replay");
    let boundaries = pack.boundaries();
    let len = pack.bytes.len();
    let mut opened = 0;
    for cut in 0..=len {
        let result = replay(&pack.bytes[..cut]);
        if cut < 32 {
            assert!(
                matches!(result, Err(FormatError::TooShort { .. })),
                "cut {cut}"
            );
            continue;
        }
        let result = result.unwrap_or_else(|e| panic!("cut {cut}: {e}"));
        assert_clean_prefix(&full, &boundaries, &result, &format!("cut {cut}"));
        // A cut inside a commit leaves that commit's entries pending, never
        // committed.
        let prefix = &full.entries[..result.entries.len()];
        assert_eq!(&result.entries, prefix, "cut {cut}");
        if cut == 32 {
            // A header and nothing else is a valid, empty pack.
            assert_eq!(result.damage, None, "cut {cut}");
            assert_eq!(result.pending, vec![], "cut {cut}");
        } else if cut < len {
            // A cut inside a frame damages it and is reported. A cut exactly
            // on a frame boundary damages nothing: the file then looks like a
            // commit that was interrupted between two intact frames, which is
            // what `pending` is for. No third outcome exists.
            let on_frame_boundary = pack.frame_ends.contains(&cut);
            assert_eq!(
                result.damage.is_some(),
                !on_frame_boundary,
                "cut {cut}: damage must be reported exactly when the cut is inside a frame"
            );
            if !on_frame_boundary {
                let at = result.damage.unwrap().offset().expect("damage offset");
                assert!(
                    at < cut as u64,
                    "cut {cut}: damage at {at} is after the cut"
                );
            }
        } else {
            assert_eq!(result.damage, None);
            assert_eq!(result.pending, vec![]);
        }
        // Pending entries belong to the commit that was cut. They may never
        // extend the committed prefix.
        assert!(
            result.entries.len() + result.pending.len() <= full.entries.len(),
            "cut {cut}: {} committed and {} pending exceed the pack's {} entries",
            result.entries.len(),
            result.pending.len(),
            full.entries.len()
        );
        opened += 1;
    }
    assert_eq!(opened, len - 31);
}

#[test]
fn bit_flip_at_every_offset_leaves_a_clean_prefix() {
    let pack = sample_pack();
    let full = replay(&pack.bytes).expect("replay");
    let boundaries = pack.boundaries();
    let mut damaged = 0;
    for index in 0..pack.bytes.len() {
        for bit in 0..8 {
            let mut bytes = pack.bytes.clone();
            bytes[index] ^= 1 << bit;
            let what = format!("byte {index} bit {bit}");
            let result = replay(&bytes);
            if index < 32 {
                // The file header: either refused, or the 16 padding bytes,
                // or a reader-safe flag that only makes the pack read-only.
                // The one exception is the journal flag, which turns the
                // file into a journal: its first block is then damage.
                match result {
                    Err(_) => {}
                    Ok(result) if result.is_journal() => {
                        assert_eq!((index, bit), (14, 1), "{what}");
                        assert_eq!(result.entries, vec![], "{what}");
                        assert_eq!(result.commits, 0, "{what}");
                        assert!(matches!(
                            result.damage,
                            Some(FormatError::PackItemInJournal { offset: 32, .. })
                        ));
                    }
                    Ok(result) => {
                        assert_eq!(result.entries, full.entries, "{what}");
                        if (14..16).contains(&index) {
                            assert!(result.is_read_only(), "{what}");
                        } else {
                            assert!(index >= 16, "{what}");
                        }
                    }
                }
                continue;
            }
            let result = result.expect("the file header is intact");
            assert_clean_prefix(&full, &boundaries, &result, &what);
            let damage = result
                .damage
                .unwrap_or_else(|| panic!("{what}: damage must be detected"));
            let at = damage.offset().expect("damage has an offset");
            assert!(
                at as usize <= index,
                "{what}: damage reported at {at}, after the flipped byte"
            );
            assert_eq!(
                result.recovery_start(),
                Some(at),
                "{what}: recovery must start at the damage"
            );
            damaged += 1;
        }
    }
    // Every byte after the file header is covered by a checksum.
    assert_eq!(damaged, (pack.bytes.len() - 32) * 8);
}

#[test]
fn torn_commit_is_pending_never_committed() {
    let mut pack = sample_pack();
    let offset = pack.block(CodecId::Zstd, b"never committed");
    pack.entry(offset, CodecId::Zstd, b"orphan.jpg", b"never committed");
    let result = replay(&pack.bytes).expect("replay");
    assert_eq!(result.commits, 3);
    assert_eq!(result.entries.len(), 5);
    assert_eq!(result.pending.len(), 1);
    assert_eq!(result.pending[0].name, b"orphan.jpg");
    assert_eq!(result.damage, None);
}

#[test]
fn single_commit_pack_replays_cleanly() {
    let mut pack = PackBuilder::new();
    let a = pack.block(CodecId::Stored, b"a");
    pack.entry(a, CodecId::Stored, b"a.jpg", b"a");
    let b = pack.block(CodecId::Stored, b"b");
    pack.entry(b, CodecId::Stored, b"b.jpg", b"b");
    pack.commit();
    let result = replay(&pack.bytes).expect("replay");
    assert_eq!(result.commits, 1);
    assert_eq!(result.entries.len(), 2);
    assert_eq!(result.pending.len(), 0);
}

#[test]
fn same_size_substitution_is_detected_by_the_commit_checksum() {
    let mut pack = sample_pack();
    // Add a fourth commit with two same-shaped entries, then swap one of
    // its entry frames for an entry frame from an earlier commit. Every
    // frame stays valid on its own; only the commit checksum can notice.
    let original = b"original bytes for the swap";
    let block = pack.block(CodecId::Stored, original);
    let first = pack.entry(block, CodecId::Stored, b"2024/Swap/AAAA.jpg", original);
    let second = pack.entry(block, CodecId::Stored, b"2024/Swap/BBBB.jpg", original);
    pack.commit();
    let len = pack.bytes.len() as u64;
    let entry_len = second - first;
    let (start, end) = (first as usize, first as usize + entry_len as usize);
    let mut frame = pack.bytes[start..end].to_vec();
    // Make it a different but equally valid frame: same length, different
    // name, checksums recomputed.
    let payload = Entry {
        block_offset: block,
        original_size: original.len() as u64,
        modified_secs: 0,
        modified_nanos: 0,
        name_encoding: albumen_format::NameEncoding::Utf8,
        name: b"2024/Swap/CCCC.jpg".to_vec(),
        original_blake3: *blake3::hash(original).as_bytes(),
        codec: CodecId::Stored,
        optional: vec![],
    }
    .encode()
    .expect("encode");
    frame.copy_from_slice(&encode_frame(ItemType::Entry.to_u8(), 0, first, &payload));
    assert_eq!(frame.len(), entry_len as usize);
    pack.bytes[start..end].copy_from_slice(&frame);
    assert_eq!(pack.bytes.len() as u64, len);

    let result = replay(&pack.bytes).expect("replay");
    assert_eq!(
        result.commits, 3,
        "the substituted commit must not be accepted"
    );
    assert_eq!(result.entries.len(), 5);
    assert!(matches!(
        result.damage,
        Some(FormatError::CommitMismatch { .. })
    ));
}

#[test]
fn displaced_frame_is_rejected() {
    let mut pack = sample_pack();
    let original = b"original bytes for the swap";
    let block = pack.block(CodecId::Stored, original);
    let first = pack.entry(block, CodecId::Stored, b"2024/Move/AAAA.jpg", original);
    let second = pack.entry(block, CodecId::Stored, b"2024/Move/BBBB.jpg", original);
    pack.commit();
    let entry_len = (second - first) as usize;
    // Swap the two entry frames. Both are intact, but neither is where it
    // says it is.
    let (a, b) = (first as usize, second as usize);
    let mut copy = pack.bytes.clone();
    copy[a..a + entry_len].copy_from_slice(&pack.bytes[b..b + entry_len]);
    copy[b..b + entry_len].copy_from_slice(&pack.bytes[a..a + entry_len]);
    let result = replay(&copy).expect("replay");
    assert_eq!(result.commits, 3);
    assert_eq!(
        result.damage,
        Some(FormatError::OffsetMismatch {
            stored: second,
            actual: first,
        })
    );
}

#[test]
fn unknown_ancillary_frame_is_skipped_and_still_hashed() {
    let mut pack = PackBuilder::new();
    let block = pack.block(CodecId::Stored, b"payload");
    pack.frame(0x01, b"some future ancillary information");
    pack.entry(block, CodecId::Stored, b"a.jpg", b"payload");
    pack.commit();

    // A reader that skips the frame must still reach the same commit
    // checksum as the writer, so the commit is accepted.
    let result = replay(&pack.bytes).expect("replay");
    assert_eq!(result.commits, 1);
    assert_eq!(result.entries.len(), 1);
    assert_eq!(result.damage, None);
}

#[test]
fn unknown_critical_frame_stops_the_walk() {
    let mut pack = sample_pack();
    let at = pack.frame(0x85, b"some future critical record");
    let block = pack.block(CodecId::Stored, b"later");
    pack.entry(block, CodecId::Stored, b"later.jpg", b"later");
    pack.commit();

    let result = replay(&pack.bytes).expect("replay");
    assert_eq!(
        result.commits, 3,
        "the commits before the unknown type are intact"
    );
    assert_eq!(result.entries.len(), 5);
    assert_eq!(
        result.damage,
        Some(FormatError::UnknownCritical {
            offset: at,
            item_type: 0x85,
        })
    );
    assert_eq!(result.recovery_start(), Some(at));
}

#[test]
fn frames_after_seal_are_damage() {
    let mut pack = sample_pack();
    pack.commit_with_flags(COMMIT_FLAG_SEALED);
    let block = pack.block(CodecId::Stored, b"after the seal");
    pack.entry(block, CodecId::Stored, b"late.jpg", b"after the seal");
    pack.commit();
    let result = replay(&pack.bytes).expect("replay");
    assert!(result.sealed);
    assert_eq!(result.commits, 4);
    assert_eq!(
        result.damage,
        Some(FormatError::FramesAfterSeal { offset: block })
    );
}

#[test]
fn sealed_pack_is_read_only() {
    let mut pack = sample_pack();
    pack.commit_with_flags(COMMIT_FLAG_SEALED);
    let result = replay(&pack.bytes).expect("replay");
    assert!(result.sealed);
    assert_eq!(result.commits, 4);
    assert_eq!(result.entries.len(), 5);
    assert_eq!(result.damage, None);
}

#[test]
fn wrong_commit_sequence_or_count_is_a_mismatch() {
    for (sequence, count) in [(9u64, 1u32), (1, 9), (1, 0)] {
        let mut pack = PackBuilder::new();
        let block = pack.block(CodecId::Stored, b"a");
        pack.entry(block, CodecId::Stored, b"a.jpg", b"a");
        let at = pack.commit_record(sequence, count, 0);
        let result = replay(&pack.bytes).expect("replay");
        assert_eq!(result.commits, 0);
        assert_eq!(result.entries, vec![]);
        assert_eq!(
            result.damage,
            Some(FormatError::CommitMismatch { offset: at })
        );
    }
}

#[test]
fn entry_that_names_no_block_is_damage() {
    let mut pack = PackBuilder::new();
    pack.frame(0x82, {
        // An entry whose block offset points before the log starts.
        let payload = Entry {
            block_offset: 0,
            original_size: 1,
            modified_secs: 0,
            modified_nanos: 0,
            name_encoding: albumen_format::NameEncoding::Utf8,
            name: b"a.jpg".to_vec(),
            original_blake3: [0; 32],
            codec: CodecId::Stored,
            optional: vec![],
        };
        &payload.encode().expect("encode")
    });
    let result = replay(&pack.bytes).expect("replay");
    assert_eq!(result.commits, 0);
    assert!(matches!(
        result.damage,
        Some(FormatError::InvalidEntry { .. })
    ));
}

#[test]
fn entry_codec_must_match_its_block() {
    let mut pack = PackBuilder::new();
    let block = pack.block(CodecId::Zstd, b"a");
    let at = pack.entry(block, CodecId::Stored, b"a.jpg", b"a");
    let result = replay(&pack.bytes).expect("replay");
    assert_eq!(
        result.damage,
        Some(FormatError::InvalidEntry {
            offset: at,
            reason: "codec differs from its block's",
        })
    );
}

#[test]
fn pending_limit_is_enforced() {
    let mut pack = PackBuilder::new();
    let block = pack.block(CodecId::Stored, b"a");
    // Each entry carries about 7 KiB of optional fields, so 150 of them
    // cross the 1 MiB pending limit.
    for i in 0..150 {
        let payload = Entry {
            block_offset: block,
            original_size: 1,
            modified_secs: 0,
            modified_nanos: 0,
            name_encoding: albumen_format::NameEncoding::Utf8,
            name: format!("dir-{i}/a.jpg").into_bytes(),
            original_blake3: [0; 32],
            codec: CodecId::Stored,
            optional: vec![
                albumen_format::OptionalField {
                    kind: 200,
                    value: vec![0; 1024],
                };
                7
            ],
        };
        pack.frame(ItemType::Entry.to_u8(), &payload.encode().expect("encode"));
    }
    pack.commit();
    let result = replay(&pack.bytes).expect("replay");
    assert_eq!(result.commits, 0);
    assert!(matches!(
        result.damage,
        Some(FormatError::PendingLimit { .. })
    ));
}

#[test]
fn file_header_errors_and_flags() {
    assert!(matches!(replay(&[]), Err(FormatError::TooShort { .. })));
    assert!(matches!(
        replay(&[0u8; 31]),
        Err(FormatError::TooShort { .. })
    ));

    let mut bytes = FileHeader::new().encode().to_vec();
    bytes[0] = b'X';
    assert_eq!(replay(&bytes), Err(FormatError::BadMagic));

    let mut bytes = FileHeader::new().encode().to_vec();
    bytes[8] = 1;
    assert_eq!(replay(&bytes), Err(FormatError::UnsupportedVersion(1)));

    let mut bytes = FileHeader::new().encode().to_vec();
    bytes[15] = 0x80;
    assert_eq!(
        replay(&bytes),
        Err(FormatError::ReaderAffectingFlags(0x8000))
    );

    // A reader-safe flag only makes the pack read-only.
    let mut bytes = FileHeader::new().encode().to_vec();
    bytes[14] = 0x01;
    let result = replay(&bytes).expect("replay");
    assert!(result.is_read_only());
    assert_eq!(result.commits, 0);

    // A pack with a header and nothing else is a valid, empty pack.
    let result = replay(&FileHeader::new().encode()).expect("replay");
    assert_eq!(result.commits, 0);
    assert_eq!(result.entries, vec![]);
    assert_eq!(result.damage, None);
}

#[test]
fn oversized_lengths_are_rejected_before_reading() {
    // An entry frame that declares more payload than the entry cap, with a
    // valid header checksum.
    let mut pack = PackBuilder::new();
    let mut frame = encode_frame(ItemType::Entry.to_u8(), 0, 32, b"");
    let mut header = <[u8; FRAME_HEADER_SIZE]>::try_from(&frame[..FRAME_HEADER_SIZE]).unwrap();
    header[16..20].copy_from_slice(&0xFFFF_FFFFu32.to_le_bytes());
    let checksum = blake3::hash(&header[..20]);
    header[20..].copy_from_slice(&checksum.as_bytes()[..16]);
    frame[..FRAME_HEADER_SIZE].copy_from_slice(&header);
    pack.bytes.extend_from_slice(&frame);

    let result = replay(&pack.bytes).expect("replay");
    assert_eq!(
        result.damage,
        Some(FormatError::PayloadTooLarge {
            offset: 32,
            item_type: 0x82,
            len: 0xFFFF_FFFF,
            cap: 8 * 1024,
        })
    );
}

#[test]
fn invalid_type_zero_is_rejected() {
    let mut pack = PackBuilder::new();
    let at = pack.frame(0x00, b"");
    let result = replay(&pack.bytes).expect("replay");
    assert_eq!(result.damage, Some(FormatError::InvalidType { offset: at }));
}
