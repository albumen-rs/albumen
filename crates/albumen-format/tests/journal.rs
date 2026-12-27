//! The journal's conformance tests (`spec/SPEC.md` sections 12 and 13),
//! without file I/O.
//!
//! The oracle, for every damaged variant of a valid journal:
//!
//! - replay never panics;
//! - the committed records are always a clean prefix of whole commits of the
//!   undamaged journal;
//! - nothing that was damaged is accepted as committed.

use albumen_format::{
    encode_frame, replay, Action, CodecId, CommitRecord, Entry, FileHeader, FormatError, ItemType,
    Kind, Subject, UserRecord, COMMIT_FLAG_SEALED, FILE_HEADER_FLAG_JOURNAL,
};

const HASH_A: [u8; 32] = [1u8; 32];
const HASH_B: [u8; 32] = [2u8; 32];

/// Builds a valid `.mva` file in memory, the way a writer would.
struct Builder {
    bytes: Vec<u8>,
    hasher: blake3::Hasher,
    sequence: u64,
}

impl Builder {
    fn journal() -> Self {
        Self {
            bytes: FileHeader::journal().encode().to_vec(),
            hasher: blake3::Hasher::new(),
            sequence: 0,
        }
    }

    fn pack() -> Self {
        Self {
            bytes: FileHeader::new().encode().to_vec(),
            hasher: blake3::Hasher::new(),
            sequence: 0,
        }
    }

    fn offset(&self) -> u64 {
        self.bytes.len() as u64
    }

    fn push(&mut self, frame: Vec<u8>) -> u64 {
        let offset = self.offset();
        self.hasher.update(&frame);
        self.bytes.extend_from_slice(&frame);
        offset
    }

    fn frame(&mut self, item_type: u8, payload: &[u8]) -> u64 {
        self.push(encode_frame(item_type, 0, self.offset(), payload))
    }

    /// Adds a user-data record frame, and returns its offset.
    fn user(&mut self, record: &UserRecord) -> u64 {
        let offset = self.frame(
            ItemType::UserData.to_u8(),
            &record.encode().expect("record encodes"),
        );
        // A journal's commit holds no entries, so the builder's pending
        // count stays at zero and is not needed.
        offset
    }

    /// Ends the commit with a correct commit record.
    fn commit(&mut self) {
        self.commit_record(0);
        self.sequence += 1;
        self.hasher = blake3::Hasher::new();
    }

    fn commit_sealed(&mut self) {
        self.commit_record(COMMIT_FLAG_SEALED);
        self.sequence += 1;
        self.hasher = blake3::Hasher::new();
    }

