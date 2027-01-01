//! The `<pack>.thumbs` sidecar and the thumbnails made into it.
//!
//! The oracle for the store, for a file the writer produced, damaged in
//! every way the specification names:
//!
//! - opening it never panics, on any truncation and any single bit flip;
//! - a reader holds exactly the whole valid records before the first bad
//!   one, and nothing after it;
//! - the next append cuts back to there, and every record that was valid
//!   before is still readable after it.

use std::fs;
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use albumen_core::thumbs::ThumbnailError;
use albumen_core::{
    ingest, render_thumbnail, sidecar_path, CoreError, IngestItem, IngestOptions, ThumbStore,
    ThumbnailReport,
};
use albumen_format::{
    encode_thumbnail_record, MAX_THUMBNAIL_LEN, THUMBS_HEADER, THUMBS_HEADER_LEN,
};
use image::ImageEncoder as _;

const EXIF_6: &[u8] = include_bytes!("fixtures/exif-6.jpg");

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

const KEY_A: [u8; 32] = [1u8; 32];
const KEY_B: [u8; 32] = [2u8; 32];

/// Something shaped like a WebP image. The store never decodes it.
fn image(len: usize, seed: u8) -> Vec<u8> {
    let mut bytes = vec![0u8; len];
    let mut x = seed.wrapping_mul(31).max(1);
    for slot in &mut bytes {
        x ^= x << 3;
        x ^= x >> 5;
        x ^= x << 1;
        *slot = x;
    }
    bytes
}

/// The image bytes of one key in the file, or `None` if the key is gone.
fn only<R: albumen_core::Storage>(store: &mut ThumbStore<R>, key: &[u8; 32]) -> Option<Vec<u8>> {
    store.get(key).expect("readable")
}

#[test]
fn an_appended_thumbnail_comes_back_from_the_same_store_and_a_new_one() {
    let dir = TempDir::new("thumbs-round-trip");
    let path = dir.join("photos.mva.thumbs");
    let mut store = ThumbStore::open(&path).expect("open");
    assert!(store.is_empty());
    // Nothing is written before the first append.
    assert_eq!(fs::metadata(&path).expect("created").len(), 0);

    let a = image(5_000, 3);
    store.append(&KEY_A, &a).expect("append");
    assert_eq!(store.len(), 1);
    assert_eq!(store.records(), 1);
    assert_eq!(only(&mut store, &KEY_A), Some(a.clone()));

    let b = image(900, 9);
    store.append(&KEY_B, &b).expect("append");
    assert_eq!(store.len(), 2);
    assert_eq!(only(&mut store, &KEY_B), Some(b.clone()));
    // The first record did not move.
    assert_eq!(only(&mut store, &KEY_A), Some(a));

    let bytes = fs::read(&path).expect("file");
    assert_eq!(&bytes[..THUMBS_HEADER_LEN], THUMBS_HEADER);
    assert_eq!(
        bytes[THUMBS_HEADER_LEN..THUMBS_HEADER_LEN + 4 + 32 + 5_000 + 32],
        encode_thumbnail_record(&KEY_A, &image(5_000, 3)).expect("encodes")[..]
    );
    assert_eq!(
        bytes.len(),
        THUMBS_HEADER_LEN
            + encode_thumbnail_record(&KEY_A, &image(5_000, 3))
                .expect("encodes")
                .len()
            + encode_thumbnail_record(&KEY_B, &image(900, 9))
                .expect("encodes")
                .len()
    );

    let mut reopened = ThumbStore::open(&path).expect("reopen");
    assert_eq!(reopened.len(), 2);
    assert_eq!(reopened.records(), 2);
    assert_eq!(reopened.valid_len() as usize, bytes.len());
    assert_eq!(reopened.cut(), None);
    assert!(!reopened.replaced());
    assert_eq!(only(&mut reopened, &KEY_A), Some(image(5_000, 3)));
    assert_eq!(only(&mut reopened, &KEY_B), Some(image(900, 9)));
}

#[test]
fn the_sidecar_is_the_packs_name_plus_thumbs() {
    for pack in [
        "photos.mva",
        "a/b/holiday-2.mva",
        "no-extension",
        "two.dots.here",
    ] {
        let path = Path::new(pack);
        let sidecar = sidecar_path(path).to_string_lossy().into_owned();
        assert_eq!(sidecar, format!("{pack}.thumbs"));
    }
}

