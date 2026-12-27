//! Ingest, verify, and unpack together, on real files.
//!
//! The promise under test: bytes in come out as the same bytes, under the
//! same name, and anything that cannot be kept exactly is refused rather
//! than approximated.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use albumen_core::{
    ingest, unpack, verify, IngestItem, IngestOptions, IngestReport, PackReport, Skipped,
};
use albumen_format::{
    Block, CodecId, CommitRecord, Entry, ItemType, NameEncoding, MAX_COMMITTED_ENTRIES,
};

struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock after the epoch")
            .as_nanos();
        let path = std::env::temp_dir()
            .join("albumen-ingest-tests")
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

fn item(source: &Path, stored_as: &str) -> IngestItem {
    IngestItem {
        source: source.to_path_buf(),
        stored_as: PathBuf::from(stored_as),
    }
}

fn write(dir: &TempDir, name: &str, bytes: &[u8]) -> PathBuf {
    let path = dir.join(name);
    fs::create_dir_all(path.parent().expect("parent")).expect("create parent");
    fs::write(&path, bytes).expect("write");
    path
}

/// `len` bytes from a xorshift generator: incompressible in practice, and
/// the same for the same seed.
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

fn options() -> IngestOptions {
    IngestOptions::default()
}

/// The one pack an ingest that did not need another one wrote to.
fn only_pack(report: &IngestReport) -> &PackReport {
    assert_eq!(report.packs.len(), 1, "{:?}", report.packs);
    &report.packs[0]
}

/// The names of the packs an ingest wrote to, in order.
fn pack_names(report: &IngestReport) -> Vec<String> {
    report
        .packs
        .iter()
        .map(|pack| {
            pack.path
                .file_name()
                .expect("file name")
                .to_string_lossy()
                .into_owned()
        })
        .collect()
}

/// Everything under `root`, as (relative path with `/`, bytes).
fn tree(root: &Path) -> Vec<(String, Vec<u8>)> {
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
                out.push((name, fs::read(&path).expect("read file")));
            }
        }
    }
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out
}

#[test]
fn bytes_in_come_back_bit_for_bit_under_the_same_names() {
    let dir = TempDir::new("round-trip");
    let a = write(
        &dir,
        "in/2024/Trip/a.jpg",
        b"repetitive fake jpeg bytes, repeated repeated repeated",
    );
    let b = write(&dir, "in/2024/Trip/b with spaces.jpg", b"another file");
    let c = write(
        &dir,
        "in/2024/Paris/\u{1F600}.bin",
        &(0..70_000u32)
            .map(|i| (i * 7 % 251) as u8)
            .collect::<Vec<u8>>(),
    );
    let before = tree(&dir.join("in"));

    let report = ingest(
        &dir.pack(),
        &[
            item(&a, "2024/Trip/a.jpg"),
            item(&b, "2024/Trip/b with spaces.jpg"),
            item(&c, "2024/Paris/\u{1F600}.bin"),
        ],
        options(),
    )
    .expect("ingest");
    assert_eq!(only_pack(&report).added, 3);
    assert_eq!(only_pack(&report).deduplicated, 0);
    assert_eq!(report.skipped, vec![]);
    assert!(only_pack(&report).created);

    let checked = verify(&dir.pack()).expect("verify");
    assert!(checked.is_healthy(), "{checked:?}");

    let unpacked = unpack(&dir.pack(), &dir.join("out")).expect("unpack");
    assert_eq!(unpacked.written.len(), 3);
    assert_eq!((unpacked.failed.len(), unpacked.mismatched.len()), (0, 0));
    assert_eq!(
        tree(&dir.join("out")),
        before,
        "every file must come back exactly"
    );

    // The inputs were never touched.
    assert_eq!(tree(&dir.join("in")), before);
}

