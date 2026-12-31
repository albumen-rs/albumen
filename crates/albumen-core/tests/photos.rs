//! The index's photo metadata: filled from proved originals, kept across
//! rebuilds, refused for a damaged or interrupted pack's remainder.
//!
//! The oracle, from ADR 0007 and `SPEC.md` section 14:
//!
//! - one row per distinct hash, every column nullable;
//! - an original that does not verify against its hash contributes
//!   nothing;
//! - `rebuild` never touches the `photos` rows;
//! - an index of another schema version is refused, and `rebuild` is the
//!   upgrade.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use albumen_core::{index_photos, rebuild_index, Index, IndexError, PackWriter, PhotoMetadata};
use albumen_format::{CodecId, Entry};

/// A JPEG whose EXIF says orientation 6, made by "Albumen Cameras AC-1",
/// taken 2024-07-01 12:34:56, 640x480.
const CAMERA: &[u8] = include_bytes!("fixtures/exif-camera.jpg");
/// A JPEG with no EXIF at all, 96x64.
const PLAIN: &[u8] = include_bytes!("../../albumen-codecs/tests/fixtures/gradient-baseline.jpg");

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

/// A pack holding the two fixtures, committed, one block each.
fn packed(dir: &TempDir) -> PathBuf {
    let pack = dir.join("photos.mva");
    let mut writer = PackWriter::create(&pack).expect("create");
    let block = writer
        .add_block(CodecId::Stored, &[], CAMERA)
        .expect("add block");
    writer
        .add_entry(&entry_for(block, b"camera.jpg", CAMERA))
        .expect("add entry");
    let block = writer
        .add_block(CodecId::Stored, &[], PLAIN)
        .expect("add block");
    writer
        .add_entry(&entry_for(block, b"plain.jpg", PLAIN))
        .expect("add entry");
    writer.commit().expect("commit");
    pack
}

fn photo(index: &Path, original: &[u8]) -> Option<PhotoMetadata> {
    Index::open_existing(index)
        .expect("index opens")
        .expect("it is there")
        .photo(blake3::hash(original).as_bytes())
        .expect("read")
}

#[test]
fn photos_fills_the_table_and_rebuild_leaves_it_alone() {
    let dir = TempDir::new("photos-fill");
    let pack = packed(&dir);
    let index = dir.join("index.sqlite");
    rebuild_index(&index, std::slice::from_ref(&pack)).expect("rebuild");

    let report = index_photos(&index, std::slice::from_ref(&pack), false).expect("photos");
    assert_eq!(report.packs.len(), 1);
    assert_eq!(report.packs[0].entries, 2);
    assert_eq!(report.packs[0].extracted, 2);
    assert_eq!(report.packs[0].present, 0);
    assert!(report.packs[0].damage.is_none());
    assert!(report.packs[0].not_images.is_empty());
    assert_eq!(report.extracted(), 2);
    assert!(report.skipped.is_empty());

    let camera = photo(&index, CAMERA).expect("camera row");
    assert_eq!(
        camera,
        PhotoMetadata {
            width: Some(640),
            height: Some(480),
            orientation: Some(6),
            taken_at: Some("2024-07-01 12:34:56".into()),
            camera_make: Some("Albumen Cameras".into()),
            camera_model: Some("AC-1".into()),
        }
    );
    let plain = photo(&index, PLAIN).expect("plain row");
    assert_eq!(plain.width, Some(96));
    assert_eq!(plain.height, Some(64));
    assert_eq!(plain.orientation, None);
    assert_eq!(plain.taken_at, None);

    // A rebuild drops the entries and the packs, and leaves every photo
    // row: the originals cannot have changed without changing their
    // hashes.
    rebuild_index(&index, std::slice::from_ref(&pack)).expect("rebuild again");
    assert_eq!(photo(&index, CAMERA).expect("row survives"), camera);

    // The second run skips both; --again reads them again.
    let report = index_photos(&index, std::slice::from_ref(&pack), false).expect("photos again");
    assert_eq!(report.packs[0].extracted, 0);
    assert_eq!(report.packs[0].present, 2);
    let report = index_photos(&index, &[pack], true).expect("photos --again");
    assert_eq!(report.packs[0].extracted, 2);
    assert_eq!(report.packs[0].present, 0);
}

#[test]
fn a_hash_is_one_row_whatever_pack_holds_it() {
    let dir = TempDir::new("photos-dup");
    let a = dir.join("a.mva");
    let b = dir.join("b.mva");
    for pack in [&a, &b] {
        let mut writer = PackWriter::create(pack).expect("create");
        let block = writer
            .add_block(CodecId::Stored, &[], CAMERA)
            .expect("add block");
        writer
            .add_entry(&entry_for(block, b"camera.jpg", CAMERA))
            .expect("add entry");
        writer.commit().expect("commit");
    }
    let index = dir.join("index.sqlite");
    rebuild_index(&index, &[a.clone(), b.clone()]).expect("rebuild both");

    let report = index_photos(&index, &[a, b], false).expect("photos");

    assert_eq!(report.extracted(), 1, "the original is one original");
    assert_eq!(report.present(), 1, "the second pack's copy skips");
    let conn = rusqlite::Connection::open(&index).expect("open");
    let rows: i64 = conn
        .query_row("SELECT COUNT(*) FROM photos", [], |row| row.get(0))
        .expect("count");
    assert_eq!(rows, 1);
}

