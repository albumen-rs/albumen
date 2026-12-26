//! Recovering originals from damaged packs.
//!
//! The rule under test: a file is written only if it decodes to exactly its
//! recorded hash, and what is found after the damage is never presented as
//! committed.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use albumen_core::{ingest, recover, unpack, IngestItem, IngestOptions, RecoverOptions};
use albumen_format::{encode_frame, CodecId, Entry, ItemType, NameEncoding};

struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock after the epoch")
            .as_nanos();
        let path = std::env::temp_dir()
            .join("albumen-recover-tests")
            .join(format!("{}-{}-{nanos}", std::process::id(), tag));
        fs::create_dir_all(&path).expect("create temp dir");
        Self(path)
    }

    fn join(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }

    fn pack(&self) -> PathBuf {
        self.join("library.mva")
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// `len` bytes from a xorshift generator: incompressible in practice.
fn noisy(len: usize, seed: u64) -> Vec<u8> {
    let mut state = seed | 1;
    (0..len)
        .map(|_| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            (state >> 24) as u8
        })
        .collect()
}

/// A file's stored path and its bytes.
type Files = Vec<(String, Vec<u8>)>;

/// A pack with `count` commits, one incompressible file each. Returns the
/// pack's path, the files, and the offset of each commit's block.
fn commits(dir: &TempDir, count: usize) -> (PathBuf, Files, Vec<u64>) {
    let mut files = Vec::new();
    let mut blocks = Vec::new();
    for i in 0..count {
        let name = format!("set-{i}/photo-{i}.jpg");
        let bytes = noisy(20_000 + i * 1_000, (101 + 2 * i) as u64);
        let path = dir.join(&name);
        fs::create_dir_all(path.parent().expect("parent")).expect("create dirs");
        fs::write(&path, &bytes).expect("write");
        let report = ingest(
            &dir.pack(),
            &[IngestItem {
                source: path,
                stored_as: PathBuf::from(&name),
            }],
            IngestOptions::default(),
        )
        .expect("ingest");
        assert_eq!(report.packs[0].added, 1);
        let contents = albumen_core::PackReader::open(dir.pack())
            .expect("open")
            .read_to_end()
            .expect("read");
        blocks.push(contents.entries[i].block_offset);
        files.push((name, bytes));
    }
    (dir.pack(), files, blocks)
}

/// The bytes of a stored block and of an entry naming it.
fn block_and_entry(data: &[u8], block_at: u64, name: &[u8], hash: [u8; 32]) -> (Vec<u8>, Vec<u8>) {
    let block = albumen_format::Block {
        codec: CodecId::Stored,
        params: vec![],
        data: data.to_vec(),
    }
    .encode()
    .expect("encode");
    let entry = Entry {
        block_offset: block_at,
        original_size: data.len() as u64,
        modified_secs: 0,
        modified_nanos: 0,
        name_encoding: NameEncoding::Utf8,
        name: name.to_vec(),
        original_blake3: hash,
        codec: CodecId::Stored,
        optional: vec![],
    }
    .encode()
    .expect("encode");
    (block, entry)
}

/// Extends a pack by hand with a stored block and an entry for it, with no
/// commit record covering them.
fn append_uncommitted(pack: &Path, data: &[u8], name: &[u8], hash: [u8; 32]) {
    let mut bytes = fs::read(pack).expect("read");
    let mut offset = bytes.len() as u64;
    let (block, entry) = block_and_entry(data, offset, name, hash);
    bytes.extend_from_slice(&encode_frame(ItemType::Block.to_u8(), 0, offset, &block));
    offset += 68 + block.len() as u64;
    bytes.extend_from_slice(&encode_frame(ItemType::Entry.to_u8(), 0, offset, &entry));
    fs::write(pack, bytes).expect("write");
}

fn recovered_bytes(root: &Path) -> Files {
    let mut out = Vec::new();
    let mut queue = vec![root.to_path_buf()];
    while let Some(dir) = queue.pop() {
        for entry in fs::read_dir(&dir).expect("read dir").flatten() {
            let path = entry.path();
            if path.is_dir() {
                queue.push(path);
            } else {
                let relative = path.strip_prefix(root).expect("under root");
                let name = relative
                    .components()
                    .map(|c| c.as_os_str().to_string_lossy().into_owned())
                    .collect::<Vec<_>>()
                    .join("/");
                out.push((name, fs::read(&path).expect("read")));
            }
        }
    }
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out
}

