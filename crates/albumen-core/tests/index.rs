//! The SQLite index as a cache of the packs.
//!
//! The oracle, from `SPEC.md` section 14 and ADR 0006:
//!
//! - one row per committed entry, holding exactly what the pack holds for
//!   it, names as bytes;
//! - entries of an interrupted commit are not indexed, and a damaged pack
//!   has what was committed before the damage;
//! - a pack is current while its file's length is what it was when it was
//!   read, and stale or missing otherwise;
//! - the index holds exactly the packs given, and a file that is not an
//!   Albumen index is never touched.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use albumen_core::{
    index_status, packs_in, rebuild_index, DatedFilter, Index, IndexError, IndexedEntry, PackState,
    PackWriter,
};
use albumen_format::{CodecId, Entry, NameEncoding, FILE_HEADER_SIZE, FRAME_HEADER_SIZE};
use rusqlite::Connection;

/// A fresh directory for one test. Removed when dropped.
struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock after the epoch")
            .as_nanos();
        let path = std::env::temp_dir()
            .join("albumen-core-tests")
            .join(format!("{}-{}-{nanos}", std::process::id(), tag));
        fs::create_dir_all(&path).expect("create temp dir");
        Self(path)
    }

    fn join(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// The offset of an entry's frame, as the writer placed it.
type EntryOffset = u64;

fn entry_for(block_offset: u64, name: &[u8], original: &[u8]) -> Entry {
    Entry {
        block_offset,
        original_size: original.len() as u64,
        modified_secs: 1_700_000_000,
        modified_nanos: 0,
        name_encoding: Entry::encoding_for(name),
        name: name.to_vec(),
        original_blake3: *blake3::hash(original).as_bytes(),
        codec: CodecId::Stored,
        optional: vec![],
    }
}

/// Adds one original as a block plus an entry, without committing.
fn add_one(writer: &mut PackWriter, name: &[u8], original: &[u8]) -> EntryOffset {
    let block = writer
        .add_block(CodecId::Stored, &[3, 0], original)
        .expect("add block");
    writer
        .add_entry(&entry_for(block, name, original))
        .expect("add entry")
}

/// A pack of two commits: `first` in the first, `second` in the second.
/// Returns each entry's frame offset.
fn two_commits(path: &Path, first: &[u8], second: &[u8]) -> (EntryOffset, EntryOffset) {
    let mut writer = PackWriter::create(path).expect("create");
    let a = add_one(&mut writer, b"a.jpg", first);
    writer.commit().expect("commit");
    let b = add_one(&mut writer, b"dir/b.jpg", second);
    writer.commit().expect("commit");
    (a, b)
}

/// A block's payload: codec, params length, the params, the data.
fn payload_len(original: &[u8]) -> i64 {
    (2 + 2 + original.len()) as i64
}

/// One row of the index: hash, frame offset, block payload length,
/// original length, codec ID, name, name encoding.
type Row = ([u8; 32], i64, i64, i64, i64, Vec<u8>, i64);

/// The index's rows, in frame order.
fn rows(index: &Path) -> Vec<Row> {
    let conn = Connection::open(index).expect("open the index");
    let mut stmt = conn
        .prepare(
            "SELECT hash, frame_offset, payload_length, original_length, codec_id, name, name_encoding
             FROM entries ORDER BY frame_offset",
        )
        .expect("prepare");
    stmt.query_map([], |row| {
        Ok((
            {
                let mut hash = [0u8; 32];
                row.get::<_, Vec<u8>>(0)?
                    .iter()
                    .enumerate()
                    .for_each(|(i, b)| hash[i] = *b);
                hash
            },
            row.get(1)?,
            row.get(2)?,
            row.get(3)?,
            row.get(4)?,
            row.get(5)?,
            row.get(6)?,
        ))
    })
    .expect("query")
    .map(|row| row.expect("row"))
    .collect()
}

#[test]
fn one_row_per_committed_entry_with_what_the_pack_holds() {
    let dir = TempDir::new("index-rows");
    let pack = dir.join("a.mva");
    let (a, b) = two_commits(&pack, b"one original", b"another, longer original");
    let index = dir.join("index.sqlite");

    let report = rebuild_index(&index, std::slice::from_ref(&pack)).expect("rebuild");

    assert_eq!(report.packs.len(), 1);
    assert_eq!(report.packs[0].entries, 2);
    assert_eq!(report.packs[0].pending, 0);
    assert!(report.packs[0].damage.is_none());
    assert_eq!(
        report.packs[0].file_length,
        fs::metadata(&pack).expect("pack").len()
    );
    assert!(report.skipped.is_empty());
    assert!(!report.started_over);
    assert_eq!(report.removed, 0);

    let hash = |bytes: &[u8]| *blake3::hash(bytes).as_bytes();
    assert_eq!(
        rows(&index),
        vec![
            (
                hash(b"one original"),
                a as i64,
                payload_len(b"one original"),
                12,
                i64::from(CodecId::Stored.to_u8()),
                b"a.jpg".to_vec(),
                0
            ),
            (
                hash(b"another, longer original"),
                b as i64,
                payload_len(b"another, longer original"),
                24,
                i64::from(CodecId::Stored.to_u8()),
                b"dir/b.jpg".to_vec(),
                0
            ),
        ]
    );
    assert_eq!(Index::open(&index).expect("open").len().expect("count"), 2);
}

#[test]
fn a_name_is_kept_as_its_bytes_with_its_encoding() {
    let dir = TempDir::new("index-name");
    let pack = dir.join("a.mva");
    let mut writer = PackWriter::create(&pack).expect("create");
    // Raw bytes that are not UTF-8: a name from Linux, as the pack holds it.
    let raw = [0xFF, b'a', 0xFE, b'b'];
    let block = writer
        .add_block(CodecId::Stored, &[], b"bytes")
        .expect("add block");
    let mut entry = entry_for(block, &raw, b"bytes");
    entry.name_encoding = NameEncoding::Raw;
    let offset = writer.add_entry(&entry).expect("add entry");
    let utf8 = add_one(&mut writer, "caf\u{e9}.jpg".as_bytes(), b"two");
    writer.commit().expect("commit");
    let index = dir.join("index.sqlite");

    rebuild_index(&index, &[pack]).expect("rebuild");

    let rows = rows(&index);
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].5, raw.to_vec());
    assert_eq!(rows[0].6, i64::from(NameEncoding::Raw.to_u8()));
    assert_eq!(rows[0].1, offset as i64);
    assert_eq!(rows[1].5, "caf\u{e9}.jpg".as_bytes().to_vec());
    assert_eq!(rows[1].6, i64::from(NameEncoding::Utf8.to_u8()));
    assert_eq!(rows[1].1, utf8 as i64);
}

