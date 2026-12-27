//! The user-data journal.
//!
//! The rules under test: the journal is a `.mva` file a pack's writer
//! refuses; every change is one commit with no entries; a torn tail is cut
//! under the pack's three rules; a refused record writes nothing; and no
//! truncation or bit flip of the file makes a reader panic or accept a
//! damaged change as committed.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use albumen_core::{
    ingest, read_journal, read_journal_from, IngestItem, IngestOptions, Item, Journal, UserState,
};
use albumen_format::{
    encode_frame, replay, CommitRecord, FileHeader, FormatError, FrameHeader, ItemType, UserRecord,
};

struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock after the epoch")
            .as_nanos();
        let path = std::env::temp_dir()
            .join("albumen-journal-tests")
            .join(format!("{}-{}-{nanos}", std::process::id(), tag));
        fs::create_dir_all(&path).expect("create temp dir");
        Self(path)
    }

    fn join(&self, name: impl AsRef<std::path::Path>) -> PathBuf {
        self.0.join(name)
    }

    fn journal(&self) -> PathBuf {
        self.join("journal.mva")
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

type CoreError = albumen_core::CoreError;

const A: [u8; 32] = [1u8; 32];
const B: [u8; 32] = [2u8; 32];

fn records() -> Vec<UserRecord> {
    vec![
        UserRecord::tag(A, "Paris").expect("tag"),
        UserRecord::tag(A, "paris").expect("tag"),
        UserRecord::favorite(B, true),
        UserRecord::caption(A, "the whole family").expect("caption"),
        UserRecord::album(9, "Trip 2019").expect("album"),
        UserRecord::album_member(9, A, true).expect("member"),
        UserRecord::album_member(9, B, true).expect("member"),
        UserRecord::favorite(A, true),
        UserRecord::untag(A, "paris").expect("untag"),
        UserRecord::caption(A, "").expect("empty caption removes it"),
        UserRecord::album_member(9, B, false).expect("not a member"),
        UserRecord::favorite(A, false),
    ]
}

fn expected_state() -> UserState {
    UserState {
        tags: BTreeMap::from([(A, BTreeSet::from(["Paris".to_owned()]))]),
        favorites: BTreeSet::from([B]),
        captions: BTreeMap::new(),
        albums: BTreeMap::from([(9, "Trip 2019".to_owned())]),
        members: BTreeMap::from([(9, BTreeSet::from([A]))]),
    }
}

/// A journal holding `records()`, one commit each, written in two sessions
/// so that reopening is covered too.
fn written(dir: &TempDir) -> PathBuf {
    let path = dir.journal();
    let all = records();
    let mut journal = Journal::create(&path).expect("create");
    for record in &all[..5] {
        journal.apply(record).expect("apply");
    }
    drop(journal);
    let mut journal = Journal::open(&path).expect("reopen");
    for record in &all[5..] {
        journal.apply(record).expect("apply");
    }
    path
}

/// The error, as the user reads it.
fn said<T: Sized>(result: Result<T, CoreError>) -> String {
    error(result).to_string()
}

/// The error itself. Panics if the call succeeded.
fn error<T: Sized>(result: Result<T, CoreError>) -> CoreError {
    match result {
        Ok(_) => panic!("it succeeded"),
        Err(err) => err,
    }
}

fn len_of(path: &std::path::Path) -> u64 {
    fs::metadata(path).expect("metadata").len()
}

/// A record frame, at the end of `path`, with no commit record after it.
/// Returns the frame's length.
fn append_frame(path: &std::path::Path, record: &UserRecord) -> usize {
    let mut bytes = fs::read(path).expect("read");
    let frame = encode_frame(
        ItemType::UserData.to_u8(),
        0,
        bytes.len() as u64,
        &record.encode().expect("encode"),
    );
    bytes.extend_from_slice(&frame);
    fs::write(path, &bytes).expect("write");
    frame.len()
}

#[test]
fn a_new_journal_is_a_marked_empty_mva_file() {
    let dir = TempDir::new("new");
    let path = dir.journal();
    let journal = Journal::create(&path).expect("create");
    assert!(journal.reduced_durability().is_none());
    assert!(journal.rescued_tail().is_none());
    drop(journal);

    let bytes = fs::read(&path).expect("read");
    assert_eq!(bytes.len(), 32, "a header and nothing else");
    assert_eq!(
        FileHeader::decode(&bytes).expect("header"),
        FileHeader::journal()
    );

    let contents = read_journal(&path).expect("read");
    assert_eq!(contents.records, vec![]);
    assert_eq!(contents.commits, 0);
    assert!(contents.state.is_empty());
    assert_eq!(contents.damage, None);
}

#[test]
fn create_refuses_to_overwrite_and_open_or_create_does_both() {
    let dir = TempDir::new("create");
    let path = dir.journal();
    let mut journal = Journal::open_or_create(&path).expect("create");
    journal
        .apply(&UserRecord::favorite(A, true))
        .expect("apply");
    drop(journal);
    let len = len_of(&path);

    assert!(
        matches!(
            error(Journal::create(&path)),
            CoreError::Io(ref e) if e.kind() == std::io::ErrorKind::AlreadyExists
        ),
        "an existing journal is never overwritten"
    );
    assert_eq!(len_of(&path), len);

    // The second call opens it, and the first change is still there.
    let mut journal = Journal::open_or_create(&path).expect("open");
    journal
        .apply(&UserRecord::favorite(B, true))
        .expect("apply");
    let favorites = read_journal(&path).expect("read").state.favorites;
    assert_eq!(favorites, BTreeSet::from([A, B]));
    assert!(len_of(&path) > len);

    // A folder that does not exist is an error, not a folder made in the
    // user's name without asking.
    let err = Journal::open_or_create(dir.join("no-such-folder/journal.mva"))
        .err()
        .expect("no folder");
    assert!(matches!(err, CoreError::Io(ref e) if e.kind() == std::io::ErrorKind::NotFound));
    assert!(!dir.join("no-such-folder").exists());
}

#[test]
fn every_change_is_one_commit_and_the_state_is_their_sum() {
    let dir = TempDir::new("state");
    let path = written(&dir);

    let contents = read_journal(&path).expect("read");
    assert_eq!(contents.records, records(), "in log order");
    assert_eq!(
        contents.commits,
        records().len() as u64,
        "one commit per change"
    );
    assert_eq!(contents.pending, vec![]);
    assert_eq!(contents.damage, None);
    assert_eq!(contents.state, expected_state());
    // Tags are compared exactly: `Paris` and `paris` were two tags.
    assert_eq!(contents.state.tags[&A].len(), 1);

    let replay = replay(&fs::read(&path).expect("read")).expect("replay");
    assert!(replay.is_journal());
    assert_eq!(replay.entries, vec![], "a journal holds no originals");
    assert_eq!(replay.user_records, records());
    assert!(!replay.sealed, "the journal is never sealed");

    // The streaming reader hands out the same records.
    let mut reader = albumen_core::PackReader::open(&path).expect("open");
    let mut seen = Vec::new();
    while let Some(item) = reader.next_item().expect("next") {
        if let Item::UserData { record, .. } = item {
            seen.push(record);
        }
    }
    assert_eq!(seen, records());
}

#[test]
fn removing_an_album_removes_its_members() {
    let mut state = expected_state();
    assert_eq!(state.members[&9].len(), 1);
    state.apply(&UserRecord::remove_album(9).expect("album"));
    assert_eq!(state.albums, BTreeMap::new());
    assert_eq!(state.members, BTreeMap::new());
    assert_eq!(
        state.next_album_id(),
        1,
        "with no album left, IDs start again at 1"
    );

    state.apply(&UserRecord::album(40, "Later").expect("album"));
    assert_eq!(state.next_album_id(), 41);
    state.apply(&UserRecord::album_member(40, B, true).expect("member"));
    assert_eq!(state.next_album_id(), 41, "a member does not take an ID");
    assert_eq!(state.members[&40], BTreeSet::from([B]));
    // Removing the last member of an album leaves the album itself.
    state.apply(&UserRecord::album_member(40, B, false).expect("member"));
    assert_eq!(state.members, BTreeMap::new());
    assert_eq!(state.albums[&40], "Later");
}

#[test]
fn the_state_goes_back_to_records_and_round_trips() {
    let state = expected_state();
    let records = state.to_records();
    assert_eq!(UserState::from_records(&records), state);
    // Only the current state: nothing that was removed comes back.
    assert_eq!(records.len(), 4, "an album, a member, a tag and a favorite");
    for record in &records {
        assert_eq!(record.action, albumen_format::Action::Set);
    }
    // Written to a journal, they give the same state.
    let dir = TempDir::new("compact");
    let path = dir.journal();
    let mut journal = Journal::create(&path).expect("create");
    for record in &records {
        journal.apply(record).expect("apply");
    }
    assert_eq!(read_journal(&path).expect("read").state, state);
}

#[test]
fn a_pack_writer_refuses_the_journal_and_the_journal_refuses_a_pack() {
    let dir = TempDir::new("refuse");
    let path = written(&dir);
    let len = len_of(&path);

    let text = said(albumen_core::PackWriter::open(&path));
    assert!(text.contains("user-data journal"), "{text}");
    // `ingest` refuses it too, and writes nothing.
    let input = dir.join("photo.jpg");
    fs::write(&input, b"bytes of a photo").expect("write");
    let text = said(ingest(
        &path,
        &[IngestItem {
            source: input.clone(),
            stored_as: PathBuf::from("photo.jpg"),
        }],
        IngestOptions::default(),
    ));
    assert!(text.contains("user-data journal"), "{text}");
    assert_eq!(len_of(&path), len);

    // The other way round: a pack is not a journal.
    let pack = dir.join("photos.mva");
    ingest(
        &pack,
        &[IngestItem {
            source: input,
            stored_as: PathBuf::from("photo.jpg"),
        }],
        IngestOptions::default(),
    )
    .expect("ingest");
    for text in [
        said(Journal::open(&pack)),
        said(Journal::open_or_create(&pack)),
        said(read_journal(&pack)),
    ] {
        assert!(text.contains("not the user-data journal"), "{text}");
    }

    // Not a `.mva` file at all.
    fs::write(dir.join("notes.txt"), b"not a journal").expect("write");
    let err = Journal::open_or_create(dir.join("notes.txt"))
        .err()
        .expect("not a journal");
    assert!(matches!(err, CoreError::Format(_)), "{err}");
}

#[test]
fn a_record_that_breaks_the_rules_writes_nothing() {
    let dir = TempDir::new("rules");
    let path = dir.journal();
    let mut journal = Journal::create(&path).expect("create");
    journal
        .apply(&UserRecord::favorite(A, true))
        .expect("apply");
    let len = len_of(&path);

    let too_long = "x".repeat(albumen_format::MAX_USER_TEXT_LEN + 1);
    let tag = |text: String| UserRecord {
        kind: albumen_format::Kind::Tag,
        action: albumen_format::Action::Set,
        subject: albumen_format::Subject::Tag { original: B, text },
    };
    let refused = [
        // An album whose ID is 0.
        UserRecord {
            kind: albumen_format::Kind::Album,
            action: albumen_format::Action::Set,
            subject: albumen_format::Subject::Album {
                album: 0,
                name: "no ID".into(),
            },
        },
        // Text with a NUL byte, and text past the cap.
        tag("a\0b".into()),
        tag(too_long),
        // A subject that does not go with the record's kind.
        UserRecord {
            kind: albumen_format::Kind::Favorite,
            action: albumen_format::Action::Set,
            subject: albumen_format::Subject::Tag {
                original: B,
                text: "a tag on a favorite".into(),
            },
        },
    ];
    for record in &refused {
        let err = error(journal.apply(record));
        assert!(matches!(err, CoreError::Format(_)), "{record:?}: {err}");
        assert_eq!(len_of(&path), len, "a refused record writes nothing");
    }
    // The writer is not poisoned by a refusal.
    journal
        .apply(&UserRecord::caption(A, "fine").expect("caption"))
        .expect("apply");
    assert!(len_of(&path) > len);
    let contents = read_journal(&path).expect("read");
    assert_eq!(contents.commits, 2);
    assert_eq!(contents.state.favorites, BTreeSet::from([A]));
}

#[test]
fn an_interrupted_change_is_cut_out_and_saved_first() {
    let dir = TempDir::new("torn");
    let path = written(&dir);
    let committed_len = len_of(&path);
    let torn_len = append_frame(
        &path,
        &UserRecord::caption(B, "lost to a crash").expect("caption"),
    );

    // A reader reports it as pending, never committed.
    let contents = read_journal(&path).expect("read");
    assert_eq!(contents.records, records());
    assert_eq!(contents.pending.len(), 1);
    assert_eq!(contents.state, expected_state());
    assert_eq!(contents.damage, None);

    let mut journal = Journal::open(&path).expect("open");
    let saved = journal
        .rescued_tail()
        .expect("the tail was saved")
        .to_path_buf();
    assert_eq!(saved, dir.join(format!("journal.mva.torn-{committed_len}")));
    assert_eq!(len_of(&saved), torn_len as u64);
    assert_eq!(len_of(&path), committed_len, "cut back to the last commit");

    // The next change goes where the cut was, and the journal is whole.
    journal
        .apply(&UserRecord::favorite(B, false))
        .expect("apply");
    assert_eq!(journal.rescued_tail(), Some(saved.as_path()));
    drop(journal);
    let contents = read_journal(&path).expect("read");
    let mut all = records();
    all.push(UserRecord::favorite(B, false));
    assert_eq!(contents.records, all);
    assert_eq!(contents.commits, all.len() as u64);
    assert_eq!(contents.pending, vec![]);
    assert_eq!(contents.damage, None);

    // A torn tail that is also damaged, with nothing intact after it, is
    // still cut out and saved.
    let committed_len = len_of(&path);
    append_frame(
        &path,
        &UserRecord::caption(B, "torn and damaged").expect("caption"),
    );
    let mut bytes = fs::read(&path).expect("read");
    bytes[committed_len as usize + 40] ^= 1;
    fs::write(&path, &bytes).expect("write");
    let contents = read_journal(&path).expect("read");
    assert_eq!(contents.records, all);
    assert!(matches!(
        contents.damage,
        Some(FormatError::BadPayloadChecksum { .. })
    ));
    let journal = Journal::open(&path).expect("open");
    assert!(journal.rescued_tail().is_some());
    assert_eq!(len_of(&path), committed_len);
}

#[test]
fn a_damaged_journal_with_an_intact_frame_after_the_damage_is_left_alone() {
    let dir = TempDir::new("needs-recovery");
    let path = written(&dir);
    let committed_len = len_of(&path);
    // A damaged record frame, then a whole one. Nothing commits either,
    // but a writer cannot know that from the bytes alone.
    append_frame(&path, &UserRecord::caption(B, "damaged").expect("caption"));
    let mut bytes = fs::read(&path).expect("read");
    bytes[committed_len as usize + 45] ^= 1;
    fs::write(&path, &bytes).expect("write");
    let next = len_of(&path);
    let whole_len = append_frame(&path, &UserRecord::favorite(B, false));
    let full_len = len_of(&path);

    let err = error(Journal::open(&path));
    match err {
        CoreError::NotWritable(albumen_core::NotWritable::NeedsRecovery { damage, next_valid }) => {
            assert!(damage.offset().is_some());
            assert_eq!(next_valid, next);
        }
        other => panic!("wrong error: {other}"),
    }
    assert_eq!(len_of(&path), full_len, "the file was not modified");
    assert_eq!(whole_len, 102);
    assert!(
        !dir.join(format!("journal.mva.torn-{committed_len}"))
            .exists(),
        "nothing was cut"
    );
    // What was committed before the damage is still read.
    let contents = read_journal(&path).expect("read");
    assert_eq!(contents.records, records());
    assert!(contents.damage.is_some());
}

#[test]
fn truncation_at_every_offset_never_loses_a_committed_change() {
    let dir = TempDir::new("truncate");
    let path = written(&dir);
    let bytes = fs::read(&path).expect("read");
    let len = bytes.len();
    let mut reopened = 0;
    for cut in 0..=len {
        // Read from memory: the walk is the same one, and thousands of
        // small files are slow to write.
        if cut < 32 {
            let err = error(read_from(&bytes[..cut]));
            assert!(matches!(
                err,
                CoreError::Format(FormatError::TooShort { .. })
            ));
            continue;
        }
        let contents = read_from(&bytes[..cut]).unwrap_or_else(|e| panic!("cut {cut}: {e}"));
        let kept = contents.records.len();
        assert_eq!(&contents.records[..], &records()[..kept], "cut {cut}");
        assert_eq!(
            contents.commits as usize, kept,
            "cut {cut}: one commit per change"
        );
        assert!(
            kept + contents.pending.len() <= records().len(),
            "cut {cut}"
        );

        // A writer reopens the prefix, cuts any torn tail, and the next
        // change lands after the last commit. Each reopen flushes twice,
        // so this is done at every thirty-second offset: every kind of cut,
        // inside a header, a payload and a checksum, is still covered.
        if cut % 32 == 1 || cut == len {
            let copy = dir.join(format!("cut-{cut}.mva"));
            fs::write(&copy, &bytes[..cut]).expect("write");
            let after_cut = UserRecord::caption(B, "after the cut").expect("caption");
            Journal::open(&copy)
                .expect("reopen")
                .apply(&after_cut)
                .expect("apply");
            let after = read_journal(&copy).expect("read");
            let mut expected = records()[..kept].to_vec();
            expected.push(after_cut);
            assert_eq!(after.records, expected, "cut {cut}");
            assert_eq!(after.commits as usize, expected.len(), "cut {cut}");
            assert_eq!(after.damage, None, "cut {cut}");
            reopened += 1;
        }
    }
    let expected = (32..=len)
        .filter(|cut| cut % 32 == 1 || *cut == len)
        .count();
    assert_eq!(reopened, expected);
    assert!(reopened > 30, "every part of a commit is covered");
}

/// Reads a journal held in memory.
fn read_from(bytes: &[u8]) -> Result<albumen_core::JournalContents, CoreError> {
    read_journal_from(albumen_core::PackReader::new(std::io::Cursor::new(
        bytes.to_vec(),
    ))?)
}

#[test]
fn a_bit_flip_never_panics_or_changes_a_committed_change() {
    let dir = TempDir::new("flip");
    let path = written(&dir);
    let bytes = fs::read(&path).expect("read");
    let mut damaged = 0;
    for index in 0..bytes.len() {
        for bit in 0..8 {
            let mut bad = bytes.clone();
            bad[index] ^= 1 << bit;
            let what = format!("byte {index} bit {bit}");
            match read_from(&bad) {
                // Clearing the journal flag makes the file something else.
                Err(CoreError::NotWritable(albumen_core::NotWritable::NotAJournal(_))) => {
                    assert_eq!((index, bit), (14, 1), "{what}");
                }
                // The rest of the header: refused, or padding and a
                // reader-safe flag that changes nothing.
                Err(err) if index < 16 => {
                    assert!(matches!(err, CoreError::Format(_)), "{what}: {err}")
                }
                Err(other) => panic!("{what}: {other}"),
                Ok(contents) => {
                    let kept = contents.records.len();
                    assert_eq!(&contents.records[..], &records()[..kept], "{what}");
                    if index >= 32 {
                        assert!(contents.damage.is_some(), "{what}: damage must be detected");
                    }
                }
            }
            damaged += 1;
        }
    }
    assert_eq!(damaged, bytes.len() * 8);
    // The file-based read agrees with the one from memory on the whole
    // journal, and on a damaged one.
    assert_eq!(read_journal(&path).expect("read").records, records());
    let mut bad = bytes.clone();
    bad[200] ^= 1;
    let from_file = read_from(&bad).expect("read");
    fs::write(&path, &bad).expect("write");
    assert_eq!(read_journal(&path).expect("read"), from_file);
}

#[test]
fn a_missing_journal_is_an_error_not_a_new_one() {
    let dir = TempDir::new("missing");
    for err in [
        error(Journal::open(dir.journal())),
        error(read_journal(dir.journal())),
    ] {
        assert!(matches!(err, CoreError::Io(ref e) if e.kind() == std::io::ErrorKind::NotFound));
    }
    assert!(!dir.journal().exists());
}

#[test]
fn the_writers_output_is_what_the_spec_says_byte_for_byte() {
    let dir = TempDir::new("layout");
    let path = dir.journal();
    let record = UserRecord::favorite(A, true);
    let mut journal = Journal::create(&path).expect("create");
    let commit = journal.apply(&record).expect("apply");
    drop(journal);

    let bytes = fs::read(&path).expect("read");
    // Header, the record's frame (68 + 34), and a commit record (68 + 64).
    assert_eq!(bytes.len(), 32 + 102 + 132);
    assert_eq!(commit.sequence, 1);
    assert_eq!(commit.offset, 134);
    assert_eq!(commit.entries, 0);
    assert!(!commit.sealed);
    let expected = encode_frame(
        ItemType::UserData.to_u8(),
        0,
        32,
        &record.encode().expect("e"),
    );
    assert_eq!(&bytes[32..134], &expected[..]);
    let header = FrameHeader::decode(&bytes[134..], 134).expect("header");
    assert_eq!(header.item_type, ItemType::CommitRecord.to_u8());
    assert_eq!(header.payload_len, 64);
    let commit_record = CommitRecord::decode(&bytes[170..234]).expect("record");
    assert_eq!(commit_record.sequence, 1);
    assert_eq!(
        commit_record.entry_count, 0,
        "a journal's commit holds no entries"
    );
    assert_eq!(commit_record.first_entry_offset, 0);
    assert_eq!(commit_record.flags, 0, "never sealed");
}