fn flip_a_byte_in(pack: &Path, block: u64) {
    let mut bytes = fs::read(pack).expect("read");
    // Past the frame header and its codec and params, into the data.
    bytes[block as usize + 36 + 2 + 5_000] ^= 0x01;
    fs::write(pack, bytes).expect("write");
}

#[test]
fn a_healthy_pack_recovers_everything_as_committed() {
    let dir = TempDir::new("healthy");
    let (pack, files, _) = commits(&dir, 3);
    let report = recover(&pack, &dir.join("out"), RecoverOptions::default()).expect("recover");
    assert_eq!(report.written(), 3);
    assert_eq!(report.unverified(), 0);
    assert_eq!(report.failed(), 0);
    assert!(report.damage.is_none());
    assert!(report.entries.iter().all(|e| e.committed));
    assert_eq!(recovered_bytes(&dir.join("out")), files);
}

#[test]
fn damage_in_the_first_commit_still_recovers_the_later_ones() {
    let dir = TempDir::new("mid-pack");
    let (pack, files, blocks) = commits(&dir, 3);

    // One flipped byte inside the first commit's block. The walk stops
    // there, so `unpack` can reach nothing.
    flip_a_byte_in(&pack, blocks[0]);
    let unpacked = unpack(&pack, &dir.join("unpacked")).expect("unpack");
    assert_eq!(unpacked.written.len(), 0);

    let report = recover(&pack, &dir.join("out"), RecoverOptions::default()).expect("recover");
    assert!(report.damage.is_some());
    assert_eq!(report.written(), 2, "{report:?}");
    assert_eq!(report.failed(), 1);
    // Nothing after the damage has a commit record that can be checked: each
    // one's checksum covers the damaged bytes too. So none is presented as
    // committed, not even the file whose commit came first.
    assert_eq!(report.unverified(), 2);
    assert!(report.entries.iter().all(|e| !e.committed), "{report:?}");
    let first = report
        .entries
        .iter()
        .find(|e| e.name == "set-0/photo-0.jpg")
        .expect("the damaged file is reported");
    assert!(first.written.is_none());

    // And the two that were written are the real bytes.
    assert_eq!(
        recovered_bytes(&dir.join("out")),
        files[1..],
        "the two intact originals come back exactly"
    );
}

#[test]
fn a_pack_truncated_inside_a_block_recovers_only_what_precedes_it() {
    let dir = TempDir::new("truncated");
    let (pack, files, blocks) = commits(&dir, 3);
    let bytes = fs::read(&pack).expect("read");
    // Cut inside the third commit's block.
    let cut = blocks[2] as usize + 36 + 2 + 3_000;
    fs::write(&pack, &bytes[..cut]).expect("write");

    let report = recover(&pack, &dir.join("out"), RecoverOptions::default()).expect("recover");
    assert_eq!(report.written(), 2, "{report:?}");
    // The two whole commits are before the damage, so they are committed.
    assert_eq!(report.unverified(), 0);
    assert_eq!(recovered_bytes(&dir.join("out")), files[..2].to_vec());
    // The third file is the one that was being written when the file ended.
    assert!(report
        .entries
        .iter()
        .all(|e| e.name != "set-2/photo-2.jpg" || e.written.is_none()));
}

#[test]
fn recovery_stops_at_an_unknown_critical_frame_unless_told_to_skip_it() {
    let dir = TempDir::new("critical");
    let (pack, files, _) = commits(&dir, 1);
    let last = b"the last photo, never committed";
    let mut bytes = fs::read(&pack).expect("read");
    let critical_at = bytes.len() as u64;
    bytes.extend_from_slice(&encode_frame(
        0x84,
        0,
        critical_at,
        b"a kind of frame this tool does not know",
    ));
    fs::write(&pack, &bytes).expect("write");
    append_uncommitted(
        &pack,
        last,
        b"uncommitted/last.jpg",
        *blake3::hash(last).as_bytes(),
    );

    // Without the flag: the committed file is recovered, then recovery stops.
    let report = recover(&pack, &dir.join("out"), RecoverOptions::default()).expect("recover");
    assert_eq!(report.stopped_at_critical, Some(critical_at), "{report:?}");
    assert_eq!(report.skipped_critical, 0);
    assert_eq!(report.written(), 1);
    assert!(report.entries.iter().all(|e| e.committed));
    assert!(!dir.join("out/uncommitted").exists());

    // With the flag: it goes past the frame and recovers what follows, as
    // commit-unverified.
    let report = recover(
        &pack,
        &dir.join("out-flag"),
        RecoverOptions {
            ignore_critical: true,
        },
    )
    .expect("recover");
    assert_eq!(report.skipped_critical, 1, "{report:?}");
    assert_eq!(report.stopped_at_critical, None);
    assert_eq!(report.written(), 2);
    assert_eq!(report.unverified(), 1);
    let mut expected = files;
    expected.push(("uncommitted/last.jpg".to_string(), last.to_vec()));
    assert_eq!(recovered_bytes(&dir.join("out-flag")), expected);
}