#[test]
fn entries_of_an_interrupted_commit_are_not_indexed() {
    let dir = TempDir::new("index-pending");
    let pack = dir.join("a.mva");
    let mut writer = PackWriter::create(&pack).expect("create");
    add_one(&mut writer, b"a.jpg", b"committed");
    writer.commit().expect("commit");
    add_one(&mut writer, b"b.jpg", b"interrupted");
    drop(writer);
    let index = dir.join("index.sqlite");

    let report = rebuild_index(&index, std::slice::from_ref(&pack)).expect("rebuild");

    assert_eq!(report.packs[0].entries, 1);
    assert_eq!(report.packs[0].pending, 1);
    assert!(report.packs[0].damage.is_none());
    assert_eq!(rows(&index).len(), 1);
    assert_eq!(rows(&index)[0].5, b"a.jpg".to_vec());
}

#[test]
fn a_damaged_pack_has_what_was_committed_before_the_damage() {
    let dir = TempDir::new("index-damaged");
    let pack = dir.join("a.mva");
    let mut writer = PackWriter::create(&pack).expect("create");
    let a = add_one(&mut writer, b"a.jpg", b"first commit's original");
    writer.commit().expect("commit");
    let block = writer
        .add_block(CodecId::Stored, &[], b"second commit's original")
        .expect("add block");
    add_one(&mut writer, b"b.jpg", b"second commit's original");
    writer.commit().expect("commit");
    // One byte flipped inside the second commit's block: its frame's
    // checksum no longer matches.
    let mut bytes = fs::read(&pack).expect("read the pack");
    let inside = block as usize + FRAME_HEADER_SIZE + 2 + 5;
    bytes[inside] ^= 0x01;
    fs::write(&pack, &bytes).expect("write the pack");
    let index = dir.join("index.sqlite");

    let report = rebuild_index(&index, &[pack]).expect("rebuild");

    assert_eq!(report.packs[0].entries, 1);
    assert!(report.packs[0].damage.is_some());
    let rows = rows(&index);
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].1, a as i64);
    assert_eq!(rows[0].5, b"a.jpg".to_vec());
}