#[test]
fn a_second_record_for_a_key_hides_the_first_and_readers_use_the_last() {
    let dir = TempDir::new("thumbs-last-wins");
    let path = dir.join("p.thumbs");
    let mut store = ThumbStore::open(&path).expect("open");
    store.append(&KEY_A, &[1, 2, 3]).expect("append");
    store.append(&KEY_B, &[9]).expect("append");
    store.append(&KEY_A, &[7, 7]).expect("append");
    assert_eq!(store.len(), 2);
    assert_eq!(store.records(), 3);
    assert_eq!(only(&mut store, &KEY_A), Some(vec![7, 7]));
    assert_eq!(only(&mut store, &KEY_B), Some(vec![9]));

    let mut reopened = ThumbStore::open(&path).expect("reopen");
    assert_eq!(reopened.len(), 2);
    assert_eq!(reopened.records(), 3);
    assert_eq!(only(&mut reopened, &KEY_A), Some(vec![7, 7]));
}

#[test]
fn nothing_over_the_cap_is_written_and_the_file_is_left_alone() {
    let dir = TempDir::new("thumbs-cap");
    let path = dir.join("p.thumbs");
    let mut store = ThumbStore::open(&path).expect("open");
    // Exactly the cap is allowed.
    store
        .append(&KEY_A, &vec![0u8; MAX_THUMBNAIL_LEN as usize])
        .expect("append");
    let before = fs::read(&path).expect("file");
    // One byte over is refused before the file is touched.
    let err = store
        .append(&KEY_B, &vec![0u8; MAX_THUMBNAIL_LEN as usize + 1])
        .expect_err("over the cap");
    assert!(matches!(err, CoreError::Format(_)), "{err}");
    assert_eq!(fs::read(&path).expect("file"), before);
    assert_eq!(store.len(), 1);
    // The store still works afterwards.
    store.append(&KEY_B, &[1]).expect("append");
    assert_eq!(store.len(), 2);
}

#[test]
fn every_truncation_and_bit_flip_never_panics_and_lose_only_what_follows() {
    // In memory: a file write costs more on some machines than the check.
    let mut store = ThumbStore::new(Cursor::new(Vec::new()), true).expect("open");
    let a = image(3_000, 5);
    let b = image(2_000, 6);
    store.append(&KEY_A, &a).expect("append");
    store.append(&KEY_B, &b).expect("append");
    let whole = store.into_inner().into_inner();
    let a_record = encode_thumbnail_record(&KEY_A, &a).expect("encodes");
    let b_record = encode_thumbnail_record(&KEY_B, &b).expect("encodes");
    let first_ends = THUMBS_HEADER_LEN + a_record.len();
    let new_record = encode_thumbnail_record(&[3u8; 32], &[1, 1, 1]).expect("encodes");

    // Truncated anywhere: whole records before the cut survive, and an
    // append after it gives exactly the survivors and the new record.
    for len in 0..=whole.len() {
        let mut reopened = ThumbStore::new(Cursor::new(whole[..len].to_vec()), true).expect("open");
        let expect_a = len >= first_ends;
        let expect_b = len == whole.len();
        assert_eq!(
            only(&mut reopened, &KEY_A).is_some(),
            expect_a,
            "truncated to {len}"
        );
        assert_eq!(
            only(&mut reopened, &KEY_B).is_some(),
            expect_b,
            "truncated to {len}"
        );
        reopened
            .append(&[3u8; 32], &[1, 1, 1])
            .unwrap_or_else(|err| panic!("append after truncation to {len}: {err}"));
        let after = reopened.into_inner().into_inner();
        let survivors =
            usize::from(expect_a) * a_record.len() + usize::from(expect_b) * b_record.len();
        assert_eq!(
            after.len(),
            THUMBS_HEADER_LEN + survivors + new_record.len(),
            "truncated to {len}"
        );
        assert_eq!(after[..8], THUMBS_HEADER[..]);
        if expect_a {
            assert_eq!(after[8..first_ends], a_record[..]);
        }
        assert_eq!(after[after.len() - new_record.len()..], new_record[..]);
        let mut again = ThumbStore::new(Cursor::new(after), true).expect("open");
        assert_eq!(only(&mut again, &[3u8; 32]), Some(vec![1, 1, 1]));
    }

    // One flipped bit anywhere after the header: the record it lands in is
    // lost, and so is everything after it, and nothing before it.
    for at in THUMBS_HEADER_LEN..whole.len() {
        let mut bad = whole.clone();
        bad[at] ^= 0x80;
        let mut reopened = ThumbStore::new(Cursor::new(bad), true).expect("open");
        let a_ok = only(&mut reopened, &KEY_A).is_some();
        let b_ok = only(&mut reopened, &KEY_B).is_some();
        if at < first_ends {
            assert!(!a_ok && !b_ok, "flip in record A at {at}");
        } else {
            assert!(a_ok && !b_ok, "flip in record B at {at}");
        }
    }
    // A flipped bit in the magic or the version makes it not a sidecar.
    for at in 0..6 {
        let mut bad = whole.clone();
        bad[at] ^= 1;
        let reopened = ThumbStore::new(Cursor::new(bad), true).expect("open");
        assert!(reopened.is_empty(), "flip in header at {at}");
    }
}
#[test]
fn compacting_keeps_the_last_record_for_each_key_and_nothing_else() {
    let dir = TempDir::new("thumbs-compact");
    let path = dir.join("p.thumbs");
    let mut store = ThumbStore::open(&path).expect("open");
    for round in 0..4u8 {
        store.append(&KEY_A, &[round; 3_000]).expect("append");
        store.append(&KEY_B, &[round; 10]).expect("append");
    }
    // A torn tail goes with the superseded records.
    drop(store);
    let mut torn = fs::read(&path).expect("file");
    torn.extend_from_slice(&[0, 0, 0, 0, 1, 2]);
    fs::write(&path, &torn).expect("write");

    let compact = albumen_core::ThumbStore::compact(&path).expect("compact");
    assert_eq!(compact.before as usize, torn.len());
    assert_eq!(compact.kept, 2);
    let after = fs::read(&path).expect("file");
    assert_eq!(compact.after as usize, after.len());
    // Header, then exactly one record for each key, both the last ones.
    assert_eq!(&after[..THUMBS_HEADER_LEN], THUMBS_HEADER);
    assert_eq!(
        after.len(),
        THUMBS_HEADER_LEN + 4 + 32 + 3_000 + 32 + 4 + 32 + 10 + 32
    );
    let mut reopened = ThumbStore::open(&path).expect("open");
    assert_eq!(reopened.len(), 2);
    assert_eq!(reopened.records(), 2, "no superseded record is left");
    assert_eq!(
        reopened.file_len(),
        reopened.valid_len(),
        "no torn tail is left"
    );
    assert_eq!(only(&mut reopened, &KEY_A), Some(vec![3u8; 3_000]));
    assert_eq!(only(&mut reopened, &KEY_B), Some(vec![3u8; 10]));
    // The file it was written through is gone.
    let mut left: Vec<String> = fs::read_dir(&dir.0)
        .expect("dir")
        .flatten()
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect();
    left.sort();
    assert_eq!(left, ["p.thumbs"]);

    // Compacting what is already compact changes nothing that a reader
    // sees. The order of records is not fixed, so the bytes may differ.
    let again = albumen_core::ThumbStore::compact(&path).expect("compact");
    assert_eq!(again.before, again.after);
    assert_eq!(again.kept, 2);
    let mut twice = ThumbStore::open(&path).expect("open");
    assert_eq!(twice.records(), 2);
    assert_eq!(only(&mut twice, &KEY_A), Some(vec![3u8; 3_000]));
    assert_eq!(only(&mut twice, &KEY_B), Some(vec![3u8; 10]));
}

