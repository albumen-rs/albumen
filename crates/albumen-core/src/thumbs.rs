//! The `<pack>.thumbs` sidecar: a cache of thumbnails beside a pack.
//!
//! The layout is [`albumen_format::thumbs`] (`spec/SPEC.md` section 8). A
//! thumbnail is keyed by its original's BLAKE3 hash, so it stays valid
//! whichever entry holds the original. The file is a cache: nothing in it
//! is irreplaceable, so it has no commits and needs no flushes, a torn
//! tail is cut before an append without being saved, and deleting it loses
//! nothing. This module never opens the pack for writing.
//!
//! Thumbnails are made by [`render`], from bytes that were checked against
//! the entry's recorded hash first: a thumbnail made from damaged bytes
//! would be cached under a good original's key for as long as the file
//! lives.

use std::collections::HashMap;
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use albumen_format::{
    decode_thumbnail_record, encode_thumbnail_record, is_thumbs_header, THUMBS_HEADER,
    THUMBS_HEADER_LEN, THUMBS_VERSION,
};
use image::imageops::FilterType;
use image::{DynamicImage, ImageDecoder, ImageReader};

use crate::progress::{keep_going, Observe, Progress};

use crate::names::display_name;
use crate::verify::restore;
use crate::{CoreError, PackReader};

/// Long edge of a thumbnail, in pixels.
pub const THUMBNAIL_EDGE: u32 = 256;

/// Quality of the lossy WebP encoding, on libwebp's 0 to 100 scale.
pub const THUMBNAIL_QUALITY: u8 = 80;

/// Why a thumbnail could not be made from an original.
#[derive(Debug, thiserror::Error)]
pub enum ThumbnailError {
    /// The bytes are not in a format this tool can decode, or are not an
    /// image at all. Expected for anything a pack holds that is not a
    /// JPEG, PNG, GIF, WebP, BMP or TIFF image.
    #[error("not an image this tool can decode (JPEG, PNG, GIF, WebP, BMP and TIFF only)")]
    NotDecodable,
    /// The image is one this tool knows, and it could not be decoded:
    /// damaged, or past the decoder's limits.
    #[error("cannot decode the image: {0}")]
    Decode(String),
    /// The WebP encoder refused, or its result is longer than a record
    /// may hold.
    #[error("cannot encode the thumbnail: {0}")]
    Encode(String),
}

/// The path of a pack's sidecar: the pack's own name with `.thumbs` added.
#[must_use]
pub fn sidecar_path(pack: &Path) -> PathBuf {
    let mut name = pack.as_os_str().to_owned();
    name.push(".thumbs");
    PathBuf::from(name)
}

/// Where each valid record of a sidecar is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Located {
    /// Offset of the image inside the file.
    image: u64,
    /// Length of the image.
    len: u32,
}

/// An open `<pack>.thumbs` file: its records, and a writer's end position.
///
/// A reader stops at the first record that is short or fails its checksum,
/// exactly as the specification says, so [`Self::valid_len`] is always the
/// end of the last valid record. Nothing is written when the store is
/// opened; a file that is not a sidecar, and a torn tail, are dealt with
/// at the first [`Self::append`].
#[derive(Debug)]
pub struct ThumbStore<R = File> {
    file: R,
    /// Every key the file holds, last valid record for each.
    index: HashMap<[u8; 32], Located>,
    /// Valid records, including several for one key.
    records: usize,
    /// End of the last valid record.
    valid_len: u64,
    /// Length of the file as opened.
    file_len: u64,
    /// Whether this store may write.
    writable: bool,
    /// Set by a failed write: the file's end is no longer known.
    poisoned: bool,
    /// Bytes cut from a torn tail, the first time it was done.
    cut: Option<u64>,
    /// Whether a file that was not a sidecar was replaced by one.
    replaced: bool,
}

impl ThumbStore<File> {
    /// Opens a pack's sidecar, creating an empty one if there is none.
    ///
    /// Nothing is written until the first [`Self::append`].
    ///
    /// # Errors
    ///
    /// If the file cannot be opened or read.
    pub fn open(path: &Path) -> Result<Self, CoreError> {
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(path)?;
        Self::new(file, true)
    }