#[test]
fn a_pack_is_current_while_its_length_is_unchanged_and_stale_otherwise() {
    let dir = TempDir::new("index-stale");
    let pack = dir.join("a.mva");
    two_commits(&pack, b"one", b"two");
    let index = dir.join("index.sqlite");

    rebuild_index(&index, std::slice::from_ref(&pack)).expect("rebuild");
    let indexed_length = fs::metadata(&pack).expect("len").len();
    let current = index_status(&index, std::slice::from_ref(&pack)).expect("status");
    assert!(current.existed);
    assert_eq!(current.packs[0].state, PackState::Current { entries: 2 });
    assert_eq!(current.problems(), 0);
    assert_eq!(current.unchecked, 0);

    // A commit appended: longer, so stale.
    let mut writer = PackWriter::open(&pack).expect("open");
    add_one(&mut writer, b"c.jpg", b"three");
    writer.commit().expect("commit");
    let now = fs::metadata(&pack).expect("len").len();
    assert!(now > indexed_length);
    let stale = index_status(&index, std::slice::from_ref(&pack)).expect("status");
    assert_eq!(
        stale.packs[0].state,
        PackState::Stale {
            entries: 2,
            indexed_length,
            now,
        }
    );
    assert_eq!(stale.problems(), 1);

    // Indexed again: current, with the new entry.
    rebuild_index(&index, std::slice::from_ref(&pack)).expect("rebuild again");
    let again = index_status(&index, std::slice::from_ref(&pack)).expect("status");
    assert_eq!(again.packs[0].state, PackState::Current { entries: 3 });
    assert!(again.existed);

    // Cut shorter: stale too, although nothing new was appended.
    let len = fs::metadata(&pack).expect("len").len();
    let file = fs::OpenOptions::new()
        .write(true)
        .open(&pack)
        .expect("open to cut");
    file.set_len(len - 1).expect("cut");
    drop(file);
    let shorter = index_status(&index, &[pack]).expect("status");
    assert!(matches!(
        shorter.packs[0].state,
        PackState::Stale { now, .. } if now == len - 1
    ));
}

#[test]
fn a_pack_that_is_gone_cannot_be_named_and_one_never_indexed_is_not_indexed() {
    let dir = TempDir::new("index-missing");
    let here = dir.join("here");
    fs::create_dir_all(&here).expect("here");
    let a = here.join("a.mva");
    let b = here.join("b.mva");
    let c = here.join("c.mva");
    two_commits(&a, b"one", b"two");
    two_commits(&b, b"one", b"two");
    two_commits(&c, b"one", b"two");
    let index = dir.join("index.sqlite");
    rebuild_index(&index, &[a.clone(), b.clone()]).expect("rebuild");

    fs::remove_file(&b).expect("remove b");
    // Named through the folder they are all in, the packs are a, c.
    let report = index_status(&index, &[dir.join("here")]).expect("status");

    assert_eq!(report.packs[0].state, PackState::Current { entries: 2 });
    assert_eq!(report.packs[1].state, PackState::NotIndexed);
    assert_eq!(report.problems(), 1);
    // `b` is in the index, its file is gone, and it could not be given.
    assert_eq!(report.unchecked, 1);

    // Named directly, a file that is not there is an error, not a pack
    // that is "missing": a misspelled name must not pass for a result.
    let err = index_status(&index, &[b]).expect_err("no such pack");
    assert!(
        matches!(err, IndexError::Io(ref e) if e.kind() == std::io::ErrorKind::NotFound),
        "{err}"
    );
}

#[test]
fn with_no_index_every_pack_is_not_indexed() {
    let dir = TempDir::new("index-none");
    let pack = dir.join("a.mva");
    two_commits(&pack, b"one", b"two");
    let index = dir.join("index.sqlite");

    let report = index_status(&index, &[pack]).expect("status");

    assert!(!report.existed);
    assert_eq!(report.packs[0].state, PackState::NotIndexed);
    assert!(!index.exists(), "status makes nothing");
}