#[test]
fn an_input_is_never_modified() {
    let dir = TempDir::new("inputs-untouched");
    let path = write(&dir, "in/a.jpg", b"original");
    let metadata_before = fs::metadata(&path).expect("metadata");
    let modified_before = metadata_before.modified().expect("mtime");

    ingest(&dir.pack(), &[item(&path, "a.jpg")], options()).expect("ingest");

    let metadata_after = fs::metadata(&path).expect("metadata");
    assert_eq!(metadata_after.len(), metadata_before.len());
    assert_eq!(metadata_after.modified().expect("mtime"), modified_before);
    assert_eq!(fs::read(&path).expect("read"), b"original");
}

#[test]
fn a_duplicate_is_stored_once_and_named_twice() {
    let dir = TempDir::new("dedupe");
    let a = write(&dir, "in/a.jpg", b"the same bytes in two places");
    let b = write(&dir, "in/b.jpg", b"the same bytes in two places");

    let report = ingest(
        &dir.pack(),
        &[item(&a, "a.jpg"), item(&b, "b.jpg")],
        options(),
    )
    .expect("ingest");
    assert_eq!(
        (only_pack(&report).added, only_pack(&report).deduplicated),
        (1, 1)
    );
    let contents = albumen_core::PackReader::open(dir.pack())
        .expect("open")
        .read_to_end()
        .expect("read");
    assert_eq!(contents.entries.len(), 2);
    assert_eq!(
        contents.entries[0].block_offset,
        contents.entries[1].block_offset
    );

    // And across ingests: the pack is reopened and still knows the file.
    let c = write(&dir, "in/c.jpg", b"the same bytes in two places");
    let report = ingest(&dir.pack(), &[item(&c, "c.jpg")], options()).expect("ingest");
    assert!(!only_pack(&report).created);
    assert_eq!(
        (only_pack(&report).added, only_pack(&report).deduplicated),
        (0, 1)
    );
    let unpacked = unpack(&dir.pack(), &dir.join("out")).expect("unpack");
    assert_eq!(unpacked.written.len(), 3);
}

#[test]
fn a_file_that_shrinks_is_compressed_and_random_bytes_are_stored() {
    let dir = TempDir::new("codec-choice");
    let compressible = write(&dir, "in/text.txt", &vec![b'a'; 50_000]);
    let random = write(&dir, "in/noise.bin", &noisy(50_000, 0x1234_5678));
    ingest(
        &dir.pack(),
        &[item(&compressible, "text.txt"), item(&random, "noise.bin")],
        options(),
    )
    .expect("ingest");
    let contents = albumen_core::PackReader::open(dir.pack())
        .expect("open")
        .read_to_end()
        .expect("read");
    let codec_of = |name: &str| {
        contents
            .entries
            .iter()
            .find(|e| e.name == name.as_bytes())
            .expect("entry")
            .codec
    };
    assert_eq!(codec_of("text.txt"), CodecId::Zstd);
    assert_eq!(codec_of("noise.bin"), CodecId::Stored);
    let unpacked = unpack(&dir.pack(), &dir.join("out")).expect("unpack");
    assert_eq!(unpacked.written.len(), 2);
    assert_eq!(
        fs::read(dir.join("out/noise.bin")).expect("read"),
        fs::read(&random).expect("read")
    );
    assert_eq!(
        fs::read(dir.join("out/text.txt")).expect("read"),
        fs::read(&compressible).expect("read")
    );
}