    /// Opens an existing sidecar for reading only.
    ///
    /// Returns `None` if there is no such file: a pack without its sidecar
    /// is complete. Nothing is ever created or changed.
    ///
    /// # Errors
    ///
    /// If the file cannot be read.
    pub fn open_existing(path: &Path) -> Result<Option<Self>, CoreError> {
        let file = match OpenOptions::new().read(true).open(path) {
            Ok(file) => file,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(err) => return Err(err.into()),
        };
        Ok(Some(Self::new(file, false)?))
    }

    /// Rewrites a sidecar so that it holds one record for each key: the
    /// last valid one. Superseded records and a torn tail are gone.
    ///
    /// The new file is written beside the old one and flushed before it
    /// is renamed over it, so at every moment the sidecar is either the
    /// old file, whole and readable, or the new one. If anything fails,
    /// the old file is left as it was and the new one, which this function
    /// created, is removed.
    ///
    /// # Errors
    ///
    /// If the sidecar cannot be read, the new file cannot be created or
    /// written, or the rename is refused. Nothing irreplaceable is at
    /// stake either way.
    pub fn compact(path: &Path) -> Result<Compact, CoreError> {
        let mut store = Self::open(path)?;
        let before = store.file_len();
        let kept = store.len();
        let mut temp_path = path.as_os_str().to_owned();
        temp_path.push(format!(".compact-{}", std::process::id()));
        // Never over a file that is already there: if this is refused,
        // nothing was created and nothing is removed.
        let mut temp = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temp_path)?;
        let done = write_compact(&mut temp, &mut store).and_then(|()| {
            // The old file must be closed before anything is renamed over
            // it on some platforms.
            drop(store);
            fs::rename(&temp_path, path)?;
            Ok(())
        });
        if done.is_err() {
            let _ = fs::remove_file(&temp_path);
            return Err(done.expect_err("checked above"));
        }
        let after = fs::metadata(path)?.len();
        Ok(Compact {
            before,
            after,
            kept,
        })
    }
}

/// What compacting a sidecar did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Compact {
    /// Size of the file before, in bytes.
    pub before: u64,
    /// Size of the file after, in bytes.
    pub after: u64,
    /// Thumbnails kept: one record for each key.
    pub kept: usize,
}

/// Writes the store's last record for each key into `temp`, a new file,
/// and flushes it.
fn write_compact(temp: &mut File, store: &mut ThumbStore<File>) -> Result<(), CoreError> {
    temp.write_all(&THUMBS_HEADER)?;
    let keys: Vec<[u8; 32]> = store.keys().collect();
    for key in keys {
        let Some(image) = store.get(&key)? else {
            continue;
        };
        temp.write_all(&encode_thumbnail_record(&key, &image)?)?;
    }
    temp.sync_all()?;
    Ok(())
}

impl<R: Storage> ThumbStore<R> {
    /// Reads a sidecar from `inner`, positioned at its first byte.
    ///
    /// A store that may not write refuses every [`Self::append`]. The sidecar
    /// is a file, or an in-memory buffer ([`std::io::Cursor`] over a
    /// `Vec<u8>`), so that a damaged one can be checked without writing.
    ///
    /// # Errors
    ///
    /// If `inner` cannot be read.
    pub fn new(mut inner: R, writable: bool) -> Result<Self, CoreError> {
        let file_len = inner.seek(SeekFrom::End(0))?;
        let mut store = Self {
            file: inner,
            index: HashMap::new(),
            records: 0,
            valid_len: 0,
            file_len,
            writable,
            poisoned: false,
            cut: None,
            replaced: false,
        };
        store.walk()?;
        Ok(store)
    }

    /// Reads the records from offset 8 and stops at the first bad one.
    fn walk(&mut self) -> Result<(), CoreError> {
        if self.file_len < THUMBS_HEADER_LEN as u64 {
            return Ok(());
        }
        let mut header = [0u8; THUMBS_HEADER_LEN];
        read_at(&mut self.file, 0, &mut header)?;
        if !is_thumbs_header(&header) {
            return Ok(());
        }
        // Version is the only thing a reader needs from the header; the
        // two unspecified bytes are not looked at.
        let version = u16::from_le_bytes([header[4], header[5]]);
        if version != THUMBS_VERSION {
            return Ok(());
        }
        let mut at = THUMBS_HEADER_LEN as u64;
        while at < self.file_len {
            let Some((key, len)) = self.record_at(at)? else {
                break;
            };
            self.index.insert(
                key,
                Located {
                    image: at + 4 + 32,
                    len: (len as u64 - (4 + 32 + 32) as u64) as u32,
                },
            );
            self.records += 1;
            at += len as u64;
        }
        self.valid_len = at;
        Ok(())
    }