#[test]
fn a_failed_compaction_leaves_the_old_file_as_it_was() {
    let dir = TempDir::new("thumbs-compact-fails");
    let path = dir.join("p.thumbs");
    let mut store = ThumbStore::open(&path).expect("open");
    store.append(&KEY_A, &[1, 2, 3]).expect("append");
    store.append(&KEY_A, &[9]).expect("append");
    drop(store);
    let before = fs::read(&path).expect("file");

    // The new file's name is taken, so it cannot be created.
    let mut in_the_way = path.as_os_str().to_owned();
    in_the_way.push(format!(".compact-{}", std::process::id()));
    let in_the_way = PathBuf::from(in_the_way);
    fs::write(&in_the_way, b"something else").expect("write");
    assert!(albumen_core::ThumbStore::compact(&path).is_err());
    assert_eq!(
        fs::read(&path).expect("file"),
        before,
        "the old file is untouched"
    );
    // The file in the way is not removed: it was never ours.
    assert_eq!(fs::read(&in_the_way).expect("file"), b"something else");

    // Without it, the same compaction goes through.
    fs::remove_file(&in_the_way).expect("remove");
    let compact = albumen_core::ThumbStore::compact(&path).expect("compact");
    assert_eq!(compact.kept, 1);
    assert_eq!(compact.before as usize, before.len());
    let mut reopened = ThumbStore::open(&path).expect("open");
    assert_eq!(reopened.records(), 1);
    assert_eq!(only(&mut reopened, &KEY_A), Some(vec![9]));
}