#[test]
fn a_file_in_a_compressed_format_is_stored_as_is() {
    let dir = TempDir::new("codec-precompressed");
    // The body is highly compressible: only the format's signature keeps
    // zstd away.
    let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
    png.extend(vec![0; 50_000]);
    let mut webp = b"RIFF\x00\x00\x00\x00WEBPVP8 ".to_vec();
    webp.extend(vec![0; 50_000]);
    // The same body under a name that promises a compressed format: the
    // name is not looked at.
    let mut plain = vec![0; 50_000];
    plain[13..17].copy_from_slice(b"ftyp");
    let png = write(&dir, "in/photo.png", &png);
    let webp = write(&dir, "in/photo.webp", &webp);
    let plain = write(&dir, "in/photo.heic", &plain);
    ingest(
        &dir.pack(),
        &[
            item(&png, "photo.png"),
            item(&webp, "photo.webp"),
            item(&plain, "photo.heic"),
        ],
        options(),
    )
    .expect("ingest");
    let contents = albumen_core::PackReader::open(dir.pack())
        .expect("open")
        .read_to_end()
        .expect("read");
    let codec_of = |name: &str| {
        contents
            .entries
            .iter()
            .find(|e| e.name == name.as_bytes())
            .expect("entry")
            .codec
    };
    assert_eq!(codec_of("photo.png"), CodecId::Stored);
    assert_eq!(codec_of("photo.webp"), CodecId::Stored);
    assert_eq!(codec_of("photo.heic"), CodecId::Zstd);
    let unpacked = unpack(&dir.pack(), &dir.join("out")).expect("unpack");
    assert_eq!(unpacked.written.len(), 3);
    assert_eq!(
        fs::read(dir.join("out/photo.png")).expect("read"),
        fs::read(&png).expect("read")
    );
}

#[test]
fn files_that_cannot_be_kept_are_skipped_and_reported() {
    let dir = TempDir::new("skipped");
    let good = write(&dir, "in/good.jpg", b"a good file");
    let report = ingest(
        &dir.pack(),
        &[
            item(&good, "good.jpg"),
            item(&dir.join("in/missing.jpg"), "missing.jpg"),
            item(&good, "../escape.jpg"),
            item(&good, "/absolute.jpg"),
        ],
        options(),
    )
    .expect("ingest");
    assert_eq!(only_pack(&report).added, 1);
    assert_eq!(report.skipped.len(), 3);
    let reasons: Vec<&str> = report.skipped.iter().map(|s| s.reason.as_str()).collect();
    assert!(reasons[0].contains("cannot read"), "{reasons:?}");
    assert!(reasons.iter().any(|r| r.contains("..")), "{reasons:?}");

    // One bad file did not stop the import, and nothing unsafe was stored.
    let contents = albumen_core::PackReader::open(dir.pack())
        .expect("open")
        .read_to_end()
        .expect("read");
    assert_eq!(contents.entries.len(), 1);
    assert_eq!(contents.entries[0].name, b"good.jpg");
    assert_eq!(contents.commits, 1);
}

/// Four originals of 10,000 bytes each.
fn four_files(dir: &TempDir) -> Vec<IngestItem> {
    (0..4u64)
        .map(|i| {
            let path = write(dir, &format!("in/file{i}.bin"), &noisy(10_000, 101 + 2 * i));
            item(&path, &format!("file{i}.bin"))
        })
        .collect()
}

#[test]
fn a_full_pack_starts_the_next_one() {
    let dir = TempDir::new("target");
    let items = four_files(&dir);
    let report = ingest(
        &dir.pack(),
        &items,
        IngestOptions {
            target_bytes: 8_000,
        },
    )
    .expect("ingest");

    // Nothing was left for the user to pack again.
    assert_eq!(report.skipped, vec![]);
    assert_eq!(
        pack_names(&report),
        [
            "library.mva",
            "library-1.mva",
            "library-2.mva",
            "library-3.mva"
        ]
    );
    for (at, pack) in report.packs.iter().enumerate() {
        assert!(pack.created);
        assert_eq!((pack.added, pack.deduplicated), (1, 0));
        assert_eq!(pack.original_bytes, 10_000);
        // Every pack but the last was left because it was full.
        assert_eq!(pack.closed, at < 3, "{}", pack.path.display());
        assert!(pack.rescued_tail.is_none());

        let checked = verify(&pack.path).expect("verify");
        assert!(checked.is_healthy(), "{checked:?}");
        let unpacked = unpack(&pack.path, &dir.join("out")).expect("unpack");
        assert_eq!(unpacked.written.len(), 1);
    }
    let before: Vec<(String, Vec<u8>)> = items
        .iter()
        .map(|item| {
            let name = item.stored_as.to_string_lossy().into_owned();
            (name, fs::read(&item.source).expect("read"))
        })
        .collect();
    assert_eq!(tree(&dir.join("out")), before);
}