    /// The record at `at`: its key and length. `None` if a reader stops
    /// there, because the record is short, over the cap, or fails its
    /// checksum.
    fn record_at(&mut self, at: u64) -> Result<Option<([u8; 32], usize)>, CoreError> {
        let mut head = [0u8; 4];
        if read_at(&mut self.file, at, &mut head)? < head.len() {
            return Ok(None);
        }
        let n = u32::from_le_bytes(head);
        // The cap is checked before anything is read for the image.
        if n > albumen_format::MAX_THUMBNAIL_LEN {
            return Ok(None);
        }
        // After the length come the key, the image and the checksum. `n` is
        // under the cap, so this is at most 256 KiB plus 64 bytes.
        let mut rest = vec![0u8; n as usize + 64];
        let got = read_at(&mut self.file, at + 4, &mut rest)?;
        rest.truncate(got);
        let mut bytes = Vec::with_capacity(4 + got);
        bytes.extend_from_slice(&head);
        bytes.extend_from_slice(&rest);
        // Only the key is kept; the image borrows `bytes`, which stays here.
        // A record that fails its checksum is where a reader stops, not an
        // error: a damaged sidecar is always openable, and holds what came
        // before the damage.
        let Ok(Some(record)) = decode_thumbnail_record(&bytes) else {
            return Ok(None);
        };
        Ok(Some((record.key, bytes.len())))
    }

    /// How many valid records the file holds, several for one key counted.
    #[must_use]
    pub fn records(&self) -> usize {
        self.records
    }

    /// How many distinct originals the file holds a thumbnail for.
    #[must_use]
    pub fn len(&self) -> usize {
        self.index.len()
    }