#[test]
fn an_original_that_does_not_verify_contributes_nothing() {
    let dir = TempDir::new("photos-liar");
    let pack = dir.join("photos.mva");
    let mut writer = PackWriter::create(&pack).expect("create");
    let block = writer
        .add_block(CodecId::Stored, &[], CAMERA)
        .expect("add block");
    let mut entry = entry_for(block, b"camera.jpg", CAMERA);
    // The recorded hash is of different bytes: the pack lies.
    entry.original_blake3 = *blake3::hash(b"not what is stored").as_bytes();
    writer.add_entry(&entry).expect("add entry");
    writer.commit().expect("commit");
    let index = dir.join("index.sqlite");
    rebuild_index(&index, std::slice::from_ref(&pack)).expect("rebuild");

    let report = index_photos(&index, &[pack], false).expect("photos");

    assert_eq!(report.packs[0].extracted, 0);
    assert_eq!(
        report.packs[0].failed.len(),
        1,
        "{:?}",
        report.packs[0].failed
    );
    assert!(report.packs[0].failed[0].0.contains("camera.jpg"));
    assert_eq!(photo(&index, CAMERA), None);
}

#[test]
fn a_pack_damaged_after_its_first_commit_keeps_what_was_committed() {
    let dir = TempDir::new("photos-damaged");
    let pack = dir.join("photos.mva");
    let mut writer = PackWriter::create(&pack).expect("create");
    let first = writer
        .add_block(CodecId::Stored, &[], CAMERA)
        .expect("add block");
    writer
        .add_entry(&entry_for(first, b"camera.jpg", CAMERA))
        .expect("add entry");
    writer.commit().expect("commit");
    let second = writer
        .add_block(CodecId::Stored, &[], PLAIN)
        .expect("add block");
    writer
        .add_entry(&entry_for(second, b"plain.jpg", PLAIN))
        .expect("add entry");
    writer.commit().expect("commit");
    // Flip a bit inside the second commit's block: the walk stops there.
    let mut bytes = fs::read(&pack).expect("read");
    let inside = second as usize + 68 + 2;
    bytes[inside] ^= 0x01;
    fs::write(&pack, &bytes).expect("write");
    let index = dir.join("index.sqlite");
    rebuild_index(&index, std::slice::from_ref(&pack)).expect("rebuild");

    let report = index_photos(&index, &[pack], false).expect("photos");

    assert_eq!(report.packs.len(), 1, "{:?}", report.skipped);
    assert_eq!(report.packs[0].extracted, 1, "only the first commit's");
    assert!(report.packs[0].damage.is_some(), "the damage is reported");
    assert_eq!(photo(&index, CAMERA).expect("proved row").width, Some(640));
    assert_eq!(photo(&index, PLAIN), None);
}

#[test]
fn an_entry_that_is_no_image_is_listed_and_not_a_row() {
    let dir = TempDir::new("photos-not-image");
    let pack = dir.join("photos.mva");
    let mut writer = PackWriter::create(&pack).expect("create");
    let block = writer
        .add_block(CodecId::Stored, &[], b"a plain text file")
        .expect("add block");
    writer
        .add_entry(&entry_for(block, b"notes.txt", b"a plain text file"))
        .expect("add entry");
    writer.commit().expect("commit");
    let index = dir.join("index.sqlite");
    rebuild_index(&index, std::slice::from_ref(&pack)).expect("rebuild");

    let report = index_photos(&index, &[pack], false).expect("photos");

    assert_eq!(report.packs[0].extracted, 0);
    assert_eq!(report.packs[0].not_images, vec!["notes.txt".to_string()]);
    let conn = rusqlite::Connection::open(&index).expect("open");
    let rows: i64 = conn
        .query_row("SELECT COUNT(*) FROM photos", [], |row| row.get(0))
        .expect("count");
    assert_eq!(rows, 0, "nothing is known, so nothing is stored");
}

#[test]
fn a_v1_index_is_refused_and_rebuild_is_the_upgrade() {
    let dir = TempDir::new("photos-v1");
    let pack = packed(&dir);
    let index = dir.join("index.sqlite");
    rebuild_index(&index, std::slice::from_ref(&pack)).expect("rebuild makes version 2");
    let conn = rusqlite::Connection::open(&index).expect("open");
    conn.execute("UPDATE meta SET schema_version = 1", [])
        .expect("age the index");
    drop(conn);

    let err = index_photos(&index, std::slice::from_ref(&pack), false).expect_err("refused");
    assert!(
        matches!(err, IndexError::WrongSchema { found: 1, .. }),
        "{err}"
    );

    // Rebuild makes it empty and current; photos fills it then.
    let report = rebuild_index(&index, std::slice::from_ref(&pack)).expect("upgrade");
    assert_eq!(report.packs.len(), 1);
    index_photos(&index, &[pack], false).expect("photos works now");
    assert_eq!(photo(&index, CAMERA).expect("row").width, Some(640));
}

#[test]
fn photos_without_an_index_and_on_no_pack_are_refused() {
    let dir = TempDir::new("photos-none");
    let index = dir.join("library").join("index.sqlite");

    let err = index_photos(&index, &[dir.join("photos.mva")], false).expect_err("no index");
    assert!(err.to_string().contains("there is no index at"), "{err}");
    assert!(err.to_string().contains("rebuild"), "{err}");

    fs::create_dir_all(dir.join("library")).expect("library");
    rebuild_index(&index, &[dir.join("photos.mva")]).expect_err("no such pack");
}