#[test]
fn a_folder_means_every_pack_directly_inside_it_and_the_journal_is_skipped() {
    let dir = TempDir::new("index-folder");
    let photos = dir.join("photos");
    fs::create_dir_all(&photos).expect("photos folder");
    two_commits(&photos.join("b.mva"), b"one", b"two");
    two_commits(&photos.join("a.mva"), b"one", b"two");
    // A pack in a folder inside the folder is not "directly inside".
    fs::create_dir_all(photos.join("deep")).expect("deep folder");
    two_commits(&photos.join("deep").join("c.mva"), b"x", b"y");
    fs::write(photos.join("notes.txt"), b"not a pack").expect("notes");
    fs::write(photos.join("a.mva.thumbs"), b"not a pack either").expect("thumbs");
    albumen_core::Journal::create(photos.join("journal.mva")).expect("journal");
    let index = dir.join("index.sqlite");

    assert_eq!(
        packs_in(std::slice::from_ref(&photos)).expect("packs in"),
        vec![
            absolute(&photos.join("a.mva")),
            absolute(&photos.join("b.mva")),
            absolute(&photos.join("journal.mva")),
        ]
    );

    let report = rebuild_index(&index, &[photos]).expect("rebuild");

    let mut indexed: Vec<PathBuf> = report.packs.iter().map(|p| p.path.clone()).collect();
    indexed.sort();
    assert_eq!(
        indexed,
        vec![
            absolute(&dir.join("photos/a.mva")),
            absolute(&dir.join("photos/b.mva"))
        ]
    );
    assert_eq!(report.skipped.len(), 1);
    assert_eq!(
        report.skipped[0].0,
        absolute(&dir.join("photos/journal.mva"))
    );
    assert!(
        report.skipped[0].1.contains("journal"),
        "{}",
        report.skipped[0].1
    );
    assert_eq!(Index::open(&index).expect("open").len().expect("count"), 4);
}

/// A path as the index names it, for comparing against the index.
fn absolute(path: &Path) -> PathBuf {
    let found = fs::canonicalize(path).expect("the file is there");
    let text = found.to_string_lossy();
    if let Some(rest) = text.strip_prefix(r"\\?\") {
        PathBuf::from(rest)
    } else {
        found
    }
}

#[test]
fn a_pack_given_twice_is_indexed_once() {
    let dir = TempDir::new("index-twice");
    let pack = dir.join("a.mva");
    two_commits(&pack, b"one", b"two");
    let index = dir.join("index.sqlite");

    let report = rebuild_index(&index, &[pack.clone(), dir.0.clone(), pack]).expect("rebuild");

    assert_eq!(report.packs.len(), 1);
    assert_eq!(report.packs[0].entries, 2);
}

#[test]
fn the_index_holds_exactly_the_packs_given() {
    let dir = TempDir::new("index-replace");
    let a = dir.join("a.mva");
    let b = dir.join("b.mva");
    two_commits(&a, b"one", b"two");
    two_commits(&b, b"one", b"two");
    let index = dir.join("index.sqlite");
    rebuild_index(&index, &[a.clone(), b.clone()]).expect("rebuild both");

    let report = rebuild_index(&index, std::slice::from_ref(&a)).expect("rebuild a only");

    assert_eq!(report.removed, 1);
    let held = Index::open(&index).expect("open").packs().expect("packs");
    assert_eq!(held.len(), 1);
    assert_eq!(held[0].path, absolute(&a));
    assert_eq!(held[0].entries, 2);
    let gone = index_status(&index, &[b]).expect("status");
    assert_eq!(gone.packs[0].state, PackState::NotIndexed);
}

#[test]
fn what_is_not_a_pack_is_skipped_and_the_rest_are_indexed() {
    let dir = TempDir::new("index-skip");
    let a = dir.join("a.mva");
    let not_a_pack = dir.join("notes.mva");
    two_commits(&a, b"one", b"two");
    fs::write(&not_a_pack, b"this is not a pack").expect("notes");
    let index = dir.join("index.sqlite");

    let report = rebuild_index(&index, &[not_a_pack.clone(), a.clone()]).expect("rebuild");

    assert_eq!(report.packs.len(), 1);
    assert_eq!(report.packs[0].path, absolute(&a));
    let skipped: Vec<PathBuf> = report.skipped.iter().map(|(p, _)| p.clone()).collect();
    assert_eq!(skipped, vec![absolute(&not_a_pack)]);
    assert!(
        report.skipped.iter().all(|(_, reason)| !reason.is_empty()),
        "{:?}",
        report.skipped
    );
    assert_eq!(Index::open(&index).expect("open").len().expect("count"), 2);
}

#[test]
fn a_file_that_is_not_an_index_is_refused_and_left_alone() {
    let dir = TempDir::new("index-foreign");
    let pack = dir.join("a.mva");
    two_commits(&pack, b"one", b"two");
    let index = dir.join("index.sqlite");
    fs::write(&index, b"someone's file, not a database").expect("foreign file");

    let err = rebuild_index(&index, std::slice::from_ref(&pack)).expect_err("refused");

    assert!(matches!(err, IndexError::NotAnIndex(_)), "{err}");
    let err = index_status(&index, &[pack]).expect_err("refused");
    assert!(matches!(err, IndexError::NotAnIndex(_)), "{err}");
    assert_eq!(
        fs::read(&index).expect("unchanged"),
        b"someone's file, not a database"
    );
}