#[test]
fn a_later_run_goes_on_where_the_last_one_stopped() {
    let dir = TempDir::new("target-resume");
    let items = four_files(&dir);
    let options = IngestOptions {
        target_bytes: 25_000,
    };

    // Three originals fit under the target; the fourth would go past it.
    let report = ingest(&dir.pack(), &items[..3], options).expect("ingest");
    assert_eq!(pack_names(&report), ["library.mva"]);
    assert_eq!(only_pack(&report).added, 3);

    // So the next run starts the next pack instead of adding to a full one.
    let report = ingest(&dir.pack(), &items[3..], options).expect("ingest");
    assert_eq!(pack_names(&report), ["library-1.mva"]);
    assert_eq!(only_pack(&report).added, 1);
    assert!(only_pack(&report).created);

    // Both packs are whole, and together hold everything.
    for name in ["library.mva", "library-1.mva"] {
        let checked = verify(&dir.join(name)).expect("verify");
        assert!(checked.is_healthy(), "{name}: {checked:?}");
        unpack(&dir.join(name), &dir.join("out")).expect("unpack");
    }
    assert_eq!(tree(&dir.join("out")).len(), 4);
}

#[test]
fn a_duplicate_of_an_original_in_another_pack_is_stored_again() {
    // An entry names a block by its offset in its own pack, so a file can
    // only be deduplicated against the pack it goes into. While that is the
    // pack holding the original, it is a duplicate; after a rollover it is
    // stored again.
    let dir = TempDir::new("dedupe-across-packs");
    let items = four_files(&dir);
    let copy = write(&dir, "in/copy0.bin", &noisy(10_000, 101));
    let mut items = items;
    // After the first rollover: its original is by then in another pack.
    items.insert(2, item(&copy, "copy0.bin"));

    let report = ingest(
        &dir.pack(),
        &items,
        IngestOptions {
            target_bytes: 8_000,
        },
    )
    .expect("ingest");
    assert_eq!(report.skipped, vec![]);
    assert_eq!(pack_names(&report).len(), 5);
    // The third pack holds a second copy of file0's bytes, as an original.
    assert_eq!(report.packs[2].added, 1);
    assert_eq!(report.packs[2].deduplicated, 0);
    unpack(&report.packs[2].path, &dir.join("out")).expect("unpack");
    assert_eq!(
        fs::read(dir.join("out/copy0.bin")).expect("read"),
        noisy(10_000, 101)
    );
}

#[test]
fn the_entry_cap_starts_the_next_pack() {
    let dir = TempDir::new("entry-cap");
    let original = write(&dir, "in/a.txt", b"one original, named many times");
    let other = write(&dir, "in/z.txt", b"a different original");
    // One original, then a duplicate for every entry the pack has left.
    let mut items = vec![item(&original, "a.txt")];
    for i in 1..MAX_COMMITTED_ENTRIES {
        items.push(item(&original, &format!("copies/copy{i}.txt")));
    }
    // One more entry than the cap allows, then a different original.
    items.push(item(&original, "over.txt"));
    items.push(item(&other, "z.txt"));

    let report = ingest(&dir.pack(), &items, options()).expect("ingest");
    assert_eq!(report.skipped, vec![]);
    assert_eq!(pack_names(&report), ["library.mva", "library-1.mva"]);

    let first = &report.packs[0];
    assert!(first.closed);
    assert_eq!(first.added, 1);
    assert_eq!(first.deduplicated as usize, MAX_COMMITTED_ENTRIES - 1);
    let contents = albumen_core::PackReader::open(&first.path)
        .expect("open")
        .read_to_end()
        .expect("read");
    assert_eq!(contents.entries.len(), MAX_COMMITTED_ENTRIES);

    // The duplicate that did not fit names a block in the first pack, which
    // an entry in another pack cannot do. It is stored as an original.
    let second = &report.packs[1];
    assert!(!second.closed);
    assert_eq!((second.added, second.deduplicated), (2, 0));
    let unpacked = unpack(&second.path, &dir.join("out")).expect("unpack");
    assert_eq!(unpacked.written.len(), 2);
    assert_eq!(
        fs::read(dir.join("out/over.txt")).expect("read"),
        b"one original, named many times"
    );
}