#[test]
fn a_torn_tail_is_cut_at_the_first_append_and_nothing_is_saved() {
    let dir = TempDir::new("thumbs-torn-tail");
    let path = dir.join("p.thumbs");
    let mut store = ThumbStore::open(&path).expect("open");
    store.append(&KEY_A, &[1, 2]).expect("append");
    drop(store);
    let whole = fs::read(&path).expect("file");

    // A half-written record, as a crash would leave it.
    let mut torn = whole.clone();
    torn.extend_from_slice(&encode_thumbnail_record(&KEY_B, &[9, 9, 9]).expect("encodes")[..20]);
    fs::write(&path, &torn).expect("write");
    let mut store = ThumbStore::open(&path).expect("open");
    assert_eq!(store.len(), 1);
    assert_eq!(store.file_len() as usize, torn.len());
    assert_eq!(store.valid_len() as usize, whole.len());
    assert_eq!(store.cut(), None, "nothing is cut before an append");
    // Still nothing written: opening it never changes the file.
    assert_eq!(fs::read(&path).expect("file"), torn);

    store.append(&[4u8; 32], &[5]).expect("append");
    assert_eq!(store.cut(), Some((torn.len() - whole.len()) as u64));
    let after = fs::read(&path).expect("file");
    assert_eq!(after[..whole.len()], whole[..]);
    assert_eq!(
        after[whole.len()..].to_vec(),
        encode_thumbnail_record(&[4u8; 32], &[5]).expect("encodes")
    );
    // No torn-tail file is saved beside it, unlike a pack's.
    let saved: Vec<_> = fs::read_dir(&dir.0)
        .expect("dir")
        .flatten()
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| name.contains("torn"))
        .collect();
    assert!(saved.is_empty(), "{saved:?}");
    // And a cut is reported once.
    store.append(&[5u8; 32], &[6]).expect("append");
    assert_eq!(store.cut(), Some((torn.len() - whole.len()) as u64));
}

#[test]
fn a_record_declaring_more_than_the_cap_stops_the_reader() {
    let dir = TempDir::new("thumbs-cap-in-file");
    let path = dir.join("p.thumbs");
    let mut file = THUMBS_HEADER.to_vec();
    file.extend_from_slice(&(MAX_THUMBNAIL_LEN + 1).to_le_bytes());
    file.extend_from_slice(&KEY_A);
    file.extend_from_slice(&image(100, 2));
    let mut tail = file.clone();
    tail.extend_from_slice(&encode_thumbnail_record(&KEY_B, &[1]).expect("encodes"));
    fs::write(&path, &file).expect("write");
    let store = ThumbStore::open(&path).expect("open");
    assert!(store.is_empty());
    assert_eq!(store.valid_len() as usize, THUMBS_HEADER_LEN);

    fs::write(&path, &tail).expect("write");
    let store = ThumbStore::open(&path).expect("open");
    assert!(store.is_empty(), "nothing after a bad record is read");
}

#[test]
fn a_file_that_is_not_a_sidecar_is_left_alone_until_an_append_replaces_it() {
    let dir = TempDir::new("thumbs-not-sidecar");
    for (name, contents) in [
        ("empty", Vec::new()),
        ("short", b"MVT".to_vec()),
        (
            "other-version",
            vec![0x4D, 0x56, 0x54, 0x1A, 2, 0, 0, 0, 1, 2, 3],
        ),
        ("text", b"not a sidecar at all, some other file".to_vec()),
    ] {
        let path = dir.join(&format!("{name}.thumbs"));
        fs::write(&path, &contents).expect("write");
        let mut store = ThumbStore::open(&path).expect("open");
        assert!(store.is_empty(), "{name}");
        assert!(!store.replaced(), "{name}");
        // Opening it, even to write, does not replace it yet.
        assert_eq!(fs::read(&path).expect("file"), contents, "{name}");
        store.append(&KEY_A, &[3]).expect("append");
        // An empty file was nothing to replace.
        assert_eq!(store.replaced(), !contents.is_empty(), "{name}");
        assert_eq!(store.cut(), None, "{name}");
        let after = fs::read(&path).expect("file");
        assert_eq!(&after[..THUMBS_HEADER_LEN], THUMBS_HEADER);
        assert_eq!(
            after[THUMBS_HEADER_LEN..].to_vec(),
            encode_thumbnail_record(&KEY_A, &[3]).expect("encodes")
        );
        assert_eq!(only(&mut store, &KEY_A), Some(vec![3]));
    }
}

#[test]
fn the_two_bytes_after_the_version_are_not_looked_at() {
    let dir = TempDir::new("thumbs-loose-header");
    let path = dir.join("p.thumbs");
    let mut loose = THUMBS_HEADER;
    loose[7] = 0xFF;
    loose[6] = 0x42;
    let mut file = loose.to_vec();
    file.extend_from_slice(&encode_thumbnail_record(&KEY_A, &[8]).expect("encodes"));
    fs::write(&path, &file).expect("write");
    let mut store = ThumbStore::open(&path).expect("open");
    assert_eq!(store.len(), 1);
    assert_eq!(only(&mut store, &KEY_A), Some(vec![8]));
}