#[test]
fn a_sqlite_file_that_is_not_an_albumen_index_is_left_alone() {
    let dir = TempDir::new("index-foreign-db");
    let index = dir.join("index.sqlite");
    let conn = Connection::open(&index).expect("make a database");
    conn.execute_batch("CREATE TABLE theirs (x INTEGER); INSERT INTO theirs VALUES (1);")
        .expect("their table");
    drop(conn);

    let err = Index::open(&index).expect_err("refused");

    assert!(matches!(err, IndexError::NotAnIndex(_)), "{err}");
    let conn = Connection::open(&index).expect("still a database");
    let count: i64 = conn
        .query_row("SELECT COUNT(*) FROM theirs", [], |r| r.get(0))
        .expect("their rows");
    assert_eq!(count, 1);
}

#[test]
fn an_index_of_another_schema_version_is_started_again_by_rebuild_only() {
    let dir = TempDir::new("index-schema");
    let pack = dir.join("a.mva");
    two_commits(&pack, b"one", b"two");
    let index = dir.join("index.sqlite");
    rebuild_index(&index, std::slice::from_ref(&pack)).expect("rebuild");
    let conn = Connection::open(&index).expect("open");
    conn.execute("UPDATE meta SET schema_version = 99", [])
        .expect("age the index");
    drop(conn);

    let err = index_status(&index, std::slice::from_ref(&pack)).expect_err("refused");
    assert!(
        matches!(err, IndexError::WrongSchema { found: 99, .. }),
        "{err}"
    );
    let err = Index::open_existing(&index).expect_err("refused");
    assert!(
        matches!(err, IndexError::WrongSchema { found: 99, .. }),
        "{err}"
    );

    let report = rebuild_index(&index, &[pack]).expect("started again");

    assert!(report.started_over);
    assert_eq!(Index::open(&index).expect("open").len().expect("count"), 2);
}

#[test]
fn opening_a_missing_index_makes_an_empty_one_and_status_does_not() {
    let dir = TempDir::new("index-make");
    let index = dir.join("library").join("index.sqlite");

    // The folder is the caller's to make.
    assert!(Index::open(&index).is_err());
    assert!(Index::open_existing(&index).expect("none").is_none());
    assert!(!dir.join("library").exists());

    fs::create_dir_all(dir.join("library")).expect("library");
    let made = Index::open(&index).expect("made");
    assert!(made.is_empty().expect("count"));
    assert_eq!(made.packs().expect("packs"), Vec::new());
    assert_eq!(made.path(), index.as_path());
    assert!(Index::open_existing(&index).expect("some").is_some());
}

#[test]
fn a_folder_that_is_not_there_is_an_error_and_nothing_is_indexed() {
    let dir = TempDir::new("index-no-folder");
    let index = dir.join("index.sqlite");

    let err = rebuild_index(&index, &[dir.join("no-such-folder")]).expect_err("no folder");

    assert!(
        matches!(err, IndexError::Io(ref e) if e.kind() == std::io::ErrorKind::NotFound),
        "{err}"
    );
    assert!(!index.exists(), "nothing was made for a failed rebuild");
}

#[test]
fn an_empty_file_is_skipped_and_a_header_alone_is_an_empty_pack() {
    let dir = TempDir::new("index-short");
    let empty = dir.join("empty.mva");
    let header_only = dir.join("header.mva");
    fs::write(&empty, b"").expect("empty");
    let pack = dir.join("real.mva");
    two_commits(&pack, b"one", b"two");
    let real = fs::read(&pack).expect("read");
    fs::write(&header_only, &real[..FILE_HEADER_SIZE]).expect("header only");
    let index = dir.join("index.sqlite");

    let report = rebuild_index(&index, &[empty.clone(), header_only.clone(), pack.clone()])
        .expect("rebuild");

    // A pack's header alone is a pack with nothing committed: valid, empty.
    assert_eq!(report.packs.len(), 2);
    assert_eq!(report.packs[0].path, absolute(&header_only));
    assert_eq!(report.packs[0].entries, 0);
    assert_eq!(report.packs[1].path, absolute(&pack));
    assert_eq!(report.packs[1].entries, 2);
    assert_eq!(report.skipped.len(), 1);
    assert_eq!(report.skipped[0].0, absolute(&empty));
}