#[test]
fn recovery_never_overwrites_an_existing_file() {
    let dir = TempDir::new("no-overwrite");
    let (pack, _, blocks) = commits(&dir, 3);
    flip_a_byte_in(&pack, blocks[0]);
    let existing = dir.join("out/set-1/photo-1.jpg");
    fs::create_dir_all(existing.parent().expect("parent")).expect("create dirs");
    fs::write(&existing, b"a different file that was already here").expect("write");

    let report = recover(&pack, &dir.join("out"), RecoverOptions::default()).expect("recover");
    assert_eq!(report.written(), 1, "{report:?}");
    assert_eq!(report.failed(), 2);
    assert_eq!(
        fs::read(&existing).expect("read"),
        b"a different file that was already here"
    );
}

#[test]
fn a_file_found_after_the_damage_that_does_not_match_its_hash_is_not_written() {
    let dir = TempDir::new("wrong-hash");
    let (pack, files, _) = commits(&dir, 1);
    // Garbage, which the walk stops at, then an intact block and an entry
    // that records the wrong hash for it.
    let mut bytes = fs::read(&pack).expect("read");
    bytes.extend_from_slice(&[0u8; 40]);
    fs::write(&pack, &bytes).expect("write");
    append_uncommitted(&pack, b"some photo", b"later/wrong.jpg", [0; 32]);

    let report = recover(&pack, &dir.join("out"), RecoverOptions::default()).expect("recover");
    assert_eq!(report.written(), 1, "only the committed entry: {report:?}");
    let wrong = report
        .entries
        .iter()
        .find(|e| e.name == "later/wrong.jpg")
        .expect("the entry was considered");
    assert!(wrong.written.is_none());
    assert!(wrong
        .problem
        .as_deref()
        .is_some_and(|p| p.contains("recorded hash")));
    assert_eq!(recovered_bytes(&dir.join("out")), files);
}

#[test]
fn a_stored_photo_that_is_itself_a_pack_comes_back_whole() {
    // Its frames sit inside a stored block at offsets that differ from the
    // ones their headers record, so the scan must step over it as one frame.
    let dir = TempDir::new("nested");
    let (inner, _, _) = commits(&dir, 1);
    let photo = fs::read(&inner).expect("read");
    fs::remove_file(&inner).expect("remove");
    let source = dir.join("photo.jpg");
    fs::write(&source, &photo).expect("write");
    ingest(
        &dir.pack(),
        &[IngestItem {
            source,
            stored_as: PathBuf::from("photo.jpg"),
        }],
        IngestOptions::default(),
    )
    .expect("ingest");

    let mut bytes = fs::read(dir.pack()).expect("read");
    bytes.extend_from_slice(&[0u8; 40]);
    fs::write(dir.pack(), &bytes).expect("write");
    append_uncommitted(
        &dir.pack(),
        &photo,
        b"later/pack.jpg",
        *blake3::hash(&photo).as_bytes(),
    );

    let report =
        recover(&dir.pack(), &dir.join("out"), RecoverOptions::default()).expect("recover");
    assert_eq!(report.written(), 2, "{report:?}");
    assert_eq!(report.entries.len(), 2, "nothing was found inside it");
    let mut expected = vec![("photo.jpg".to_string(), photo.clone())];
    expected.push(("later/pack.jpg".to_string(), photo));
    expected.sort_by(|a, b| a.0.cmp(&b.0));
    assert_eq!(recovered_bytes(&dir.join("out")), expected);
}