#[test]
fn many_small_files_do_not_outgrow_one_commit() {
    // The walk refuses a commit that holds more than 1 MiB of entry payload.
    // Without a commit along the way, this pack would read back as damaged.
    let dir = TempDir::new("commit-size");
    let original = write(&dir, "in/a.xmp", b"<x/>");
    let items: Vec<IngestItem> = (0..30_000u32)
        .map(|i| item(&original, &format!("sidecars/{i:05}.xmp")))
        .collect();

    let report = ingest(&dir.pack(), &items, options()).expect("ingest");
    assert_eq!(pack_names(&report), ["library.mva"]);
    assert_eq!(only_pack(&report).added, 1);
    assert_eq!(only_pack(&report).deduplicated, 30_000 - 1);

    let contents = albumen_core::PackReader::open(dir.pack())
        .expect("open")
        .read_to_end()
        .expect("read");
    assert!(contents.commits > 1, "entries were committed in batches");
    assert_eq!(contents.entries.len(), 30_000);
    let checked = verify(&dir.pack()).expect("verify");
    assert!(checked.is_healthy(), "{checked:?}");
}

/// Builds a pack by hand, frame by frame, holding one block (`contents`,
/// stored) and one entry per name. Every frame is valid and the commit is
/// properly recorded, so the walk accepts the pack.
///
/// This is the only way to make a pack that `ingest` and the writer refuse
/// to produce: one with a wrong recorded hash.
fn hand_built_pack(dir: &TempDir, names: &[&[u8]], digest: [u8; 32]) -> PathBuf {
    use albumen_format::encode_frame;

    let pack = dir.pack();
    let mut bytes = albumen_format::FileHeader::new().encode().to_vec();
    let mut hasher = blake3::Hasher::new();
    let mut push = |bytes: &mut Vec<u8>, frame: Vec<u8>| -> u64 {
        let offset = bytes.len() as u64;
        hasher.update(&frame);
        bytes.extend_from_slice(&frame);
        offset
    };

    let block = Block {
        codec: CodecId::Stored,
        params: vec![],
        data: b"contents".to_vec(),
    }
    .encode()
    .expect("encode");
    let block = push(
        &mut bytes,
        encode_frame(ItemType::Block.to_u8(), 0, 32, &block),
    );

    let first_entry_offset = bytes.len() as u64;
    for name in names {
        let entry = Entry {
            block_offset: block,
            original_size: 8,
            modified_secs: 0,
            modified_nanos: 0,
            name_encoding: NameEncoding::Utf8,
            name: name.to_vec(),
            original_blake3: digest,
            codec: CodecId::Stored,
            optional: vec![],
        }
        .encode()
        .expect("a name the entry encoder accepts");
        let offset = bytes.len() as u64;
        push(
            &mut bytes,
            encode_frame(ItemType::Entry.to_u8(), 0, offset, &entry),
        );
    }

    let record = CommitRecord {
        sequence: 1,
        first_entry_offset,
        entry_count: names.len() as u32,
        flags: 0,
        commit_checksum: *hasher.finalize().as_bytes(),
    };
    let offset = bytes.len() as u64;
    bytes.extend_from_slice(&encode_frame(
        ItemType::CommitRecord.to_u8(),
        0,
        offset,
        &record.encode(),
    ));
    fs::write(&pack, &bytes).expect("write pack");
    pack
}