#[test]
fn a_store_opened_for_reading_only_never_writes() {
    let dir = TempDir::new("thumbs-read-only");
    let path = dir.join("p.thumbs");
    // No file: nothing is created.
    assert!(ThumbStore::open_existing(&path).expect("open").is_none());
    assert!(!path.exists());

    let mut store = ThumbStore::open(&path).expect("open");
    store.append(&KEY_A, &[1]).expect("append");
    drop(store);
    let before = fs::metadata(&path).expect("file").len();
    let mut reader = ThumbStore::open_existing(&path)
        .expect("open")
        .expect("exists");
    assert_eq!(only(&mut reader, &KEY_A), Some(vec![1]));
    let err = reader.append(&KEY_B, &[2]).expect_err("read-only");
    assert!(matches!(err, CoreError::SidecarReadOnly), "{err}");
    assert_eq!(fs::metadata(&path).expect("file").len(), before);
}

// ---- thumbnails themselves -------------------------------------------------

/// A JPEG of `w` by `h`, made with the `image` crate's own encoder.
fn jpeg(w: u32, h: u32) -> Vec<u8> {
    let mut out = Vec::new();
    let pixels: Vec<u8> = (0..w * h)
        .flat_map(|i| [i as u8, (i / 7) as u8, (i / 13) as u8])
        .collect();
    image::codecs::jpeg::JpegEncoder::new(&mut out)
        .encode(&pixels, w, h, image::ExtendedColorType::Rgb8)
        .expect("encode jpeg");
    out
}

fn png(w: u32, h: u32) -> Vec<u8> {
    let mut out = Vec::new();
    let encoder = image::codecs::png::PngEncoder::new(&mut out);
    encoder
        .write_image(
            &vec![200u8; (w * h * 3) as usize],
            w,
            h,
            image::ExtendedColorType::Rgb8,
        )
        .expect("encode png");
    out
}

/// The size of an image, decoded by the `image` crate: a thumbnail must be
/// a WebP that some other tool can read.
fn size(bytes: &[u8]) -> (u32, u32) {
    let decoded = image::load_from_memory(bytes).expect("the thumbnail decodes");
    assert!(decoded.width() > 0);
    (decoded.width(), decoded.height())
}

#[test]
fn a_landscape_and_a_portrait_are_reduced_to_256_on_the_long_edge() {
    let landscape = render_thumbnail(&jpeg(2000, 1000)).expect("rendered");
    assert_eq!(size(&landscape), (256, 128));
    let portrait = render_thumbnail(&jpeg(1000, 2000)).expect("rendered");
    assert_eq!(size(&portrait), (128, 256));
    for thumb in [landscape, portrait] {
        assert_eq!(&thumb[..4], b"RIFF", "a WebP file");
        assert_eq!(&thumb[8..12], b"WEBP");
        assert_eq!(&thumb[12..16], b"VP8 ", "lossy");
        assert!(thumb.len() < 256 * 1024);
    }
}

#[test]
fn a_very_wide_image_keeps_at_least_one_pixel_on_its_short_edge() {
    let thumb = render_thumbnail(&jpeg(4000, 30)).expect("rendered");
    assert_eq!(size(&thumb), (256, 2));
    let strip = render_thumbnail(&jpeg(30, 4000)).expect("rendered");
    assert_eq!(size(&strip), (2, 256));
}

#[test]
fn an_original_smaller_than_the_edge_keeps_its_own_size() {
    let thumb = render_thumbnail(&jpeg(100, 40)).expect("rendered");
    assert_eq!(size(&thumb), (100, 40));
    let exact = render_thumbnail(&jpeg(256, 256)).expect("rendered");
    assert_eq!(size(&exact), (256, 256));
}

#[test]
fn the_exif_orientation_is_applied_so_the_thumbnail_is_upright() {
    // 400 x 100, tagged "rotate 90° clockwise": upright it is 100 x 400.
    assert_eq!(size(EXIF_6), (400, 100));
    let thumb = render_thumbnail(EXIF_6).expect("rendered");
    assert_eq!(size(&thumb), (64, 256));
}

#[test]
fn png_gif_and_webp_originals_are_decoded_too() {
    assert_eq!(
        size(&render_thumbnail(&png(1000, 500)).expect("rendered")),
        (256, 128)
    );

    let mut gif = Vec::new();
    image::codecs::gif::GifEncoder::new(&mut gif)
        .encode_frame(image::Frame::new(image::RgbaImage::from_pixel(
            300,
            900,
            image::Rgba([1, 2, 3, 255]),
        )))
        .expect("encode gif");
    assert_eq!(size(&render_thumbnail(&gif).expect("rendered")), (85, 256));

    let pixels = image::RgbaImage::from_fn(700, 300, |x, _| image::Rgba([x as u8, 3, 4, 255]));
    let mut webp = Vec::new();
    image::codecs::webp::WebPEncoder::new_lossless(&mut webp)
        .encode(pixels.as_raw(), 700, 300, image::ExtendedColorType::Rgba8)
        .expect("encode webp");
    assert_eq!(
        size(&render_thumbnail(&webp).expect("rendered")),
        (256, 110)
    );
}