#[test]
fn a_pack_with_no_commit_holds_nothing_for_the_index() {
    let dir = TempDir::new("index-uncommitted");
    let pack = dir.join("a.mva");
    let mut writer = PackWriter::create(&pack).expect("create");
    add_one(&mut writer, b"a.jpg", b"never committed");
    drop(writer);
    let index = dir.join("index.sqlite");

    let report = rebuild_index(&index, &[pack]).expect("rebuild");

    assert_eq!(report.packs[0].entries, 0);
    assert_eq!(report.packs[0].pending, 1);
    assert_eq!(rows(&index), Vec::new());
    // An empty pack is still a pack the index knows.
    let status = index_status(
        &index,
        &report
            .packs
            .iter()
            .map(|p| p.path.clone())
            .collect::<Vec<_>>(),
    )
    .expect("status");
    assert_eq!(status.packs[0].state, PackState::Current { entries: 0 });
}

#[test]
fn lookup_picks_the_lowest_pack_path_and_counts_the_copies() {
    let dir = TempDir::new("index-lookup");
    // Two packs, b named first on purpose: the pick rule is by path, not
    // by the order the packs were given or written.
    let a = dir.join("a.mva");
    let b = dir.join("b.mva");
    let mut writer = PackWriter::create(&a).expect("create a");
    let offset_in_a = add_one(&mut writer, b"dupe.jpg", b"the very same bytes");
    writer.commit().expect("commit a");
    let mut writer = PackWriter::create(&b).expect("create b");
    let offset_in_b = add_one(&mut writer, b"dupe.jpg", b"the very same bytes");
    writer.commit().expect("commit b");
    let index = dir.join("index.sqlite");
    let report = rebuild_index(&index, &[a.clone(), b.clone()]).expect("rebuild");
    assert_eq!(report.packs.len(), 2);

    let store = Index::open(&index).expect("open");
    let hash = *blake3::hash(b"the very same bytes").as_bytes();

    let found = store.lookup(&hash).expect("lookup").expect("found");
    assert_eq!(found.pack, absolute(&a), "the lowest pack path wins");
    assert_eq!(found.frame_offset, offset_in_a);
    assert_eq!(found.copies, 2);
    assert_eq!(found.name, b"dupe.jpg".to_vec());
    assert_eq!(found.original_length, b"the very same bytes".len() as u64);
    assert_eq!(found.codec_id, CodecId::Stored.to_u8());

    // A lookup is of one hash among all the entries: the other pack's row
    // is the second in the list, and the list holds both.
    let entries = store.entries().expect("entries");
    assert_eq!(entries.len(), 2);
    assert_eq!(entries[0].pack, absolute(&a));
    assert_eq!(entries[1].pack, absolute(&b));
    assert_eq!(entries[0].frame_offset, offset_in_a);
    assert_eq!(entries[1].frame_offset, offset_in_b);
    assert_eq!(entries[0], found);
}

#[test]
fn lookup_misses_what_is_not_indexed_and_entries_are_ordered() {
    let dir = TempDir::new("index-order");
    let here = dir.join("here");
    fs::create_dir_all(&here).expect("here");
    // Two packs whose paths sort opposite to the order they are indexed.
    let z = here.join("z.mva");
    let a = here.join("a.mva");
    let mut writer = PackWriter::create(&z).expect("create z");
    let in_z = add_one(&mut writer, b"in-z.jpg", b"first bytes");
    writer.commit().expect("commit z");
    let mut writer = PackWriter::create(&a).expect("create a");
    let in_a = add_one(&mut writer, b"in-a.jpg", b"second bytes");
    writer.commit().expect("commit a");
    let index = dir.join("index.sqlite");
    rebuild_index(&index, &[z.clone(), a.clone()]).expect("rebuild");

    let store = Index::open(&index).expect("open");
    let entries = store.entries().expect("entries");
    assert_eq!(
        entries
            .iter()
            .map(|entry| entry.name.clone())
            .collect::<Vec<_>>(),
        vec![b"in-a.jpg".to_vec(), b"in-z.jpg".to_vec()],
        "ordered by pack path, not by the order given"
    );
    assert_eq!(entries[0].frame_offset, in_a);
    assert_eq!(entries[1].frame_offset, in_z);

    let nowhere = *blake3::hash(b"never packed").as_bytes();
    assert_eq!(store.lookup(&nowhere).expect("lookup"), None);
}

