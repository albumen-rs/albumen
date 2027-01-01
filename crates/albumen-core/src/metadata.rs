//! Photo metadata in the index: dimensions and EXIF fields, read from the
//! originals.
//!
//! This is ADR 0007 and the `photos` table of `spec/SPEC.md` section 14.
//! An original's own header is the source: dimensions from the format
//! header through `image::ImageReader::into_dimensions`, EXIF from the
//! container through `kamadak-exif`. Neither decodes a pixel; for a
//! Lepton-compressed original the whole original is decoded first,
//! because its bytes must be proved before anything is read from them.
//!
//! The command that fills the table is [`photos`], separate from
//! [`rebuild_index`](crate::rebuild_index) on purpose: `rebuild` walks
//! frame headers only, and this restores originals, which for a library
//! of Lepton-compressed photographs takes a fraction of a second each.

use std::collections::HashSet;

use std::io::{BufReader, Cursor};
use std::path::{Path, PathBuf};

use albumen_format::FormatError;

use crate::index::{packs_in, Index, IndexError};
use crate::progress::{keep_going, Observe, Progress};
use crate::reader::PackReader;
use crate::{CoreError, Item};

/// What an original's own header says about it. Every field may be
/// `None`: unknown is unknown, never guessed.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PhotoMetadata {
    /// Width in pixels, from the original's format header.
    pub width: Option<u32>,
    /// Height in pixels, from the original's format header.
    pub height: Option<u32>,
    /// EXIF orientation, 1 to 8, stored not applied: it describes the
    /// file.
    pub orientation: Option<u16>,
    /// EXIF date taken, rendered `YYYY-MM-DD HH:MM:SS`. EXIF has no time
    /// zone; the string is as the camera wrote it.
    pub taken_at: Option<String>,
    /// EXIF camera make.
    pub camera_make: Option<String>,
    /// EXIF camera model.
    pub camera_model: Option<String>,
}

impl PhotoMetadata {
    /// Whether the original said nothing at all: no header this tool
    /// reads and no EXIF. Such an entry gets no row.
    pub fn is_empty(&self) -> bool {
        self.width.is_none()
            && self.height.is_none()
            && self.orientation.is_none()
            && self.taken_at.is_none()
            && self.camera_make.is_none()
            && self.camera_model.is_none()
    }
}

/// Reads an original's dimensions and EXIF from its bytes.
///
/// The bytes must already be proved: see [`crate::thumbs::rebuild`] for
/// the restore-and-compare rule. No pixel is decoded; a header this tool
/// does not understand is an unknown value, not an error.
#[must_use]
pub fn extract(original: &[u8]) -> PhotoMetadata {
    let dimensions = image::ImageReader::new(Cursor::new(original))
        .with_guessed_format()
        .ok()
        .and_then(|reader| reader.into_dimensions().ok());
    let mut metadata = PhotoMetadata {
        width: dimensions.map(|(width, _)| width),
        height: dimensions.map(|(_, height)| height),
        ..PhotoMetadata::default()
    };
    let Ok(exif) =
        exif::Reader::new().read_from_container(&mut BufReader::new(Cursor::new(original)))
    else {
        return metadata;
    };
    if let Some(field) = exif.get_field(exif::Tag::Orientation, exif::In::PRIMARY) {
        if let Some(value) = field.value.get_uint(0) {
            // The spec allows 1 to 8; anything else is a lie, left NULL.
            if (1..=8).contains(&value) {
                metadata.orientation = Some(value as u16);
            }
        }
    }
    metadata.taken_at = exif
        .get_field(exif::Tag::DateTimeOriginal, exif::In::PRIMARY)
        .and_then(ascii_of)
        .and_then(|text| normalize_datetime(&text));
    metadata.camera_make = exif
        .get_field(exif::Tag::Make, exif::In::PRIMARY)
        .and_then(ascii_of);
    metadata.camera_model = exif
        .get_field(exif::Tag::Model, exif::In::PRIMARY)
        .and_then(ascii_of);
    metadata
}

/// The field's ASCII text, if it is one and is valid UTF-8.
fn ascii_of(field: &exif::Field) -> Option<String> {
    match &field.value {
        exif::Value::Ascii(values) => values
            .first()
            .and_then(|bytes| std::str::from_utf8(bytes).ok())
            // EXIF text ends in a NUL the format demands.
            .map(|text| text.trim_end_matches('\0').to_string())
            .filter(|text| !text.is_empty()),
        _ => None,
    }
}