#[test]
fn bmp_and_tiff_originals_are_decoded_too() {
    let mut bmp = Vec::new();
    image::codecs::bmp::BmpEncoder::new(&mut bmp)
        .encode(
            &vec![9u8; 900 * 300 * 3],
            900,
            300,
            image::ExtendedColorType::Rgb8,
        )
        .expect("encode bmp");
    assert_eq!(size(&render_thumbnail(&bmp).expect("rendered")), (256, 85));

    // 8-bit and 16-bit TIFF: scanners and some cameras write the latter.
    let mut tiff = Cursor::new(Vec::new());
    image::codecs::tiff::TiffEncoder::new(&mut tiff)
        .write_image(
            &vec![9u8; 900 * 300 * 3],
            900,
            300,
            image::ExtendedColorType::Rgb8,
        )
        .expect("encode tiff");
    let tiff = tiff.into_inner();
    assert_eq!(size(&render_thumbnail(&tiff).expect("rendered")), (256, 85));
    let deep: Vec<u8> = vec![0u16; 400 * 100 * 3]
        .iter()
        .flat_map(|value| value.to_ne_bytes())
        .collect();
    let mut tiff16 = Cursor::new(Vec::new());
    image::codecs::tiff::TiffEncoder::new(&mut tiff16)
        .write_image(&deep, 400, 100, image::ExtendedColorType::Rgb16)
        .expect("encode 16-bit tiff");
    let tiff16 = tiff16.into_inner();
    assert_eq!(
        size(&render_thumbnail(&tiff16).expect("rendered")),
        (256, 64)
    );
}

#[test]
fn an_image_with_transparency_keeps_its_alpha_channel() {
    let mut png = Vec::new();
    image::codecs::png::PngEncoder::new(&mut png)
        .write_image(
            &vec![255u8, 0, 0, 128, 0, 255, 0, 64, 0, 0, 255, 32, 1, 1, 1, 255],
            2,
            2,
            image::ExtendedColorType::Rgba8,
        )
        .expect("encode png");
    let thumb = render_thumbnail(&png).expect("rendered");
    let decoded = image::load_from_memory(&thumb).expect("decodes");
    assert!(decoded.color().has_alpha());
}

#[test]
fn every_exif_orientation_from_2_to_8_is_applied() {
    // 400 x 100 each. Tags 5 to 8 turn width and height about, so upright
    // they are 100 x 400; tags 2 to 4 only flip, and keep 400 x 100.
    let fixtures: [(u16, &[u8]); 7] = [
        (2, include_bytes!("fixtures/exif-2.jpg")),
        (3, include_bytes!("fixtures/exif-3.jpg")),
        (4, include_bytes!("fixtures/exif-4.jpg")),
        (5, include_bytes!("fixtures/exif-5.jpg")),
        (6, include_bytes!("fixtures/exif-6.jpg")),
        (7, include_bytes!("fixtures/exif-7.jpg")),
        (8, include_bytes!("fixtures/exif-8.jpg")),
    ];
    for (tag, original) in fixtures {
        let thumb = render_thumbnail(original).expect("rendered");
        let expect = if (5..=8).contains(&tag) {
            (64, 256)
        } else {
            (256, 64)
        };
        assert_eq!(size(&thumb), expect, "orientation {tag}");
    }
}

#[test]
fn a_16_bit_png_and_a_greyscale_jpeg_are_treated_as_ordinary_images() {
    let mut out = Vec::new();
    let pixels: Vec<u8> = vec![0u16; 600 * 200]
        .iter()
        .flat_map(|value| value.to_ne_bytes())
        .collect();
    let encoder = image::codecs::png::PngEncoder::new(&mut out);
    encoder
        .write_image(&pixels, 600, 200, image::ExtendedColorType::L16)
        .expect("encode 16-bit png");
    assert_eq!(size(&render_thumbnail(&out).expect("rendered")), (256, 85));

    let mut grey = Vec::new();
    image::codecs::jpeg::JpegEncoder::new(&mut grey)
        .encode(
            &vec![7u8; 500 * 500],
            500,
            500,
            image::ExtendedColorType::L8,
        )
        .expect("encode grey jpeg");
    assert_eq!(
        size(&render_thumbnail(&grey).expect("rendered")),
        (256, 256)
    );
}