#[test]
fn an_entry_whose_name_the_format_forbids_cannot_even_be_written() {
    // The entry encoder refuses the name, so such a pack cannot be built
    // with Albumen's own code. That is the first line of defence; the
    // reader's own check is tested in albumen-format.
    let dir = TempDir::new("bad-name-in-pack");
    let result = std::panic::catch_unwind(|| {
        hand_built_pack(&dir, &[b"safe/file.txt", b"../escape.txt"], [0; 32])
    });
    assert!(result.is_err(), "the entry encoder must refuse `..`");
}

#[test]
fn an_intact_entry_whose_decode_does_not_match_its_hash_fails_verification() {
    // The frames are all valid and the commit is sound. Only the recorded
    // hash is wrong, which is what a codec bug or a bad ingest would leave.
    let dir = TempDir::new("wrong-hash");
    let pack = hand_built_pack(&dir, &[b"photo.jpg"], [0; 32]);

    let checked = verify(&pack).expect("verify");
    assert_eq!(checked.failed(), 1);
    assert_eq!(checked.verified(), 0);
    assert!(checked.damage.is_none(), "the pack itself is intact");
    assert!(!checked.is_healthy());

    // And unpack never writes it.
    let unpacked = unpack(&pack, &dir.join("out")).expect("unpack");
    assert_eq!(unpacked.written.len(), 0);
    assert_eq!(unpacked.mismatched.len(), 1);
    assert!(!dir.join("out/photo.jpg").exists());
}

#[test]
fn a_flipped_byte_in_a_block_is_damage_not_a_verified_entry() {
    // Corruption inside a block is caught by the frame's own checksum, so
    // the walk stops there and the commit is never validated. Nothing is
    // reported as verified.
    let dir = TempDir::new("verify-damage");
    let original = write(&dir, "in/a.jpg", &noisy(40_000, 7));
    ingest(&dir.pack(), &[item(&original, "a.jpg")], options()).expect("ingest");
    assert!(verify(&dir.pack()).expect("verify").is_healthy());

    let contents = albumen_core::PackReader::open(dir.pack())
        .expect("open")
        .read_to_end()
        .expect("read");
    let at = contents.entries[0].block_offset as usize + 36 + 2 + 20_000;
    let mut bytes = fs::read(dir.pack()).expect("read");
    bytes[at] ^= 0x01;
    fs::write(dir.pack(), &bytes).expect("write");

    let checked = verify(&dir.pack()).expect("verify");
    assert!(
        checked.damage.is_some(),
        "the damage is reported: {checked:?}"
    );
    assert_eq!(checked.verified(), 0);
    assert_eq!(checked.commits, 0);
    assert!(!checked.is_healthy());

    let unpacked = unpack(&dir.pack(), &dir.join("out")).expect("unpack");
    assert_eq!(unpacked.written.len(), 0);
    assert!(!dir.join("out/a.jpg").exists());
}

#[test]
fn unpack_never_overwrites_an_existing_file() {
    let dir = TempDir::new("no-overwrite");
    let original = write(&dir, "in/a.jpg", b"the archived version");
    ingest(&dir.pack(), &[item(&original, "a.jpg")], options()).expect("ingest");
    let existing = write(&dir, "out/a.jpg", b"a different file that was already here");

    let unpacked = unpack(&dir.pack(), &dir.join("out")).expect("unpack");
    assert_eq!(unpacked.written.len(), 0);
    assert_eq!(unpacked.failed.len(), 1);
    assert_eq!(
        fs::read(&existing).expect("read"),
        b"a different file that was already here"
    );
}

#[test]
fn unpack_restores_the_modification_time() {
    let dir = TempDir::new("mtime");
    let original = write(&dir, "in/a.jpg", b"an old photo");
    let mtime = UNIX_EPOCH + std::time::Duration::new(1_400_000_000, 123_456_700);
    fs::File::options()
        .write(true)
        .open(&original)
        .expect("open")
        .set_times(fs::FileTimes::new().set_modified(mtime))
        .expect("set mtime");

    ingest(&dir.pack(), &[item(&original, "a.jpg")], options()).expect("ingest");
    unpack(&dir.pack(), &dir.join("out")).expect("unpack");
    let restored = fs::metadata(dir.join("out/a.jpg"))
        .expect("metadata")
        .modified()
        .expect("mtime");
    let difference = restored.duration_since(mtime).expect("after").as_nanos();
    assert!(
        difference < 1_000_000,
        "restored mtime is {difference} ns off"
    );
}