/// `YYYY:MM:DD HH:MM:SS` as EXIF writes it, rendered with dashes in the
/// date. Anything that is not that shape stays `None`: nothing is
/// guessed, and a value that only looks like a date is not a date. A
/// camera without a clock writes zeros, which is "no date", not a date.
fn normalize_datetime(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    if bytes.len() != 19 {
        return None;
    }
    let blank = |part: &[u8]| part.iter().all(|byte| *byte == b'0');
    if blank(&bytes[0..4]) || blank(&bytes[5..7]) || blank(&bytes[8..10]) {
        return None;
    }
    let date_ok = |bytes: &[u8]| {
        bytes.len() == 10
            && bytes[0..4].iter().all(u8::is_ascii_digit)
            && bytes[4] == b':'
            && bytes[5..7].iter().all(u8::is_ascii_digit)
            && bytes[7] == b':'
            && bytes[8..10].iter().all(u8::is_ascii_digit)
    };
    let time_ok = |bytes: &[u8]| {
        bytes.len() == 8
            && bytes[0..2].iter().all(u8::is_ascii_digit)
            && bytes[2] == b':'
            && bytes[3..5].iter().all(u8::is_ascii_digit)
            && bytes[5] == b':'
            && bytes[6..8].iter().all(u8::is_ascii_digit)
    };
    if bytes.len() == 19 && date_ok(&bytes[0..10]) && bytes[10] == b' ' && time_ok(&bytes[11..19]) {
        Some(format!(
            "{}-{}-{} {}",
            &text[0..4],
            &text[5..7],
            &text[8..10],
            &text[11..19]
        ))
    } else {
        None
    }
}

/// One pack as [`photos`] read it.
#[derive(Debug)]
pub struct PackPhotos {
    /// The pack's absolute path.
    pub path: PathBuf,
    /// Committed entries in the pack.
    pub entries: usize,
    /// Originals whose metadata was extracted and written.
    pub extracted: usize,
    /// Originals that already had a row and were skipped.
    pub present: usize,
    /// Entries that said nothing at all: no header this tool reads, no
    /// EXIF. Expected for anything a pack may hold that is not a
    /// photograph.
    pub not_images: Vec<String>,
    /// Originals that did not verify against their recorded hash, or
    /// could not be read: name, and why.
    pub failed: Vec<(String, String)>,
    /// Where the pack is damaged, if the walk stopped before its end.
    /// What was committed before that has been handled.
    pub damage: Option<FormatError>,
}

/// What one [`photos`] run did.
#[derive(Debug)]
pub struct PhotosReport {
    /// The index file.
    pub index: PathBuf,
    /// Packs that were read, in the order they were given.
    pub packs: Vec<PackPhotos>,
    /// What was given and not read: the path, and why.
    pub skipped: Vec<(PathBuf, String)>,
    /// Whether [`photos_observed`] stopped because its observer said so.
    /// What was proved is in the index; the packs after the one being read
    /// were not read.
    pub cancelled: bool,
}

impl PhotosReport {
    /// How many originals got a row in this run.
    #[must_use]
    pub fn extracted(&self) -> usize {
        self.packs.iter().map(|pack| pack.extracted).sum()
    }

    /// How many already had a row and were skipped for it.
    #[must_use]
    pub fn present(&self) -> usize {
        self.packs.iter().map(|pack| pack.present).sum()
    }
}

/// Fills the index's `photos` table from the originals in the packs
/// given.
///
/// A hash with a row is skipped unless `again`, whatever pack it was
/// seen in: the metadata is of the original, not of a copy. Rows are
/// written one pack at a time, so a run stopped halfway keeps what it
/// proved. The index must exist and be of the current schema version;
/// `rebuild` makes one.
///
/// # Errors
///
/// [`IndexError::WrongSchema`] for an index of another version, or
/// [`IndexError::Sqlite`] or [`IndexError::Io`] if the index cannot be
/// read or written.
pub fn photos(
    index_path: impl AsRef<Path>,
    sources: &[PathBuf],
    again: bool,
) -> Result<PhotosReport, IndexError> {
    photos_observed(index_path, sources, again, &mut |_| true)
}