#[test]
fn what_is_not_an_image_is_said_so_and_damaged_pixels_are_an_error_never_a_panic() {
    let err = render_thumbnail(b"just some text").expect_err("not an image");
    assert!(matches!(err, ThumbnailError::NotDecodable), "{err}");
    let err = render_thumbnail(&[0u8; 70_000]).expect_err("not an image");
    assert!(matches!(err, ThumbnailError::NotDecodable), "{err}");
    // A well-formed prefix that goes on into nonsense.
    let err = render_thumbnail(&jpeg(64, 64)[..40]).expect_err("truncated");
    assert!(!matches!(err, ThumbnailError::NotDecodable), "{err}");
    let mut junk = png(64, 64);
    junk.truncate(junk.len() / 2);
    let _ = render_thumbnail(&junk);
    let mut zip = b"PK\x03\x04".to_vec();
    zip.extend_from_slice(&[0u8; 10_000]);
    assert!(matches!(
        render_thumbnail(&zip),
        Err(ThumbnailError::NotDecodable)
    ));
}

#[test]
fn an_image_past_the_decoders_limit_is_an_error_not_a_hang_or_a_crash() {
    // A PNG whose header claims 200,000 x 200,000 pixels but holds nothing.
    let mut lying = b"\x89PNG\r\n\x1a\n".to_vec();
    lying.extend_from_slice(&[0, 0, 0, 13, b'I', b'H', b'D', b'R']);
    lying.extend_from_slice(&[0x03, 0x0D, 0x40, 0, 0x03, 0x0D, 0x40, 0, 8, 2, 0, 0, 0]);
    lying.extend_from_slice(&[0u8; 64]);
    let _ = render_thumbnail(&lying);
    // One that is merely large but real decodes.
    let big = jpeg(6000, 4000);
    assert_eq!(size(&render_thumbnail(&big).expect("rendered")), (256, 171));
}

// ---- rebuilding a pack's thumbnails ----------------------------------------

fn item(source: &Path, stored_as: &str) -> IngestItem {
    IngestItem {
        source: source.to_path_buf(),
        stored_as: stored_as.into(),
    }
}

fn write(dir: &TempDir, name: &str, bytes: &[u8]) -> PathBuf {
    let path = dir.join(name);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("make folder");
    }
    fs::write(&path, bytes).expect("write");
    path
}

/// A pack holding a JPEG, a PNG, EXIF-6, and a text file, all committed.
/// Returns the pack and the four originals' hashes, in that order.
fn pack(dir: &TempDir) -> (PathBuf, Vec<[u8; 32]>) {
    let originals = [
        jpeg(1500, 900),
        png(800, 800),
        EXIF_6.to_vec(),
        b"a text file, not an image".to_vec(),
    ];
    let mut items = Vec::new();
    let mut hashes = Vec::new();
    for (at, original) in originals.iter().enumerate() {
        let name = format!("file{at}");
        let path = write(dir, &name, original);
        items.push(item(&path, &name));
        hashes.push(*blake3::hash(original).as_bytes());
    }
    let path = dir.join("photos.mva");
    let report = ingest(&path, &items, IngestOptions::default()).expect("ingest");
    assert_eq!(report.packs.len(), 1);
    assert_eq!(report.packs[0].added, 4);
    (path, hashes)
}

#[test]
fn a_rebuild_makes_what_is_missing_then_finds_it_already_there() {
    let dir = TempDir::new("thumbs-rebuild");
    let (pack, originals) = pack(&dir);
    let sidecar = sidecar_path(&pack);
    let mut store = ThumbStore::open(&sidecar).expect("open");

    let report = albumen_core::rebuild_thumbnails(&pack, &mut store, false).expect("rebuild");
    assert_eq!(
        report,
        ThumbnailReport {
            entries: 4,
            made: 3,
            present: 0,
            not_images: vec!["file3".into()],
            failed: vec![],
            cancelled: false,
        }
    );
    assert_eq!(store.len(), 3);
    assert_eq!(store.records(), 3);
    for hash in &originals[..3] {
        let thumb = only(&mut store, hash).expect("has a thumbnail");
        assert!(thumb.len() < 100 * 1024);
        let _ = size(&thumb);
    }
    assert!(!store.contains(&originals[3]), "a text file gets none");

    // The thumbnail of the EXIF original is upright.
    let thumb = only(&mut store, &originals[2]).expect("has one");
    assert_eq!(size(&thumb), (64, 256));

    // Again: nothing to do, and nothing added.
    let report = albumen_core::rebuild_thumbnails(&pack, &mut store, false).expect("rebuild");
    assert_eq!(report.made, 0);
    assert_eq!(report.present, 3);
    assert_eq!(report.not_images.len(), 1);
    assert_eq!(store.records(), 3);

    // Asked to make them again, it appends new records and readers use them.
    let report = albumen_core::rebuild_thumbnails(&pack, &mut store, true).expect("rebuild");
    assert_eq!(report.made, 3);
    assert_eq!(report.present, 0);
    assert_eq!(store.records(), 6);
    assert_eq!(store.len(), 3);
    let mut reopened = ThumbStore::open(&sidecar).expect("reopen");
    for hash in &originals[..3] {
        assert!(reopened.get(hash).expect("readable").is_some());
    }

    // Deleting the sidecar loses nothing that cannot be made again.
    drop(reopened);
    drop(store);
    fs::remove_file(&sidecar).expect("delete");
    let mut store = ThumbStore::open(&sidecar).expect("open");
    assert!(store.is_empty());
    let report = albumen_core::rebuild_thumbnails(&pack, &mut store, false).expect("rebuild");
    assert_eq!(report.made, 3);
}

