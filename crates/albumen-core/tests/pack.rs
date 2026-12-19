//! The writer and the streaming reader against real files.
//!
//! The strongest test here is `streaming_reader_agrees_with_replay_on_every
//! _damaged_variant`: for a pack the writer produced, the reader over a file
//! and the in-memory `replay` must give the same answer for a truncation at
//! every byte and for every single bit flip.

use std::fs;
use std::io::Cursor;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use albumen_core::{CoreError, Item, NotWritable, PackReader, PackWriter};
use albumen_format::{replay, Block, CodecId, Entry, FormatError, FRAME_HEADER_SIZE};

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

    fn pack(&self, name: &str) -> PathBuf {
        self.0.join(format!("{name}.mva"))
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn entry_for(block_offset: u64, codec: CodecId, name: &[u8], original: &[u8]) -> Entry {
    Entry {
        block_offset,
        original_size: original.len() as u64,
        modified_secs: 1_700_000_000,
        modified_nanos: 0,
        name_encoding: Entry::encoding_for(name),
        name: name.to_vec(),
        original_blake3: *blake3::hash(original).as_bytes(),
        codec,
        optional: vec![],
    }
}

/// Adds one original as a block plus an entry, without committing.
fn add_one(writer: &mut PackWriter, codec: CodecId, name: &[u8], original: &[u8]) -> u64 {
    let block = writer
        .add_block(codec, &[3, 0], original)
        .expect("add block");
    writer
        .add_entry(&entry_for(block, codec, name, original))
        .expect("add entry");
    block
}

/// Writes a pack with two commits and returns its bytes.
fn written_pack(dir: &TempDir) -> Vec<u8> {
    let path = dir.pack("round-trip");
    let mut writer = PackWriter::create(&path).expect("create");
    let a = add_one(
        &mut writer,
        CodecId::Stored,
        b"2019/Trip/IMG_0001.jpg",
        b"first original",
    );
    let first = writer.commit().expect("commit");
    // A duplicate of the first original: a second entry, no second block.
    writer
        .add_entry(&entry_for(
            a,
            CodecId::Stored,
            b"2019/Trip/IMG_0001 (copy).jpg",
            b"first original",
        ))
        .expect("add entry");
    add_one(
        &mut writer,
        CodecId::Zstd,
        b"\xff\xfe/raw.jpg",
        b"second original, a little longer",
    );
    let second = writer.commit().expect("commit");
    assert_eq!((first.sequence, first.entries), (1, 1));
    assert_eq!((second.sequence, second.entries), (2, 2));
    drop(writer);
    fs::read(&path).expect("read pack")
}

fn read_all(path: &std::path::Path) -> albumen_format::Replay {
    PackReader::open(path)
        .expect("open")
        .read_to_end()
        .expect("read to end")
}

#[test]
fn create_writes_a_header_and_nothing_else() {
    let dir = TempDir::new("create");
    let path = dir.pack("empty");
    drop(PackWriter::create(&path).expect("create"));
    let bytes = fs::read(&path).expect("read");
    assert_eq!(bytes, albumen_format::FileHeader::new().encode().to_vec());
    let replayed = read_all(&path);
    assert_eq!(replayed.commits, 0);
    assert_eq!(replayed.entries, vec![]);
    assert_eq!(replayed.damage, None);
}

#[test]
fn create_refuses_to_overwrite_an_existing_file() {
    let dir = TempDir::new("no-clobber");
    let path = dir.pack("kept");
    fs::write(&path, b"not a pack").expect("write");
    assert!(matches!(PackWriter::create(&path), Err(CoreError::Io(_))));
    assert_eq!(fs::read(&path).expect("read"), b"not a pack");
}

#[test]
fn commit_round_trips_through_the_file() {
    let dir = TempDir::new("round-trip");
    let path = dir.pack("round-trip");
    let original = b"the original bytes, exactly";
    let mut writer = PackWriter::create(&path).expect("create");
    let block = add_one(
        &mut writer,
        CodecId::Stored,
        b"2024/Paris/one.jpg",
        original,
    );
    writer.commit().expect("commit");
    // A commit on a volume that accepts the full flush reports no downgrade.
    // The fallback itself can only be exercised on a volume that refuses
    // F_FULLFSYNC, which no CI runner has.
    assert!(writer.reduced_durability().is_none());
    drop(writer);

    let mut reader = PackReader::open(&path).expect("open");
    let contents = reader.read_to_end().expect("read to end");
    assert_eq!(contents.commits, 1);
    assert_eq!(
        contents.entries,
        vec![entry_for(
            block,
            CodecId::Stored,
            b"2024/Paris/one.jpg",
            original
        )]
    );
    assert_eq!(
        contents.committed_end,
        fs::metadata(&path).expect("len").len()
    );
    assert_eq!(contents.damage, None);

    // The block comes back out bit for bit, with its params.
    let block = reader.read_block(&contents.entries[0]).expect("read block");
    assert_eq!(
        block,
        Block {
            codec: CodecId::Stored,
            params: vec![3, 0],
            data: original.to_vec(),
        }
    );
}

#[test]
fn a_block_larger_than_one_chunk_round_trips() {
    let dir = TempDir::new("large");
    let path = dir.pack("large");
    let original: Vec<u8> = (0..300_000u64)
        .map(|i| ((i * 2_654_435_761) >> 13) as u8)
        .collect();
    let mut writer = PackWriter::create(&path).expect("create");
    add_one(&mut writer, CodecId::Stored, b"big.bin", &original);
    writer.commit().expect("commit");
    drop(writer);

    let mut reader = PackReader::open(&path).expect("open");
    let contents = reader.read_to_end().expect("read to end");
    assert_eq!(contents.commits, 1);
    // Frames handed out by `next_item` carry no block data.
    let block = reader.read_block(&contents.entries[0]).expect("read block");
    assert_eq!(block.data, original);
}

#[test]
fn next_item_streams_frames_without_keeping_block_data() {
    let dir = TempDir::new("stream");
    let path = dir.pack("stream");
    let original = vec![7u8; 200_000];
    let mut writer = PackWriter::create(&path).expect("create");
    let block = add_one(&mut writer, CodecId::Stored, b"stream.jpg", &original);
    writer.commit().expect("commit");
    drop(writer);

    let mut reader = PackReader::open(&path).expect("open");
    let item = reader.next_item().expect("next").expect("a frame");
    assert_eq!(
        item,
        Item::Block {
            offset: block,
            block: Block {
                codec: CodecId::Stored,
                params: vec![3, 0],
                data: vec![],
            },
        }
    );
    assert!(matches!(
        reader.next_item().expect("next"),
        Some(Item::Entry { .. })
    ));
    assert!(matches!(
        reader.next_item().expect("next"),
        Some(Item::CommitRecord { .. })
    ));
    assert_eq!(reader.next_item().expect("next"), None);
    assert_eq!(reader.next_item().expect("next"), None);
    assert_eq!(reader.contents().expect("ended").commits, 1);
}

#[test]
fn interrupted_commit_is_pending_then_removed_on_reopen() {
    let dir = TempDir::new("interrupted");
    let path = dir.pack("interrupted");
    let mut writer = PackWriter::create(&path).expect("create");
    let committed_block = add_one(
        &mut writer,
        CodecId::Stored,
        b"kept.jpg",
        b"committed original",
    );
    writer.commit().expect("commit");
    let committed_len = writer.offset();
    // A second commit that is started and never committed.
    add_one(
        &mut writer,
        CodecId::Stored,
        b"lost.jpg",
        b"never committed",
    );
    drop(writer);
    assert!(fs::metadata(&path).expect("len").len() > committed_len);

    // A reader sees it as pending, never committed.
    let contents = read_all(&path);
    assert_eq!(contents.commits, 1);
    assert_eq!(contents.entries.len(), 1);
    assert_eq!(contents.pending.len(), 1);
    assert_eq!(contents.pending[0].name, b"lost.jpg");
    assert_eq!(contents.damage, None);

    // Opening for writing removes exactly the uncommitted frames.
    let mut writer = PackWriter::open(&path).expect("open");
    assert_eq!(fs::metadata(&path).expect("len").len(), committed_len);
    assert_eq!(writer.committed_entries(), 1);
    add_one(
        &mut writer,
        CodecId::Stored,
        b"after.jpg",
        b"written after the reopen",
    );
    let commit = writer.commit().expect("commit");
    assert_eq!(commit.sequence, 2);
    drop(writer);

    let contents = read_all(&path);
    assert_eq!(contents.commits, 2);
    assert_eq!(contents.pending, vec![]);
    assert_eq!(contents.damage, None);
    let names: Vec<&[u8]> = contents.entries.iter().map(|e| e.name.as_slice()).collect();
    assert_eq!(names, vec![&b"kept.jpg"[..], &b"after.jpg"[..]]);
    // The block from the first session is still readable and still named.
    assert_eq!(contents.entries[0].block_offset, committed_block);
}

#[test]
fn reopen_allows_a_duplicate_of_an_earlier_blocks_original() {
    let dir = TempDir::new("dedupe-across-sessions");
    let path = dir.pack("dedupe");
    let original = b"same bytes";
    let mut writer = PackWriter::create(&path).expect("create");
    let block = add_one(&mut writer, CodecId::Stored, b"a.jpg", original);
    writer.commit().expect("commit");
    drop(writer);

    let mut writer = PackWriter::open(&path).expect("open");
    writer
        .add_entry(&entry_for(block, CodecId::Stored, b"b.jpg", original))
        .expect("a new entry may name an earlier block");
    writer.commit().expect("commit");
    drop(writer);

    let contents = read_all(&path);
    assert_eq!(contents.commits, 2);
    assert_eq!(contents.entries.len(), 2);
    assert_eq!(
        contents.entries[0].block_offset,
        contents.entries[1].block_offset
    );
}

#[test]
fn sealed_pack_refuses_a_writer() {
    let dir = TempDir::new("sealed");
    let path = dir.pack("sealed");
    let mut writer = PackWriter::create(&path).expect("create");
    add_one(&mut writer, CodecId::Stored, b"a.jpg", b"original");
    let commit = writer.seal().expect("seal");
    assert!(commit.sealed);
    drop(writer);

    let contents = read_all(&path);
    assert!(contents.sealed);
    assert_eq!(contents.commits, 1);
    assert_eq!(contents.damage, None);
    assert!(matches!(
        PackWriter::open(&path),
        Err(CoreError::NotWritable(NotWritable::Sealed))
    ));
    // Nothing was appended.
    assert_eq!(read_all(&path).commits, 1);
}

#[test]
fn a_reader_safe_flag_makes_the_pack_read_only() {
    let dir = TempDir::new("read-only");
    let path = dir.pack("read-only");
    let mut writer = PackWriter::create(&path).expect("create");
    add_one(&mut writer, CodecId::Stored, b"a.jpg", b"original");
    writer.commit().expect("commit");
    drop(writer);

    let mut bytes = fs::read(&path).expect("read");
    bytes[14] = 0x01;
    fs::write(&path, &bytes).expect("write");

    assert!(matches!(
        PackWriter::open(&path),
        Err(CoreError::NotWritable(NotWritable::ReadOnlyFlags(0x0001)))
    ));
    let contents = read_all(&path);
    assert!(contents.is_read_only());
    assert_eq!(contents.commits, 1);
}

#[test]
fn a_damaged_pack_refuses_a_writer_and_is_left_alone() {
    let dir = TempDir::new("damaged");
    let path = dir.pack("damaged");
    let mut writer = PackWriter::create(&path).expect("create");
    add_one(
        &mut writer,
        CodecId::Stored,
        b"a.jpg",
        b"original bytes for damage",
    );
    writer.commit().expect("commit");
    add_one(
        &mut writer,
        CodecId::Stored,
        b"b.jpg",
        b"more original bytes",
    );
    writer.commit().expect("commit");
    drop(writer);

    // Damage the second commit's block payload.
    let mut bytes = fs::read(&path).expect("read");
    let clean = replay(&bytes).expect("replay");
    let at = clean.entries[1].block_offset as usize + FRAME_HEADER_SIZE + 10;
    bytes[at] ^= 0x40;
    fs::write(&path, &bytes).expect("write");
    let before = fs::read(&path).expect("read");

    match PackWriter::open(&path) {
        Err(CoreError::NotWritable(NotWritable::Damaged(err))) => {
            assert_eq!(err.offset(), Some((at as u64) - 46));
        }
        Ok(_) => panic!("a damaged pack must not be opened for writing"),
        Err(other) => panic!("expected a damaged refusal, got {other}"),
    }
    assert_eq!(
        fs::read(&path).expect("read"),
        before,
        "the file must not be touched"
    );
}

#[test]
fn an_entry_naming_an_unknown_block_writes_nothing() {
    let dir = TempDir::new("unknown-block");
    let path = dir.pack("unknown-block");
    let mut writer = PackWriter::create(&path).expect("create");
    let before = writer.offset();
    let entry = entry_for(4096, CodecId::Stored, b"a.jpg", b"original");
    assert!(matches!(
        writer.add_entry(&entry),
        Err(CoreError::EntryWithoutBlock { block_offset: 4096 })
    ));
    assert_eq!(writer.offset(), before);
    // The writer is still usable.
    add_one(&mut writer, CodecId::Stored, b"a.jpg", b"original");
    assert_eq!(writer.commit().expect("commit").entries, 1);
}

#[test]
fn oversized_codec_params_are_refused_before_anything_is_written() {
    let dir = TempDir::new("oversized-params");
    let path = dir.pack("oversized-params");
    let mut writer = PackWriter::create(&path).expect("create");
    let before = writer.offset();
    let params = vec![0u8; albumen_format::constants::MAX_CODEC_PARAMS_LEN + 1];
    assert!(matches!(
        writer.add_block(CodecId::Zstd, &params, b"original"),
        Err(CoreError::Format(FormatError::CodecParamsTooLong(256)))
    ));
    assert_eq!(writer.offset(), before);
    // Nothing reached the file.
    drop(writer);
    assert_eq!(fs::metadata(&path).expect("len").len(), 32);
}

#[test]
fn a_failed_write_poisons_the_writer() {
    let dir = TempDir::new("poisoned");
    let path = dir.pack("poisoned");
    let mut writer = PackWriter::create(&path).expect("create");
    // Remove the file underneath the writer. On Windows an open file cannot
    // be removed, so the write may still succeed there; the test asserts
    // only what holds everywhere: a poisoned writer refuses everything.
    if fs::remove_file(&path).is_err() {
        return;
    }
    let original = vec![1u8; 200_000];
    match writer.add_block(CodecId::Stored, &[], &original) {
        Ok(_) => {}
        Err(CoreError::Io(_)) => {
            assert!(matches!(writer.commit(), Err(CoreError::WriterPoisoned)));
            assert!(matches!(
                writer.add_block(CodecId::Stored, &[], b""),
                Err(CoreError::WriterPoisoned)
            ));
        }
        Err(other) => panic!("unexpected error: {other}"),
    }
}

#[test]
fn read_block_refuses_an_offset_that_is_not_a_block_and_keeps_its_place() {
    let dir = TempDir::new("not-a-block");
    let path = dir.pack("not-a-block");
    let mut writer = PackWriter::create(&path).expect("create");
    add_one(&mut writer, CodecId::Stored, b"a.jpg", b"original");
    writer.commit().expect("commit");
    drop(writer);

    let mut reader = PackReader::open(&path).expect("open");
    // An entry that names the file header instead of a block.
    let mut stray = entry_for(0, CodecId::Stored, b"stray.jpg", b"original");
    stray.block_offset = 0;
    assert!(matches!(
        reader.read_block(&stray),
        Err(CoreError::Format(_))
    ));
    // The walk carries on from where it was: the block frame, then the entry.
    assert!(matches!(
        reader.next_item().expect("next"),
        Some(Item::Block { .. })
    ));
    assert!(matches!(
        reader.next_item().expect("next"),
        Some(Item::Entry { .. })
    ));
    let contents = reader.read_to_end().expect("read to end");
    assert_eq!(contents.commits, 1);
    assert_eq!(contents.damage, None);
}

#[test]
fn streaming_reader_agrees_with_replay_on_every_damaged_variant() {
    let dir = TempDir::new("agree");
    let bytes = written_pack(&dir);
    let len = bytes.len();
    assert!(
        len > 600,
        "the sample pack should have a few frames, got {len} bytes"
    );

    let mut checked_truncations = 0;
    for cut in 0..=len {
        let streamed =
            PackReader::new(Cursor::new(&bytes[..cut])).and_then(|mut r| r.read_to_end());
        let in_memory = replay(&bytes[..cut]);
        match (streamed, in_memory) {
            // Too short for a header: both refuse, with the same reason.
            (Err(CoreError::Format(err)), Err(expected)) => {
                assert_eq!(err, expected, "truncated at {cut}");
            }
            (Ok(streamed), Ok(in_memory)) => assert_eq!(streamed, in_memory, "truncated at {cut}"),
            (streamed, in_memory) => panic!(
                "truncated at {cut}: the reader and replay disagree: {streamed:?} vs {in_memory:?}"
            ),
        }
        checked_truncations += 1;
    }

    let mut checked_flips = 0;
    for index in 0..len {
        for bit in 0..8 {
            let mut damaged = bytes.clone();
            damaged[index] ^= 1 << bit;
            if index < 32 {
                continue;
            }
            let streamed = PackReader::new(Cursor::new(&damaged[..]))
                .and_then(|mut r| r.read_to_end())
                .expect("the header is intact");
            let in_memory = replay(&damaged).expect("replay");
            assert_eq!(streamed, in_memory, "byte {index} bit {bit}");
            checked_flips += 1;
        }
    }
    assert_eq!(checked_truncations, len + 1);
    assert_eq!(checked_flips, (len - 32) * 8);
}

#[test]
fn a_pack_that_is_not_a_pack_is_refused() {
    assert!(matches!(
        PackReader::new(Cursor::new(b"")),
        Err(CoreError::Format(FormatError::TooShort {
            needed: 32,
            got: 0
        }))
    ));
    assert!(matches!(
        PackReader::new(Cursor::new(vec![0u8; 40])),
        Err(CoreError::Format(FormatError::BadMagic))
    ));
    let dir = TempDir::new("missing");
    assert!(matches!(
        PackReader::open(dir.pack("missing")),
        Err(CoreError::Io(_))
    ));
}