#[test]
fn entries_and_lookup_hold_raw_bytes_for_a_raw_name() {
    let dir = TempDir::new("index-raw-name");
    let pack = dir.join("a.mva");
    let mut writer = PackWriter::create(&pack).expect("create");
    let raw = [0xFF, b'a', 0xFE, b'b'];
    let block = writer
        .add_block(CodecId::Stored, &[], b"bytes")
        .expect("add block");
    let mut entry = entry_for(block, &raw, b"bytes");
    entry.name_encoding = NameEncoding::Raw;
    let offset = writer.add_entry(&entry).expect("add entry");
    writer.commit().expect("commit");
    let index = dir.join("index.sqlite");
    rebuild_index(&index, std::slice::from_ref(&pack)).expect("rebuild");

    let store = Index::open(&index).expect("open");
    let hash = *blake3::hash(b"bytes").as_bytes();
    let found = store.lookup(&hash).expect("lookup").expect("found");
    assert_eq!(found.name, raw.to_vec());
    assert_eq!(found.name_encoding, NameEncoding::Raw.to_u8());
    assert_eq!(found.frame_offset, offset);
    let entries = store.entries().expect("entries");
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0], found);
    assert_eq!(
        entries[0],
        IndexedEntry {
            hash,
            pack: absolute(&pack),
            frame_offset: offset,
            payload_length: 2 + b"bytes".len() as u64,
            original_length: b"bytes".len() as u64,
            codec_id: CodecId::Stored.to_u8(),
            name: raw.to_vec(),
            name_encoding: NameEncoding::Raw.to_u8(),
            copies: 1,
        }
    );
}

/// A JPEG whose EXIF says it was taken 2024-07-01 12:34:56, 640x480,
/// orientation 6, by "Albumen Cameras AC-1".
const CAMERA: &[u8] = include_bytes!("fixtures/exif-camera.jpg");

#[test]
fn search_names_finds_exact_bytes_and_nothing_folded() {
    let dir = TempDir::new("index-search");
    let pack = dir.join("a.mva");
    let mut writer = PackWriter::create(&pack).expect("create");
    let first = add_one(&mut writer, b"Paris 2019.jpg", b"first");
    let second = add_one(&mut writer, b"paris 2020.jpg", b"second");
    writer.commit().expect("commit");
    let index = dir.join("index.sqlite");
    rebuild_index(&index, std::slice::from_ref(&pack)).expect("rebuild");
    let store = Index::open(&index).expect("open");

    let found = store.search_names(b"Paris").expect("search");
    assert_eq!(found.len(), 1, "no case folding: {found:?}");
    assert_eq!(found[0].name, b"Paris 2019.jpg".to_vec());
    assert_eq!(found[0].frame_offset, first);

    let found = store.search_names(b"paris").expect("search");
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].frame_offset, second);

    let found = store.search_names(b".jpg").expect("search");
    assert_eq!(found.len(), 2);
    let found = store.search_names(b"Rome").expect("search");
    assert!(found.is_empty());
}

#[test]
fn by_taken_lists_only_dated_entries_oldest_first() {
    let dir = TempDir::new("index-taken");
    let pack = dir.join("a.mva");
    let mut writer = PackWriter::create(&pack).expect("create");
    let block = writer
        .add_block(CodecId::Stored, &[], CAMERA)
        .expect("add block");
    writer
        .add_entry(&entry_for(block, b"camera.jpg", CAMERA))
        .expect("add entry");
    let undated = add_one(&mut writer, b"no-date.jpg", b"undated original");
    writer.commit().expect("commit");
    let index = dir.join("index.sqlite");
    rebuild_index(&index, std::slice::from_ref(&pack)).expect("rebuild");

    // Without the metadata there is no date to sort by.
    let store = Index::open(&index).expect("open");
    assert!(store.by_taken().expect("by taken").is_empty());

    albumen_core::index_photos(&index, std::slice::from_ref(&pack), false).expect("photos");

    let taken = store.by_taken().expect("by taken");
    assert_eq!(taken.len(), 1, "the undated entry is not in the list");
    assert_eq!(taken[0].0.name, b"camera.jpg".to_vec());
    assert_eq!(taken[0].1, "2024-07-01 12:34:56");
    // The undated entry is still in the index as an entry.
    let entries = store.entries().expect("entries");
    assert_eq!(entries.len(), 2);
    assert!(entries.iter().any(|entry| entry.frame_offset == undated));
}