    fn commit_record(&mut self, flags: u16) -> u64 {
        let record = CommitRecord {
            sequence: self.sequence + 1,
            first_entry_offset: 0,
            entry_count: 0,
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
}

/// A journal with six commits, one change each: a tag, a favorite, a
/// caption, an album, one of its members, then the tag removed.
fn sample_journal() -> Builder {
    let mut journal = Builder::journal();
    for record in [
        UserRecord::tag(HASH_A, "Paris").expect("tag"),
        UserRecord::favorite(HASH_B, true),
        UserRecord::caption(HASH_A, "").expect("caption"),
        UserRecord::album(9, "Trip 2019").expect("album"),
        UserRecord::album_member(9, HASH_A, true).expect("member"),
        UserRecord::untag(HASH_A, "Paris").expect("untag"),
    ] {
        journal.user(&record);
        journal.commit();
    }
    journal
}

#[test]
fn replay_reads_every_record_of_a_journal() {
    let journal = sample_journal();
    let result = replay(&journal.bytes).expect("replay");
    assert!(result.is_journal());
    assert_eq!(result.commits, 6);
    assert_eq!(result.entries, vec![]);
    assert_eq!(result.user_records.len(), 6);
    assert_eq!(result.pending_user_records, vec![]);
    assert_eq!(result.damage, None);
    assert!(!result.sealed);
    let last = &result.user_records[5];
    assert_eq!((last.kind, last.action), (Kind::Tag, Action::Remove));
    assert_eq!(
        last.subject,
        Subject::Tag {
            original: HASH_A,
            text: "Paris".into()
        }
    );
}

#[test]
fn journal_truncation_at_every_offset_leaves_a_clean_prefix() {
    let journal = sample_journal();
    let full = replay(&journal.bytes).expect("replay");
    let len = journal.bytes.len();
    for cut in 0..=len {
        let result = replay(&journal.bytes[..cut]);
        if cut < 32 {
            assert!(
                matches!(result, Err(FormatError::TooShort { .. })),
                "cut {cut}"
            );
            continue;
        }
        let result = result.unwrap_or_else(|e| panic!("cut {cut}: {e}"));
        let kept = result.user_records.len();
        assert_eq!(
            &result.user_records[..],
            &full.user_records[..kept],
            "cut {cut}: committed records must be a clean prefix"
        );
        assert_eq!(
            result.commits as usize, kept,
            "cut {cut}: one record per commit"
        );
        assert_eq!(result.entries, vec![], "cut {cut}");
        // An interrupted change is pending, never committed, and no record
        // is invented.
        assert!(
            kept + result.pending_user_records.len() <= 6,
            "cut {cut}: {} kept, {} pending",
            kept,
            result.pending_user_records.len()
        );
        if cut == 32 || cut == len {
            assert_eq!(result.damage, None, "cut {cut}");
            assert_eq!(result.pending_user_records, vec![], "cut {cut}");
        }
    }
}

#[test]
fn journal_bit_flip_at_every_offset_leaves_a_clean_prefix() {
    let journal = sample_journal();
    let full = replay(&journal.bytes).expect("replay");
    let mut damaged = 0;
    for index in 0..journal.bytes.len() {
        for bit in 0..8 {
            let mut bytes = journal.bytes.clone();
            bytes[index] ^= 1 << bit;
            let what = format!("byte {index} bit {bit}");
            let result = replay(&bytes);
            if index < 32 {
                match result {
                    Err(_) => {}
                    // Clearing the journal flag makes the file a pack that
                    // holds user data: damage at the first record.
                    Ok(result) if !result.is_journal() => {
                        assert_eq!((index, bit), (14, 1), "{what}");
                        assert!(matches!(
                            result.damage,
                            Some(FormatError::UserDataOutsideJournal { offset: 32 })
                        ));
                    }
                    Ok(result) => {
                        assert_eq!(result.user_records, full.user_records, "{what}");
                        assert!(index >= 16 || (14..16).contains(&index), "{what}");
                    }
                }
                continue;
            }
            let result = result.expect("the file header is intact");
            let kept = result.user_records.len();
            assert_eq!(
                &result.user_records[..],
                &full.user_records[..kept],
                "{what}: committed records must be a clean prefix"
            );
            let at = result
                .damage
                .unwrap_or_else(|| panic!("{what}: damage must be detected"))
                .offset()
                .expect("damage has an offset");
            assert!(at as usize <= index, "{what}: damage at {at}");
            damaged += 1;
        }
    }
    assert_eq!(damaged, (journal.bytes.len() - 32) * 8);
}

#[test]
fn a_journal_refuses_what_only_a_pack_holds() {
    // Where the seventh commit's first frame starts.
    let seventh = sample_journal().offset();
    for (what, damage) in [
        (
            "a block",
            FormatError::PackItemInJournal {
                offset: seventh,
                item_type: 0x81,
            },
        ),
        (
            "an entry",
            FormatError::PackItemInJournal {
                offset: seventh,
                item_type: 0x82,
            },
        ),
        (
            "a record whose kind is not defined",
            FormatError::InvalidUserData {
                offset: seventh,
                reason: "kind is not one this version defines",
            },
        ),
        (
            "a commit record that claims an entry",
            FormatError::CommitMismatch {
                // After the record's frame: a favorite is a 34-byte payload,
                // and a frame adds 68 bytes around it.
                offset: seventh + 68 + 34,
            },
        ),
        (
            "a commit record that seals the journal",
            FormatError::InvalidCommitRecord {
                offset: seventh,
                reason: "a journal is never sealed",
            },
        ),
    ] {
        let mut journal = sample_journal();
        match &damage {
            FormatError::PackItemInJournal {
                item_type: 0x81, ..
            } => {
                journal.frame(
                    ItemType::Block.to_u8(),
                    &albumen_format::Block {
                        codec: CodecId::Stored,
                        params: vec![],
                        data: b"a photograph".to_vec(),
                    }
                    .encode()
                    .expect("block"),
                );
                journal.commit();
            }
            FormatError::PackItemInJournal { .. } => {
                journal.frame(
                    ItemType::Entry.to_u8(),
                    &Entry {
                        block_offset: 32,
                        original_size: 12,
                        modified_secs: 0,
                        modified_nanos: 0,
                        name_encoding: albumen_format::NameEncoding::Utf8,
                        name: b"a.jpg".to_vec(),
                        original_blake3: *blake3::hash(b"a photograph").as_bytes(),
                        codec: CodecId::Stored,
                        optional: vec![],
                    }
                    .encode()
                    .expect("entry"),
                );
                journal.commit();
            }
            FormatError::InvalidUserData { .. } => {
                // Well checksummed, but the kind is not one this version
                // defines.
                journal.frame(0x84, &[6, 1]);
                journal.commit();
            }
            FormatError::CommitMismatch { .. } => {
                journal.user(&UserRecord::favorite(HASH_A, true));
                let record = CommitRecord {
                    sequence: journal.sequence + 1,
                    first_entry_offset: seventh,
                    entry_count: 1,
                    flags: 0,
                    commit_checksum: *journal.hasher.finalize().as_bytes(),
                };
                journal.push(encode_frame(
                    ItemType::CommitRecord.to_u8(),
                    0,
                    journal.offset(),
                    &record.encode(),
                ));
            }
            FormatError::InvalidCommitRecord { .. } => {
                journal.commit_sealed();
            }
            _ => unreachable!("every case is listed"),
        }
        let result = replay(&journal.bytes).expect("replay");
        assert_eq!(
            result.commits, 6,
            "{what}: the commits before it are intact"
        );
        assert_eq!(result.user_records.len(), 6, "{what}");
        assert_eq!(result.damage, Some(damage), "{what}");
    }
}

#[test]
fn a_pack_refuses_user_data() {
    let mut pack = Builder::pack();
    let at = pack.frame(
        0x84,
        &UserRecord::favorite(HASH_A, true).encode().expect("encode"),
    );
    pack.commit();
    let result = replay(&pack.bytes).expect("replay");
    assert!(!result.is_journal());
    assert_eq!(result.commits, 0);
    assert_eq!(result.user_records, vec![]);
    assert_eq!(
        result.damage,
        Some(FormatError::UserDataOutsideJournal { offset: at })
    );
}

#[test]
fn a_journal_record_is_checked_against_the_commit_checksum() {
    // Replace one committed record with a different record of the same
    // size: every frame is intact, only the commit checksum notices.
    let mut journal = sample_journal();
    let at = journal.user(&UserRecord::favorite(HASH_A, true));
    journal.commit();
    let other = UserRecord::favorite(HASH_B, true).encode().expect("encode");
    let frame = encode_frame(ItemType::UserData.to_u8(), 0, at, &other);
    let start = at as usize;
    journal.bytes[start..start + frame.len()].copy_from_slice(&frame);
    let result = replay(&journal.bytes).expect("replay");
    assert_eq!(result.commits, 6);
    assert_eq!(result.user_records.len(), 6);
    assert!(matches!(
        result.damage,
        Some(FormatError::CommitMismatch { .. })
    ));
}

#[test]
fn an_ancillary_frame_in_a_journal_is_skipped_and_still_hashed() {
    let mut journal = sample_journal();
    journal.frame(0x01, b"some future ancillary information");
    journal.user(&UserRecord::favorite(HASH_A, true));
    journal.commit();
    let result = replay(&journal.bytes).expect("replay");
    assert_eq!(result.commits, 7);
    assert_eq!(result.damage, None);
}

#[test]
fn an_interrupted_change_is_pending_never_committed() {
    let mut journal = sample_journal();
    let committed_end = journal.offset();
    journal.user(&UserRecord::caption(HASH_B, "never committed").expect("caption"));
    let result = replay(&journal.bytes).expect("replay");
    assert_eq!(result.commits, 6);
    assert_eq!(result.user_records.len(), 6);
    assert_eq!(result.pending_user_records.len(), 1);
    assert_eq!(result.pending_user_records[0].kind, Kind::Caption);
    assert_eq!(result.damage, None);
    assert_eq!(result.committed_end, committed_end);
}

#[test]
fn the_journal_flag_is_bit_one_of_the_header_flags() {
    assert_eq!(FILE_HEADER_FLAG_JOURNAL, 1 << 1);
    let header = FileHeader::journal();
    assert!(header.is_journal());
    assert!(
        !header.is_writable(),
        "a writer of originals must refuse it"
    );
    assert!(header.is_readable(), "a reader may open it");
    assert_eq!(&header.encode()[14..16], &[2, 0]);
    assert!(!FileHeader::new().is_journal());
    // The flag alone does not make a file unreadable.
    let mut bytes = sample_journal().bytes;
    bytes[14] |= 1 << 7;
    assert!(replay(&bytes).expect("replay").is_journal());
}