/// [`photos`] that reports and can be stopped.
///
/// The observer is asked before each original that needs a row, with the
/// originals proved so far (how many there are is not known until the
/// packs are read) and the original's name. When it answers `false`, the
/// pack being read is finished writing what it proved, in its own
/// transaction, and the packs after it are not read;
/// [`PhotosReport::cancelled`] is set. What was proved stays in the index,
/// as after any stopped run.
///
/// # Errors
///
/// What [`photos`] returns.
pub fn photos_observed(
    index_path: impl AsRef<Path>,
    sources: &[PathBuf],
    again: bool,
    observer: &mut dyn Observe,
) -> Result<PhotosReport, IndexError> {
    let index_path = index_path.as_ref();
    let Some(index) = Index::open_existing(index_path)? else {
        return Err(IndexError::Io(std::io::Error::other(format!(
            "there is no index at {}; run `albumen index {} rebuild <pack or folder>` first",
            index_path.display(),
            index_path.display()
        ))));
    };
    let packs = packs_in(sources)?;
    let mut known: HashSet<[u8; 32]> = index.photo_hashes()?;
    let mut report = PhotosReport {
        index: index_path.to_path_buf(),
        packs: Vec::new(),
        skipped: Vec::new(),
        cancelled: false,
    };
    let (mut proved, mut cancelled) = (0, false);
    for path in &packs {
        match photos_of_pack(&mut known, path, &index, again, observer, &mut proved) {
            Ok((pack_report, stop)) => {
                report.packs.push(pack_report);
                if stop {
                    cancelled = true;
                    break;
                }
            }
            Err(PackUnread::Skip(reason)) => report.skipped.push((path.clone(), reason)),
            Err(PackUnread::Index(err)) => return Err(err),
        }
    }
    report.cancelled = cancelled;
    Ok(report)
}

/// Why a pack was not read.
enum PackUnread {
    /// The file is not a readable pack of originals. The others go on.
    Skip(String),
    /// The index's own failure. The run stops.
    Index(IndexError),
}

impl From<IndexError> for PackUnread {
    fn from(err: IndexError) -> Self {
        Self::Index(err)
    }
}

/// The observer state of one pack in [`photos_observed`].
struct PackWork<'a> {
    observer: &'a mut dyn Observe,
    /// Originals proved so far, across packs.
    proved: &'a mut usize,
    /// Whether the observer said stop.
    stop: bool,
}

/// Reads one pack and writes what it proved, in one transaction. Returns
/// the pack's report and whether the observer said stop.
fn photos_of_pack(
    known: &mut HashSet<[u8; 32]>,
    path: &Path,
    index: &Index,
    again: bool,
    observer: &mut dyn Observe,
    proved: &mut usize,
) -> Result<(PackPhotos, bool), PackUnread> {
    let mut work = PackWork {
        observer,
        proved,
        stop: false,
    };
    let pack = photos_of_pack_inner(known, path, index, again, &mut work)?;
    Ok((pack, work.stop))
}

fn photos_of_pack_inner(
    known: &mut HashSet<[u8; 32]>,
    path: &Path,
    index: &Index,
    again: bool,
    work: &mut PackWork<'_>,
) -> Result<PackPhotos, PackUnread> {
    let mut reader = PackReader::open(path).map_err(|err| PackUnread::Skip(err.to_string()))?;
    if reader.header().is_journal() {
        return Err(PackUnread::Skip(
            "it is the user-data journal, not a pack of originals".into(),
        ));
    }
    let mut pack = PackPhotos {
        path: path.to_path_buf(),
        entries: 0,
        extracted: 0,
        present: 0,
        not_images: Vec::new(),
        failed: Vec::new(),
        damage: None,
    };
    // Entries held back until their commit record is validated, as the
    // index does: an interrupted commit contributes nothing.
    let mut held: Vec<albumen_format::Entry> = Vec::new();
    loop {
        match reader.next_item() {
            Ok(Some(Item::Entry { entry, .. })) => held.push(entry),
            Ok(Some(Item::CommitRecord { .. })) => {
                pack.entries += held.len();
                for entry in held.drain(..) {
                    if !again && known.contains(&entry.original_blake3) {
                        pack.present += 1;
                        continue;
                    }
                    let name = crate::names::display_name(&entry);
                    if !keep_going(
                        work.observer,
                        Progress {
                            done: *work.proved,
                            total: None,
                            current: name.clone(),
                        },
                    ) {
                        work.stop = true;
                        return Ok(pack);
                    }
                    let original = match crate::thumbs::restored(&mut reader, &entry) {
                        Ok(Some(original)) => original,
                        Ok(None) => {
                            pack.failed.push((
                                name,
                                "the original does not match its recorded hash".into(),
                            ));
                            continue;
                        }
                        Err(err) => {
                            pack.failed.push((name, err.to_string()));
                            continue;
                        }
                    };
                    let metadata = extract(&original);
                    if metadata.is_empty() {
                        pack.not_images.push(name);
                        continue;
                    }
                    known.insert(entry.original_blake3);
                    index
                        .upsert_photo(&entry.original_blake3, &metadata)
                        .map_err(PackUnread::Index)?;
                    pack.extracted += 1;
                    *work.proved += 1;
                }
            }
            Ok(Some(_)) => {}
            Ok(None) => break,
            Err(CoreError::Format(err)) => {
                // What was committed before the damage has been handled;
                // what follows is not read, as the index does.
                if pack.entries == 0 && pack.extracted == 0 {
                    return Err(PackUnread::Skip(format!("it is damaged at {err}")));
                }
                pack.damage = Some(err);
                break;
            }
            Err(err) => return Err(PackUnread::Skip(err.to_string())),
        }
    }
    Ok(pack)
}