#[test]
fn by_taken_orders_two_dates_oldest_first() {
    let dir = TempDir::new("index-taken-order");
    let pack = dir.join("a.mva");
    let mut writer = PackWriter::create(&pack).expect("create");
    // Two originals whose cameras wrote different dates.
    const OLDER: &[u8] = include_bytes!("fixtures/exif-date-2020.jpg");
    const NEWER: &[u8] = include_bytes!("fixtures/exif-date-2023.jpg");
    for (name, bytes) in [(b"older.jpg" as &[u8], OLDER), (b"newer.jpg", NEWER)] {
        let block = writer
            .add_block(CodecId::Stored, &[], bytes)
            .expect("add block");
        writer
            .add_entry(&entry_for(block, name, bytes))
            .expect("add entry");
    }
    writer.commit().expect("commit");
    let index = dir.join("index.sqlite");
    rebuild_index(&index, std::slice::from_ref(&pack)).expect("rebuild");
    albumen_core::index_photos(&index, std::slice::from_ref(&pack), false).expect("photos");

    let taken = Index::open(&index)
        .expect("open")
        .by_taken()
        .expect("by taken");
    assert_eq!(taken.len(), 2);
    assert_eq!(taken[0].1, "2020-01-01 08:00:00");
    assert_eq!(taken[0].0.name, b"older.jpg".to_vec());
    assert_eq!(taken[1].1, "2023-12-24 18:30:00");
    assert_eq!(taken[1].0.name, b"newer.jpg".to_vec());
}

#[test]
fn dated_filters_by_camera_and_by_date_bounds() {
    let dir = TempDir::new("index-dated");
    let pack = dir.join("a.mva");
    let mut writer = PackWriter::create(&pack).expect("create");
    const OLDER: &[u8] = include_bytes!("fixtures/exif-date-2020.jpg");
    const NEWER: &[u8] = include_bytes!("fixtures/exif-date-2023.jpg");
    const CAMERA: &[u8] = include_bytes!("fixtures/exif-camera.jpg");
    for (name, bytes) in [
        (b"older.jpg" as &[u8], OLDER),
        (b"newer.jpg", NEWER),
        (b"camera.jpg", CAMERA),
    ] {
        let block = writer
            .add_block(CodecId::Stored, &[], bytes)
            .expect("add block");
        writer
            .add_entry(&entry_for(block, name, bytes))
            .expect("add entry");
    }
    writer.commit().expect("commit");
    let index = dir.join("index.sqlite");
    rebuild_index(&index, std::slice::from_ref(&pack)).expect("rebuild");
    albumen_core::index_photos(&index, std::slice::from_ref(&pack), false).expect("photos");
    let store = Index::open(&index).expect("open");

    // Everything: the same as by_taken.
    let all = store.dated(DatedFilter::default()).expect("dated");
    assert_eq!(all.len(), 3, "three dated originals");

    // A date range, both bounds inclusive.
    let filtered = store
        .dated(DatedFilter {
            from: Some("2020-06-01"),
            to: Some("2024-12-31"),
            ..DatedFilter::default()
        })
        .expect("dated");
    assert_eq!(
        filtered
            .iter()
            .map(|(entry, _)| entry.name.clone())
            .collect::<Vec<_>>(),
        vec![b"newer.jpg".to_vec(), b"camera.jpg".to_vec()],
        "2020-01-01 is out, the rest in date order"
    );
    let only_2020 = store
        .dated(DatedFilter {
            from: Some("2020-01-01"),
            to: Some("2020-01-01"),
            ..DatedFilter::default()
        })
        .expect("dated");
    assert_eq!(only_2020.len(), 1);
    assert_eq!(only_2020[0].0.name, b"older.jpg".to_vec());

    // The camera, by make and by model, exactly as stored.
    let by_make = store
        .dated(DatedFilter {
            camera: Some("Albumen Cameras"),
            ..DatedFilter::default()
        })
        .expect("dated");
    assert_eq!(by_make.len(), 1);
    assert_eq!(by_make[0].0.name, b"camera.jpg".to_vec());
    let by_model = store
        .dated(DatedFilter {
            camera: Some("AC-1"),
            ..DatedFilter::default()
        })
        .expect("dated");
    assert_eq!(by_model.len(), 1);
    let folded = store
        .dated(DatedFilter {
            camera: Some("albumen cameras"),
            ..DatedFilter::default()
        })
        .expect("dated");
    assert!(folded.is_empty(), "no case folding, like every text here");

    // Camera and range together.
    let both = store
        .dated(DatedFilter {
            camera: Some("Albumen Cameras"),
            from: Some("2025-01-01"),
            ..DatedFilter::default()
        })
        .expect("dated");
    assert!(both.is_empty(), "the camera's photo is from 2024");
}