    /// Whether the file holds no thumbnail at all.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.index.is_empty()
    }

    /// End of the last valid record.
    #[must_use]
    pub fn valid_len(&self) -> u64 {
        self.valid_len
    }

    /// Length of the file as it was opened. Longer than
    /// [`Self::valid_len`] when a torn tail is waiting to be cut.
    #[must_use]
    pub fn file_len(&self) -> u64 {
        self.file_len
    }

    /// Bytes of a torn tail this store has cut, if it has.
    #[must_use]
    pub fn cut(&self) -> Option<u64> {
        self.cut
    }

    /// Whether a file that was not a sidecar was replaced by one.
    #[must_use]
    pub fn replaced(&self) -> bool {
        self.replaced
    }

    /// Whether the file holds a thumbnail for the original with this hash.
    #[must_use]
    pub fn contains(&self, key: &[u8; 32]) -> bool {
        self.index.contains_key(key)
    }

    /// Every key the file holds a thumbnail for, in no particular order.
    pub fn keys(&self) -> impl Iterator<Item = [u8; 32]> + '_ {
        self.index.keys().copied()
    }

    /// The thumbnail for the original with this hash.
    ///
    /// # Errors
    ///
    /// If the file cannot be read. A thumbnail is never checksummed on
    /// this path: it was when the store was opened, and the file is a cache.
    pub fn get(&mut self, key: &[u8; 32]) -> Result<Option<Vec<u8>>, CoreError> {
        let Some(at) = self.index.get(key) else {
            return Ok(None);
        };
        let mut image = vec![0u8; at.len as usize];
        if read_at(&mut self.file, at.image, &mut image)? < image.len() {
            return Ok(None);
        }
        Ok(Some(image))
    }

    /// Appends one thumbnail. A key already present gets a second record;
    /// readers use the last valid one.
    ///
    /// Before writing, the file is made whole: a file that is not a
    /// sidecar is replaced by an empty one, and a torn tail is cut back to
    /// the last valid record. Nothing is saved: nothing in the file is
    /// irreplaceable. The pack is not touched.
    ///
    /// # Errors
    ///
    /// If the store is read-only, the image is over the cap, or the write
    /// fails. The record is encoded, and the cap checked, before the file
    /// is touched.
    pub fn append(&mut self, key: &[u8; 32], image: &[u8]) -> Result<(), CoreError> {
        if !self.writable {
            return Err(CoreError::SidecarReadOnly);
        }
        if self.poisoned {
            return Err(CoreError::WriterPoisoned);
        }
        let record = encode_thumbnail_record(key, image)?;
        self.make_whole_inner()?;
        self.file.seek(SeekFrom::Start(self.valid_len))?;
        if let Err(err) = self.file.write_all(&record) {
            self.poisoned = true;
            return Err(err.into());
        }
        self.valid_len += record.len() as u64;
        self.file_len = self.valid_len;
        self.index.insert(
            *key,
            Located {
                image: self.valid_len - record.len() as u64 + 4 + 32,
                len: u32::try_from(image.len()).expect("encode checked the length"),
            },
        );
        self.records += 1;
        Ok(())
    }

    /// Makes the file whole, as the first [`Self::append`] would: a file
    /// that is not a sidecar is replaced by an empty one, and a torn tail
    /// is cut. Nothing is saved: nothing in the file is irreplaceable.
    ///
    /// An append does this by itself. Call it when a run that could have
    /// appended ends without doing so, so that the file is left without a
    /// torn tail.
    ///
    /// # Errors
    ///
    /// If the file cannot be written.
    pub fn make_whole(&mut self) -> Result<(), CoreError> {
        if !self.writable {
            return Err(CoreError::SidecarReadOnly);
        }
        if self.poisoned {
            return Err(CoreError::WriterPoisoned);
        }
        self.make_whole_inner()
    }

    fn make_whole_inner(&mut self) -> Result<(), CoreError> {
        let mut header = [0u8; THUMBS_HEADER_LEN];
        let whole = self.file_len >= THUMBS_HEADER_LEN as u64
            && read_at(&mut self.file, 0, &mut header)? == header.len()
            && is_thumbs_header(&header)
            && u16::from_le_bytes([header[4], header[5]]) == THUMBS_VERSION;
        if !whole {
            // Only content that was there counts as replaced: a new,
            // empty file is not a replacement.
            self.replaced = self.file_len > 0;
            self.file.truncate(0)?;
            self.file.seek(SeekFrom::Start(0))?;
            self.file.write_all(&THUMBS_HEADER)?;
            self.file_len = THUMBS_HEADER_LEN as u64;
            self.valid_len = self.file_len;
            return Ok(());
        }
        if self.valid_len < self.file_len {
            let cut = self.file_len - self.valid_len;
            self.file.truncate(self.valid_len)?;
            self.file_len = self.valid_len;
            self.cut = Some(cut);
        }
        Ok(())
    }

    /// Asks the operating system to write the file's contents to disk.
    ///
    /// Nothing requires this: what a crash loses is regenerated.
    ///
    /// # Errors
    ///
    /// If the flush fails.
    pub fn flush(&self) -> Result<(), CoreError> {
        self.file.sync_contents()?;
        Ok(())
    }

    /// Gives back what the store reads and writes.
    #[must_use]
    pub fn into_inner(self) -> R {
        self.file
    }
}

/// What a [`ThumbStore`] keeps a sidecar in: a file, or a buffer in
/// memory for tests.
pub trait Storage: Read + Write + Seek {
    /// Cuts the content back to `len` bytes.
    fn truncate(&mut self, len: u64) -> std::io::Result<()>;
    /// Asks for the content to be written to where it is kept.
    fn sync_contents(&self) -> std::io::Result<()>;
}

impl Storage for File {
    fn truncate(&mut self, len: u64) -> std::io::Result<()> {
        self.set_len(len)
    }

    fn sync_contents(&self) -> std::io::Result<()> {
        self.sync_data()
    }
}

impl Storage for std::io::Cursor<Vec<u8>> {
    fn truncate(&mut self, len: u64) -> std::io::Result<()> {
        self.get_mut()
            .truncate(usize::try_from(len).unwrap_or(usize::MAX));
        let len = self.get_ref().len() as u64;
        if self.position() > len {
            self.set_position(len);
        }
        Ok(())
    }

    fn sync_contents(&self) -> std::io::Result<()> {
        Ok(())
    }
}