#[cfg(test)]
mod tests {
    use super::*;

    const CAMERA: &[u8] = include_bytes!("../tests/fixtures/exif-camera.jpg");
    const ZERO_DATE: &[u8] = include_bytes!("../tests/fixtures/exif-zero-date.jpg");
    const EXIF_6: &[u8] = include_bytes!("../tests/fixtures/exif-6.jpg");
    const PLAIN: &[u8] =
        include_bytes!("../../albumen-codecs/tests/fixtures/gradient-baseline.jpg");

    #[test]
    fn an_original_with_camera_exif_says_everything_it_wrote() {
        let metadata = extract(CAMERA);
        assert_eq!(metadata.width, Some(640));
        assert_eq!(metadata.height, Some(480));
        assert_eq!(metadata.orientation, Some(6));
        assert_eq!(metadata.taken_at.as_deref(), Some("2024-07-01 12:34:56"));
        assert_eq!(metadata.camera_make.as_deref(), Some("Albumen Cameras"));
        assert_eq!(metadata.camera_model.as_deref(), Some("AC-1"));
        assert!(!metadata.is_empty());
    }

    #[test]
    fn a_zero_date_from_a_camera_without_a_clock_is_no_date() {
        let metadata = extract(ZERO_DATE);
        assert_eq!(metadata.width, Some(96));
        // The camera wrote a date; it is all zeros, which says nothing.
        assert_eq!(metadata.taken_at, None);
    }

    #[test]
    fn an_original_without_exif_has_dimensions_and_nulls() {
        let metadata = extract(PLAIN);
        assert_eq!(metadata.width, Some(96));
        assert_eq!(metadata.height, Some(64));
        assert_eq!(metadata.orientation, None);
        assert_eq!(metadata.taken_at, None);
        assert_eq!(metadata.camera_make, None);
        assert_eq!(metadata.camera_model, None);
        assert!(!metadata.is_empty(), "dimensions are metadata too");
    }

    #[test]
    fn an_exif_orientation_is_taken_and_a_date_can_be_absent() {
        let metadata = extract(EXIF_6);
        assert_eq!(metadata.orientation, Some(6));
        assert_eq!(metadata.width, Some(400));
        assert_eq!(metadata.taken_at, None);
    }

    #[test]
    fn bytes_that_are_no_image_say_nothing_at_all() {
        let metadata = extract(b"this is a text file, not an image");
        assert_eq!(metadata, PhotoMetadata::default());
        assert!(metadata.is_empty());
    }

    #[test]
    fn a_date_must_be_exactly_the_exif_shape_to_be_a_date() {
        assert_eq!(
            normalize_datetime("2024:07:01 12:34:56").as_deref(),
            Some("2024-07-01 12:34:56")
        );
        // Wrong separators, missing fields, extra text: none is a date.
        assert_eq!(normalize_datetime("2024-07-01 12:34:56"), None);
        assert_eq!(normalize_datetime("2024:07:0112:34:56"), None);
        assert_eq!(normalize_datetime("2024:07:01 12:34"), None);
        assert_eq!(normalize_datetime("2024:07:01 12:34:56.500"), None);
        assert_eq!(normalize_datetime("yesterday morning"), None);
        assert_eq!(normalize_datetime(""), None);
    }

    #[test]
    fn a_lepton_encoded_original_says_what_it_is() {
        // The same photograph through the pack's own codec: what `photos`
        // reads after restoring it. Lepton keeps the JPEG's EXIF.
        let jpeg = CAMERA;
        let lepton = albumen_codecs::codec_for(albumen_format::CodecId::Lepton)
            .encode(jpeg)
            .expect("lepton encode");
        let restored = albumen_codecs::codec_for(albumen_format::CodecId::Lepton)
            .decode(&lepton)
            .expect("lepton decode");
        assert_eq!(&restored, jpeg, "lepton is lossless");
        let metadata = extract(&restored);
        assert_eq!(metadata.width, Some(640));
        assert_eq!(metadata.taken_at.as_deref(), Some("2024-07-01 12:34:56"));
    }
}