#[test]
fn rebuilding_reads_the_pack_and_never_writes_it() {
    let dir = TempDir::new("thumbs-never-touches-pack");
    let (pack, _) = pack(&dir);
    let before = fs::read(&pack).expect("pack");
    let modified_before = fs::metadata(&pack)
        .expect("pack")
        .modified()
        .expect("mtime");

    let mut store = ThumbStore::open(&sidecar_path(&pack)).expect("open");
    albumen_core::rebuild_thumbnails(&pack, &mut store, false).expect("rebuild");
    store.flush().expect("flush");

    assert_eq!(fs::read(&pack).expect("pack"), before);
    assert_eq!(
        fs::metadata(&pack)
            .expect("pack")
            .modified()
            .expect("mtime"),
        modified_before
    );
}

#[test]
fn a_sidecar_of_another_pack_is_simply_added_to() {
    let dir = TempDir::new("thumbs-other-pack");
    let (pack, originals) = pack(&dir);
    // The sidecar already holds a thumbnail for an original this pack does
    // not have: an orphan, harmless.
    let sidecar = sidecar_path(&pack);
    let mut store = ThumbStore::open(&sidecar).expect("open");
    store.append(&[77u8; 32], &[1, 2, 3]).expect("append");
    let report = albumen_core::rebuild_thumbnails(&pack, &mut store, false).expect("rebuild");
    assert_eq!(report.made, 3);
    assert_eq!(store.len(), 4);
    assert_eq!(store.records(), 4);
    assert!(store.contains(&originals[0]));
    drop(store);
    assert_eq!(ThumbStore::open(&sidecar).expect("open").len(), 4);
}

/// A HEIF and an AVIF from the libheif-rs crate's own test data (MIT,
/// https://github.com/Cykooz/libheif-rs), used here so the optional heic
/// feature has something real to decode. Without the feature they are
/// exactly what the renderer says they are: not decodable.
#[cfg(feature = "heic")]
mod heic {
    use albumen_core::render_thumbnail as render;

    const HEIF: &[u8] = include_bytes!("fixtures/libheif-rs-test.heif");
    const AVIF: &[u8] = include_bytes!("fixtures/libheif-rs-test_nclx.avif");

    #[test]
    fn the_heic_feature_decodes_heif_and_avif_originals() {
        for (name, original) in [("heif", HEIF), ("avif", AVIF)] {
            match render(original) {
                Ok(thumbnail) => {
                    assert!(!thumbnail.is_empty(), "{name}");
                    assert!(thumbnail.len() < 64 * 1024, "{name}: {}", thumbnail.len());
                }
                Err(err) => panic!("{name} should decode with the feature: {err}"),
            }
        }
    }

    #[test]
    fn a_huge_heif_shrinks_to_the_thumbnail_edge() {
        let thumbnail = render(HEIF).expect("decode");
        // 1652x1791 in, 256 on the long edge out, upright WebP.
        let decoded = image::load_from_memory(&thumbnail).expect("webp");
        assert_eq!(decoded.height(), 256);
    }
}

/// The fixtures themselves, without the feature: the container's EXIF is
/// readable by kamadak-exif everywhere, which is what the renderer uses
/// for a HEIC's orientation when libheif's own decoder reports none.
#[test]
fn a_heif_container_s_exif_is_readable_without_libheif() {
    const HEIF: &[u8] = include_bytes!("fixtures/libheif-rs-test.heif");
    let read = exif::Reader::new().read_from_container(&mut std::io::Cursor::new(HEIF));
    match read {
        Ok(exif) => {
            // Whatever the fixture carries, the container parses.
            let _ = exif.get_field(exif::Tag::Orientation, exif::In::PRIMARY);
        }
        Err(err) => panic!("kamadak-exif reads HEIF containers: {err}"),
    }
}