// macOS refuses to create a file whose name is not valid UTF-8, so a raw
// name cannot exist there. Linux is where this case is real.
#[cfg(target_os = "linux")]
#[test]
fn a_name_that_is_not_utf8_comes_back_exactly() {
    use std::ffi::OsString;
    use std::os::unix::ffi::OsStringExt;

    let dir = TempDir::new("raw-name");
    let name = OsString::from_vec(b"\xff\xfe photo.jpg".to_vec());
    let path = dir.join("in").join(&name);
    fs::create_dir_all(dir.join("in")).expect("create");
    fs::write(&path, b"bytes").expect("write");

    let stored_as = PathBuf::from(name.clone());
    let report = ingest(
        &dir.pack(),
        &[IngestItem {
            source: path.clone(),
            stored_as,
        }],
        options(),
    )
    .expect("ingest");
    assert_eq!(only_pack(&report).added, 1);

    let contents = albumen_core::PackReader::open(dir.pack())
        .expect("open")
        .read_to_end()
        .expect("read");
    assert_eq!(contents.entries[0].name_encoding, NameEncoding::Raw);
    assert_eq!(contents.entries[0].name, b"\xff\xfe photo.jpg");

    unpack(&dir.pack(), &dir.join("out")).expect("unpack");
    let restored = dir.join("out").join(name);
    assert_eq!(fs::read(&restored).expect("read"), b"bytes");
}

#[cfg(windows)]
#[test]
fn a_name_with_an_unpaired_surrogate_comes_back_exactly() {
    use std::ffi::OsString;
    use std::os::windows::ffi::OsStringExt;

    let dir = TempDir::new("surrogate-name");
    // A high surrogate with no low surrogate after it.
    let name = OsString::from_wide(&[0x0061, 0xD800, 0x002E, 0x006A, 0x0070, 0x0067]);
    let path = dir.join("in").join(&name);
    fs::create_dir_all(dir.join("in")).expect("create");
    fs::write(&path, b"bytes").expect("write");

    let stored_as = PathBuf::from(name.clone());
    let report = ingest(
        &dir.pack(),
        &[IngestItem {
            source: path.clone(),
            stored_as,
        }],
        options(),
    )
    .expect("ingest");
    assert_eq!(only_pack(&report).added, 1);

    let contents = albumen_core::PackReader::open(dir.pack())
        .expect("open")
        .read_to_end()
        .expect("read");
    assert_eq!(contents.entries[0].name_encoding, NameEncoding::Wtf8);
    assert_eq!(contents.entries[0].name, b"a\xed\xa0\x80.jpg");

    unpack(&dir.pack(), &dir.join("out")).expect("unpack");
    let restored = dir.join("out").join(&name);
    assert_eq!(
        fs::read(&restored).expect("read the file under its exact name"),
        b"bytes"
    );
}

#[test]
fn a_report_says_what_is_in_the_pack() {
    let dir = TempDir::new("report");
    let a = write(&dir, "in/a.jpg", b"report me");
    ingest(&dir.pack(), &[item(&a, "a.jpg")], options()).expect("ingest");
    let text = albumen_core::report(&dir.pack()).expect("report");
    assert!(text.contains("commits: 1"), "{text}");
    assert!(text.contains("1 verified, 0 failed"), "{text}");
    assert!(text.contains("result:  healthy"), "{text}");
}