/// Reads into `buf` at `at`, and says how many bytes it filled. Fewer
/// than `buf.len()` only when the file ends first.
fn read_at<R: Read + Seek>(file: &mut R, at: u64, buf: &mut [u8]) -> Result<usize, CoreError> {
    file.seek(SeekFrom::Start(at))?;
    let mut filled = 0;
    while filled < buf.len() {
        match file.read(&mut buf[filled..]) {
            Ok(0) => break,
            Ok(n) => filled += n,
            Err(err) if err.kind() == std::io::ErrorKind::Interrupted => {}
            Err(err) => return Err(err.into()),
        }
    }
    Ok(filled)
}

/// Makes the WebP thumbnail of one original.
///
/// The long edge is [`THUMBNAIL_EDGE`] pixels, or the original's own size
/// when that is smaller. The original's EXIF orientation is applied, so
/// the thumbnail is upright. The result is lossy WebP at
/// [`THUMBNAIL_QUALITY`]; a thumbnail is never compared with anything.
pub fn render(original: &[u8]) -> Result<Vec<u8>, ThumbnailError> {
    // With the optional heic feature (ADR 0009), libheif is registered as
    // a decoder of the image crate, once, and the same path below reads
    // HEIC, HEIF and AVIF. Without the feature those formats stay
    // NotDecodable, exactly as before.
    #[cfg(feature = "heic")]
    static HEIC_HOOKS: std::sync::OnceLock<()> = std::sync::OnceLock::new();
    #[cfg(feature = "heic")]
    HEIC_HOOKS.get_or_init(libheif_rs::integration::image::register_all_decoding_hooks);
    let reader = ImageReader::new(std::io::Cursor::new(original))
        .with_guessed_format()
        .map_err(|err| ThumbnailError::Decode(err.to_string()))?;
    let mut decoder = reader.into_decoder().map_err(|err| match err {
        image::ImageError::Unsupported(_) => ThumbnailError::NotDecodable,
        err => ThumbnailError::Decode(err.to_string()),
    })?;
    // An orientation that cannot be read is left as "no transform".
    // libheif's hook decoder reports no orientation; the container's own
    // EXIF has it, and kamadak-exif reads HEIF containers directly. Only
    // a shape the EXIF standard allows is taken; nothing is guessed.
    #[cfg(feature = "heic")]
    let orientation = {
        let from_decoder = decoder
            .orientation()
            .unwrap_or(image::metadata::Orientation::NoTransforms);
        if from_decoder != image::metadata::Orientation::NoTransforms {
            from_decoder
        } else if let Ok(exif) =
            exif::Reader::new().read_from_container(&mut std::io::Cursor::new(original))
        {
            exif.get_field(exif::Tag::Orientation, exif::In::PRIMARY)
                .and_then(|field| field.value.get_uint(0))
                .filter(|value| (1..=8).contains(value))
                .and_then(|value| image::metadata::Orientation::from_exif(value as u8))
                .unwrap_or(from_decoder)
        } else {
            from_decoder
        }
    };
    #[cfg(not(feature = "heic"))]
    let orientation = decoder
        .orientation()
        .unwrap_or(image::metadata::Orientation::NoTransforms);
    let full = DynamicImage::from_decoder(decoder).map_err(|err| match err {
        image::ImageError::Unsupported(_) => ThumbnailError::NotDecodable,
        err => ThumbnailError::Decode(err.to_string()),
    })?;
    let small = shrink(full, orientation);
    encode(&small)
}

/// Reduces an image to the thumbnail's edge, then turns it upright.
fn shrink(mut full: DynamicImage, orientation: image::metadata::Orientation) -> DynamicImage {
    let (w, h) = (full.width(), full.height());
    let long = w.max(h);
    if long > THUMBNAIL_EDGE {
        let k = f64::from(THUMBNAIL_EDGE) / f64::from(long);
        let side = |px: u32| ((f64::from(px) * k).round() as u32).max(1);
        full = full.resize_exact(side(w), side(h), FilterType::Triangle);
    }
    full.apply_orientation(orientation);
    full
}