#[test]
fn a_pack_is_never_stored_in_a_pack_of_its_sequence() {
    let dir = TempDir::new("own-packs");
    let photo = write(&dir, "in/a.jpg", b"a photo");
    ingest(&dir.pack(), &[item(&photo, "a.jpg")], options()).expect("ingest");
    // A target nothing fits under sends the next original to library-1.mva.
    ingest(
        &dir.pack(),
        &[item(&photo, "b.jpg")],
        IngestOptions { target_bytes: 1 },
    )
    .expect("ingest");
    assert!(dir.join("library-1.mva").is_file());

    // Files that only look like packs of the sequence are originals.
    let look_alike_1 = write(&dir, "in/library-01.mva", b"leading zero");
    let look_alike_2 = write(&dir, "in/other/library-1.mva", b"another folder");
    let look_alike_3 = write(&dir, "in/library-1.txt", b"another extension");

    let report = ingest(
        &dir.pack(),
        &[
            item(&dir.pack(), "library.mva"),
            item(&dir.join("library-1.mva"), "library-1.mva"),
            item(&look_alike_1, "library-01.mva"),
            item(&look_alike_2, "other/library-1.mva"),
            item(&look_alike_3, "library-1.txt"),
        ],
        options(),
    )
    .expect("ingest");

    assert_eq!(
        report.skipped,
        vec![
            Skipped {
                name: "library.mva".into(),
                reason: "it is a pack in the sequence being written, so it is never added".into(),
            },
            Skipped {
                name: "library-1.mva".into(),
                reason: "it is a pack in the sequence being written, so it is never added".into(),
            },
        ]
    );
    assert_eq!(only_pack(&report).added, 3);
    let contents = albumen_core::PackReader::open(dir.pack())
        .expect("open")
        .read_to_end()
        .expect("read");
    let names: Vec<&[u8]> = contents.entries.iter().map(|e| e.name.as_slice()).collect();
    assert_eq!(
        names,
        [
            b"a.jpg".as_slice(),
            b"library-01.mva",
            b"other/library-1.mva",
            b"library-1.txt"
        ]
    );
    let checked = verify(&dir.pack()).expect("verify");
    assert!(checked.is_healthy(), "{checked:?}");
}

const JPEG: &[u8] = include_bytes!("../../albumen-codecs/tests/fixtures/gradient-baseline.jpg");

#[test]
fn a_jpeg_is_stored_with_lepton_and_comes_back_bit_for_bit() {
    let dir = TempDir::new("codec-lepton");
    let photo = write(&dir, "in/photo.jpg", JPEG);
    ingest(&dir.pack(), &[item(&photo, "photo.jpg")], options()).expect("ingest");
    let contents = albumen_core::PackReader::open(dir.pack())
        .expect("open")
        .read_to_end()
        .expect("read");
    assert_eq!(contents.entries[0].codec, CodecId::Lepton);
    let unpacked = unpack(&dir.pack(), &dir.join("out")).expect("unpack");
    assert_eq!(unpacked.written.len(), 1);
    assert_eq!(fs::read(dir.join("out/photo.jpg")).expect("read"), JPEG);
    let checked = verify(&dir.pack()).expect("verify");
    assert!(checked.is_healthy(), "{checked:?}");
}

#[test]
fn a_jpeg_lepton_refuses_is_stored_another_way_not_skipped() {
    let dir = TempDir::new("codec-lepton-refused");
    // Starts like a JPEG and is not one.
    let mut broken = b"\xff\xd8\xff\xe0".to_vec();
    broken.extend(noisy(50_000, 0xfeed_beef));
    let broken = write(&dir, "in/broken.jpg", &broken);
    let report = ingest(&dir.pack(), &[item(&broken, "broken.jpg")], options()).expect("ingest");
    assert!(report.skipped.is_empty(), "{:?}", report.skipped);
    let contents = albumen_core::PackReader::open(dir.pack())
        .expect("open")
        .read_to_end()
        .expect("read");
    assert_eq!(contents.entries[0].codec, CodecId::Stored);
    let unpacked = unpack(&dir.pack(), &dir.join("out")).expect("unpack");
    assert_eq!(unpacked.written.len(), 1);
    assert_eq!(
        fs::read(dir.join("out/broken.jpg")).expect("read"),
        fs::read(&broken).expect("read")
    );
}