fn encode(image: &DynamicImage) -> Result<Vec<u8>, ThumbnailError> {
    let mut out = Vec::new();
    let mut encoder = image_webp::WebPEncoder::new(&mut out);
    let mut params = image_webp::EncoderParams::default();
    params.use_lossy = true;
    params.lossy_quality = THUMBNAIL_QUALITY;
    encoder.set_params(params);
    let encode = |data: &[u8], color: image_webp::ColorType| {
        encoder
            .encode(data, image.width(), image.height(), color)
            .map_err(|err| ThumbnailError::Encode(err.to_string()))
    };
    if image.color().has_alpha() {
        let rgba = image.to_rgba8();
        encode(rgba.as_raw(), image_webp::ColorType::Rgba8)?;
    } else {
        let rgb = image.to_rgb8();
        encode(rgb.as_raw(), image_webp::ColorType::Rgb8)?;
    }
    Ok(out)
}

/// What a rebuild of a pack's thumbnails did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ThumbnailReport {
    /// Committed entries the pack holds.
    pub entries: usize,
    /// Thumbnails made and appended.
    pub made: usize,
    /// Entries whose thumbnail was already there, and was kept.
    pub present: usize,
    /// Entries that are not an image this tool decodes. Expected for
    /// anything else a pack may hold.
    pub not_images: Vec<String>,
    /// Entries that are images, and whose thumbnail failed: name, and why.
    pub failed: Vec<(String, String)>,
    /// Whether [`rebuild_observed`] stopped because its observer said so.
    /// The sidecar is whole; the entries not reached are unlisted.
    pub cancelled: bool,
}

/// Makes the thumbnails a pack is missing and appends them to its sidecar.
///
/// Every committed entry is taken in log order. One whose original already
/// has a thumbnail is left alone unless `again` is set. An original is
/// decoded and compared with its recorded hash before anything is made
/// from it; one that does not match is reported, never rendered. The pack
/// is only read.
///
/// # Errors
///
/// If the pack or its sidecar cannot be opened, or the sidecar cannot be
/// written.
pub fn rebuild(
    pack: &Path,
    store: &mut ThumbStore,
    again: bool,
) -> Result<ThumbnailReport, CoreError> {
    rebuild_observed(pack, store, again, &mut |_| true)
}

/// [`rebuild`] that reports and can be stopped.
///
/// The observer is asked before each entry, with the entries passed so
/// far and how many the pack holds. When it answers `false`, the entry
/// last appended stays in the sidecar and nothing more is made: the
/// sidecar is whole, [`ThumbnailReport::cancelled`] is set, and the
/// entries not reached are in none of the report's lists.
///
/// # Errors
///
/// What [`rebuild`] returns.
pub fn rebuild_observed(
    pack: &Path,
    store: &mut ThumbStore,
    again: bool,
    observer: &mut dyn Observe,
) -> Result<ThumbnailReport, CoreError> {
    let mut reader = PackReader::open(pack)?;
    let contents = reader.read_to_end()?;
    let mut report = ThumbnailReport {
        entries: contents.entries.len(),
        ..ThumbnailReport::default()
    };
    for (done, entry) in contents.entries.iter().enumerate() {
        if !keep_going(
            observer,
            Progress {
                done,
                total: Some(contents.entries.len()),
                current: display_name(entry),
            },
        ) {
            report.cancelled = true;
            break;
        }
        if !again && store.contains(&entry.original_blake3) {
            report.present += 1;
            continue;
        }
        let name = display_name(entry);
        let original = match restored(&mut reader, entry) {
            Ok(Some(original)) => original,
            Ok(None) => {
                report
                    .failed
                    .push((name, "the original does not match its recorded hash".into()));
                continue;
            }
            Err(err) => {
                report.failed.push((name, err.to_string()));
                continue;
            }
        };
        match render(&original) {
            Ok(image) => {
                store.append(&entry.original_blake3, &image)?;
                report.made += 1;
            }
            Err(ThumbnailError::NotDecodable) => report.not_images.push(name),
            Err(err) => report.failed.push((name, err.to_string())),
        }
    }
    Ok(report)
}

/// An entry's original, only if it decodes to its recorded hash and size.
/// Shared with the photo-metadata extractor, which trusts nothing it was
/// not proved.
pub(crate) fn restored<R: Read + Seek>(
    reader: &mut PackReader<R>,
    entry: &albumen_format::Entry,
) -> Result<Option<Vec<u8>>, CoreError> {
    let bytes = restore(reader, entry)?;
    Ok((bytes.len() as u64 == entry.original_size
        && blake3::hash(&bytes).as_bytes() == &entry.original_blake3)
        .then_some(bytes))
}
