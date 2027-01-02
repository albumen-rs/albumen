//! The gallery: what the grid shows, and the bytes behind it.
//!
//! The grid answers from the index, which is a cache, and the journal,
//! which is the user's own work. Nothing here is written except by
//! [`refresh`], which rebuilds the cache from the packs.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use albumen_core::{
    index_photos_observed, read_journal, rebuild_index_observed, rebuild_thumbnails_observed,
    sidecar_path, Index, Observe, PackState, Progress, ThumbStore, UserState,
};
use serde::Serialize;

use crate::sources;

/// One photograph as the grid shows it. One row per entry: the same
/// original in two packs is two photographs that share a thumbnail.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Photo {
    /// BLAKE3 of the original, as 64 hex characters.
    pub hash: String,
    /// The original's file name.
    pub name: String,
    /// The pack that holds it.
    pub pack: String,
    /// File offset of the entry's frame in its pack.
    pub frame_offset: u64,
    /// Size of the original file.
    pub size: u64,
    /// When it was taken, `YYYY-MM-DD HH:MM:SS`, if the camera wrote it.
    pub taken_at: Option<String>,
    /// Width in pixels, if known.
    pub width: Option<u32>,
    /// Height in pixels, if known.
    pub height: Option<u32>,
    /// Whether the journal marks it a favorite.
    pub favorite: bool,
    /// Its tags, in the journal's order (alphabetical).
    pub tags: Vec<String>,
    /// Its caption, if it has one.
    pub caption: Option<String>,
    /// The albums it is in, by ID.
    pub albums: Vec<u64>,
}

/// An album as the window lists it.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub struct AlbumLine {
    /// The album's ID in the journal.
    pub id: u64,
    /// Its name.
    pub name: String,
}

/// The gallery, and anything wrong with where it reads from.
#[derive(Debug, Default, PartialEq, Eq, Serialize)]
pub struct Gallery {
    /// Every photograph, in the grid's order.
    pub photos: Vec<Photo>,
    /// The albums, by name.
    pub albums: Vec<AlbumLine>,
    /// Every tag in use, once, in order.
    pub tags: Vec<String>,
    /// Set when the journal could not be read: the grid then shows no
    /// favorites, which is a warning, not a reason to hide the photographs.
    pub warning: Option<String>,
}

/// Every photograph in the library, in the order the grid shows them:
/// dated photographs oldest first, then the undated by name.
///
/// A journal that is not there yet means no favorites yet (a new library
/// has none). A journal that is there and cannot be read is a warning.
///
/// # Errors
///
/// A message for the window when the index cannot be read.
pub fn photos(index_path: &Path, journal_path: &Path) -> Result<Gallery, String> {
    let mut gallery = Gallery::default();
    let Some(index) = Index::open_existing(index_path).map_err(|err| err.to_string())? else {
        return Ok(gallery);
    };
    let entries = index.entries().map_err(|err| err.to_string())?;
    let state = match read_journal(journal_path) {
        Ok(contents) => {
            if let Some(damage) = contents.damage {
                gallery.warning = Some(format!(
                    "the journal is damaged at {damage}; favorites shown are those before the damage"
                ));
            }
            contents.state
        }
        Err(albumen_core::CoreError::Io(err)) if err.kind() == std::io::ErrorKind::NotFound => {
            UserState::default()
        }
        Err(err) => {
            gallery.warning = Some(format!("the journal cannot be read: {err}"));
            UserState::default()
        }
    };

    let mut photos = Vec::with_capacity(entries.len());
    for entry in entries {
        let metadata = index.photo(&entry.hash).map_err(|err| err.to_string())?;
        photos.push(Photo {
            name: String::from_utf8_lossy(&entry.name).into_owned(),
            hash: hex(&entry.hash),
            pack: entry.pack.to_string_lossy().into_owned(),
            frame_offset: entry.frame_offset,
            size: entry.original_length,
            taken_at: metadata.as_ref().and_then(|meta| meta.taken_at.clone()),
            width: metadata.as_ref().and_then(|meta| meta.width),
            height: metadata.as_ref().and_then(|meta| meta.height),
            favorite: state.favorites.contains(&entry.hash),
            tags: state
                .tags
                .get(&entry.hash)
                .map_or_else(Vec::new, |tags| tags.iter().cloned().collect()),
            caption: state.captions.get(&entry.hash).cloned(),
            albums: albums_of(&state, &entry.hash),
        });
    }
    sort(&mut photos);
    gallery.photos = photos;
    let mut albums: Vec<AlbumLine> = state
        .albums
        .iter()
        .map(|(id, name)| AlbumLine {
            id: *id,
            name: name.clone(),
        })
        .collect();
    albums.sort();
    gallery.albums = albums;
    gallery.tags = state
        .tags
        .values()
        .flatten()
        .cloned()
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .collect();
    Ok(gallery)
}

/// The albums an original is in, by ID.
fn albums_of(state: &UserState, original: &[u8; 32]) -> Vec<u64> {
    let mut albums: Vec<u64> = state
        .members
        .iter()
        .filter(|(_, members)| members.contains(original))
        .map(|(id, _)| *id)
        .collect();
    albums.sort_unstable();
    albums
}

/// The gallery's order, in place: dated oldest first, then undated by
/// name. Two with the same date keep their pack and name order.
pub fn sort(photos: &mut [Photo]) {
    photos.sort_by(|a, b| match (&a.taken_at, &b.taken_at) {
        (Some(taken_a), Some(taken_b)) => taken_a.cmp(taken_b).then_with(|| a.name.cmp(&b.name)),
        (Some(_), None) => std::cmp::Ordering::Less,
        (None, Some(_)) => std::cmp::Ordering::Greater,
        (None, None) => a.name.cmp(&b.name),
    });
}

/// The MIME type to show an original as, from its name. Anything else is
/// shown as `application/octet-stream`, which the window will not render.
#[must_use]
pub fn mime(name: &str) -> &'static str {
    let extension = name.rsplit('.').next().unwrap_or("").to_ascii_lowercase();
    match extension.as_str() {
        "jpg" | "jpeg" => "image/jpeg",
        "png" => "image/png",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "bmp" => "image/bmp",
        "tif" | "tiff" => "image/tiff",
        "avif" => "image/avif",
        _ => "application/octet-stream",
    }
}

/// An original, restored and proved against its recorded hash (ADR 0011,
/// decision 5: raw bytes over IPC, the whole file in memory).
///
/// # Errors
///
/// What `restore_original` returns, as a message.
pub fn original(pack: &Path, frame_offset: u64) -> Result<Vec<u8>, String> {
    albumen_core::restore_original(pack, frame_offset).map_err(|err| err.to_string())
}

/// Every thumbnail store that is open, one per pack. A store holds the
/// sidecar's record index in memory, so opening it per thumbnail would
/// reread the whole file for each; opened once, a lookup is a seek.
#[derive(Debug, Default)]
pub struct ThumbCache {
    stores: Mutex<HashMap<PathBuf, ThumbStore<std::fs::File>>>,
}

impl ThumbCache {
    /// The WebP thumbnail of an original in a pack, if the sidecar has
    /// one. `None` when there is no thumbnail yet.
    ///
    /// # Errors
    ///
    /// A message when the sidecar cannot be read.
    pub fn get(&self, pack: &Path, hash: &[u8; 32]) -> Result<Option<Vec<u8>>, String> {
        let mut stores = self
            .stores
            .lock()
            .map_err(|_| "the thumbnail cache is poisoned".to_string())?;
        // A sidecar made since the store was opened is not in it.
        let sidecar = sidecar_path(pack);
        let fresh = !matches!(stores.get_mut(pack),
            Some(store) if store.file_len() == file_len(&sidecar)
        );
        if fresh {
            let Some(store) = ThumbStore::open_existing(&sidecar).map_err(|err| err.to_string())?
            else {
                return Ok(None);
            };
            stores.insert(pack.to_path_buf(), store);
        }
        let store = stores.get_mut(pack).expect("the store was just inserted");
        if !store.contains(hash) {
            return Ok(None);
        }
        store.get(hash).map_err(|err| err.to_string())
    }

    /// Forgets every store, so the next lookup rereads its sidecar.
    pub fn clear(&self) {
        if let Ok(mut stores) = self.stores.lock() {
            stores.clear();
        }
    }
}

fn file_len(path: &Path) -> u64 {
    std::fs::metadata(path).map(|meta| meta.len()).unwrap_or(0)
}

/// What [`refresh`] reports as it goes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Step {
    /// Which part: `import`, `index`, `thumbnails` or `metadata`.
    pub phase: &'static str,
    /// Units finished so far.
    pub done: usize,
    /// Units there are, when known.
    pub total: Option<usize>,
    /// What is being worked on.
    pub current: String,
}

impl Step {
    pub(crate) fn from_progress(phase: &'static str, progress: &Progress) -> Self {
        Self {
            phase,
            done: progress.done,
            total: progress.total,
            current: progress.current.clone(),
        }
    }
}

/// What [`refresh`] did.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Refreshed {
    /// Whether it was stopped before the end. The index is then as it
    /// was; thumbnails and metadata made before the stop are kept.
    pub cancelled: bool,
    /// Packs the index now holds.
    pub packs: usize,
    /// Entries in the index.
    pub entries: usize,
    /// Thumbnails made.
    pub thumbnails_made: usize,
    /// Photographs whose metadata was read.
    pub metadata_read: usize,
    /// Paths given that were not indexed, with why.
    pub skipped: Vec<(String, String)>,
    /// Entries that are not images, which get no thumbnail. Expected.
    pub not_images: usize,
    /// Thumbnails that failed: name, and why.
    pub failed: Vec<(String, String)>,
}

/// Brings the caches up to date for the packs the sources name: the
/// index, then each pack's thumbnails, then the photograph metadata. One
/// job; the observer is asked before every unit of work and may stop it
/// cleanly (`albumen_core::progress`).
///
/// Nothing user-made is written. The pack is only read.
///
/// # Errors
///
/// A message when a step fails for a reason other than being stopped.
pub fn refresh(
    folder: &Path,
    index_path: &Path,
    report: &dyn Fn(Step),
    observer: &mut dyn Observe,
) -> Result<Refreshed, String> {
    let packs = packs_of(folder)?;
    let mut out = Refreshed::default();

    let indexed = rebuild_index_observed(index_path, &packs, &mut |progress| {
        report(Step::from_progress("index", &progress));
        observer.tick(progress)
    })
    .map_err(|err| err.to_string())?;
    out.cancelled = indexed.cancelled;
    out.packs = indexed.packs.len();
    out.entries = indexed.packs.iter().map(|pack| pack.entries).sum();
    out.skipped = indexed
        .skipped
        .iter()
        .map(|(path, reason)| (path.to_string_lossy().into_owned(), reason.clone()))
        .collect();
    if indexed.cancelled {
        return Ok(out);
    }
    // Only packs that are current can be worked on: one that is damaged or
    // was skipped has rows the next steps cannot trust.
    let status = albumen_core::index_status(index_path, &packs).map_err(|err| err.to_string())?;
    let current: Vec<PathBuf> = status
        .packs
        .into_iter()
        .filter(|pack| matches!(pack.state, PackState::Current { .. }))
        .map(|pack| pack.path)
        .collect();

    for pack in &current {
        let mut store = ThumbStore::open(&sidecar_path(pack)).map_err(|err| err.to_string())?;
        let thumbs = rebuild_thumbnails_observed(pack, &mut store, false, &mut |progress| {
            report(Step::from_progress("thumbnails", &progress));
            observer.tick(progress)
        })
        .map_err(|err| err.to_string())?;
        store.flush().map_err(|err| err.to_string())?;
        out.thumbnails_made += thumbs.made;
        out.not_images += thumbs.not_images.len();
        out.failed.extend(thumbs.failed);
        if thumbs.cancelled {
            out.cancelled = true;
            return Ok(out);
        }
    }

    let metadata = index_photos_observed(index_path, &current, false, &mut |progress| {
        report(Step::from_progress("metadata", &progress));
        observer.tick(progress)
    })
    .map_err(|err| err.to_string())?;
    out.metadata_read = metadata.extracted();
    out.cancelled = metadata.cancelled;
    Ok(out)
}

/// Every pack the sources of `folder` name, on disk now.
pub fn packs_of(folder: &Path) -> Result<Vec<PathBuf>, String> {
    let mut packs = Vec::new();
    for source in sources::read(folder) {
        if let Ok(found) = crate::library::packs_under(&source) {
            packs.extend(found);
        }
    }
    packs.sort();
    packs.dedup();
    Ok(packs)
}

#[cfg(test)]
mod missing_journal {
    use super::*;

    #[test]
    fn a_journal_that_is_not_there_yet_is_no_favorites_and_a_damaged_one_is_a_warning() {
        let dir = std::env::temp_dir().join(format!("albumen-gallery-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("make the folder");
        let index = dir.join("index.sqlite");

        // No index: nothing, and no complaint.
        let empty = photos(&index, &dir.join("journal.mva")).expect("an answer");
        assert!(empty.photos.is_empty() && empty.warning.is_none());

        // An index and no journal: the photographs, and no complaint.
        let pack = dir.join("p.mva");
        std::fs::write(dir.join("a.txt"), b"bytes").expect("write an input");
        let items = vec![albumen_core::IngestItem {
            source: dir.join("a.txt"),
            stored_as: PathBuf::from("a.txt"),
        }];
        albumen_core::ingest(&pack, &items, albumen_core::IngestOptions::default())
            .expect("ingest");
        albumen_core::rebuild_index(&index, std::slice::from_ref(&pack)).expect("rebuild");
        let seen = photos(&index, &dir.join("journal.mva")).expect("an answer");
        assert_eq!(seen.photos.len(), 1);
        assert_eq!(seen.photos[0].name, "a.txt");
        assert_eq!(seen.warning, None);
        assert!(!seen.photos[0].favorite);

        // A journal that is there and is not one: a warning, and the
        // photographs still shown.
        std::fs::write(dir.join("journal.mva"), b"this is not a journal").expect("write");
        let seen = photos(&index, &dir.join("journal.mva")).expect("an answer");
        assert_eq!(seen.photos.len(), 1);
        assert!(seen.warning.is_some(), "{:?}", seen.warning);

        std::fs::remove_dir_all(&dir).expect("clean up");
    }
}

#[cfg(test)]
mod refresh_tests {
    use super::*;
    use crate::sources::Line;

    const PHOTOS: [&[u8]; 5] = [
        include_bytes!("../../../crates/albumen-core/tests/fixtures/exif-2.jpg"),
        include_bytes!("../../../crates/albumen-core/tests/fixtures/exif-3.jpg"),
        include_bytes!("../../../crates/albumen-core/tests/fixtures/exif-4.jpg"),
        include_bytes!("../../../crates/albumen-core/tests/fixtures/exif-5.jpg"),
        include_bytes!("../../../crates/albumen-core/tests/fixtures/exif-6.jpg"),
    ];

    struct Dir(PathBuf);

    impl Dir {
        fn new(tag: &str) -> Self {
            let path = std::env::temp_dir().join(format!(
                "albumen-app-refresh-{tag}-{}-{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .expect("clock")
                    .as_nanos()
            ));
            fs::create_dir_all(&path).expect("make the folder");
            Self(path)
        }
    }

    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    use std::fs;

    /// A library folder whose sources name one pack of five photographs,
    /// with no index and no thumbnails.
    fn library(tag: &str) -> Dir {
        let dir = Dir::new(tag);
        let mut items = Vec::new();
        for (at, bytes) in PHOTOS.iter().enumerate() {
            let source = dir.0.join(format!("p{at}.jpg"));
            fs::write(&source, bytes).expect("write a photo");
            items.push(albumen_core::IngestItem {
                source,
                stored_as: PathBuf::from(format!("p{at}.jpg")),
            });
        }
        let pack = dir.0.join("photos.mva");
        albumen_core::ingest(&pack, &items, albumen_core::IngestOptions::default())
            .expect("ingest");
        crate::sources::write(&dir.0, &[Line::Source(pack)]).expect("write the sources");
        dir
    }

    /// An observer that stops after `ticks` answers.
    struct StopAfter(usize);

    impl Observe for StopAfter {
        fn tick(&mut self, _: Progress) -> bool {
            self.0 = self.0.saturating_sub(1);
            self.0 > 0
        }
    }

    #[test]
    fn a_refresh_makes_the_index_the_thumbnails_and_the_metadata_once() {
        let dir = library("once");
        let index = dir.0.join("index.sqlite");
        let steps = std::cell::RefCell::new(Vec::new());
        let done = refresh(
            &dir.0,
            &index,
            &|step| steps.borrow_mut().push(step.phase),
            &mut |_| true,
        )
        .expect("a refresh over a good pack");

        assert!(!done.cancelled);
        assert_eq!((done.packs, done.entries), (1, 5));
        assert_eq!((done.thumbnails_made, done.metadata_read), (5, 5));
        assert!(
            done.failed.is_empty() && done.skipped.is_empty(),
            "{done:?}"
        );
        assert!(index.is_file(), "the index was made");
        let phases: Vec<&str> = steps.into_inner();
        assert!(phases.contains(&"index") && phases.contains(&"thumbnails"));
        assert!(phases.contains(&"metadata"), "{phases:?}");

        let seen = photos(&index, &dir.0.join("journal.mva"))
            .expect("the gallery")
            .photos;
        assert_eq!(seen.len(), 5);

        // Again: nothing left to make.
        let again = refresh(&dir.0, &index, &|_| {}, &mut |_| true).expect("a refresh");
        assert_eq!((again.thumbnails_made, again.metadata_read), (0, 0));
    }

    #[test]
    fn a_refresh_stopped_in_the_thumbnails_keeps_what_it_made_and_the_index() {
        let dir = library("stopped");
        let index = dir.0.join("index.sqlite");
        // Tick 1 lets the index step run, tick 2 lets the first thumbnail
        // be made, tick 3 stops before the second.
        let done = refresh(&dir.0, &index, &|_| {}, &mut StopAfter(3)).expect("a refresh");
        assert!(done.cancelled, "{done:?}");
        assert_eq!(done.thumbnails_made, 1);
        assert_eq!(done.metadata_read, 0);
        assert!(index.is_file(), "the index was made before the stop");
        let store =
            ThumbStore::open(&sidecar_path(&dir.0.join("photos.mva"))).expect("the sidecar");
        assert_eq!(store.records(), 1);

        // Going on finishes the job: the other four, and the metadata.
        let rest = refresh(&dir.0, &index, &|_| {}, &mut |_| true).expect("a refresh");
        assert!(!rest.cancelled);
        assert_eq!((rest.thumbnails_made, rest.metadata_read), (4, 5));
    }
}

/// A hash as 64 hex characters.
pub fn hex(hash: &[u8; 32]) -> String {
    hash.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// A shared handle to the thumbnail cache.
pub type SharedThumbCache = Arc<ThumbCache>;

#[cfg(test)]
mod tests {
    use super::*;

    fn photo(name: &str, taken_at: Option<&str>) -> Photo {
        Photo {
            hash: String::new(),
            name: name.into(),
            pack: String::new(),
            frame_offset: 0,
            size: 0,
            taken_at: taken_at.map(str::to_owned),
            width: None,
            height: None,
            favorite: false,
            tags: Vec::new(),
            caption: None,
            albums: Vec::new(),
        }
    }

    #[test]
    fn dated_photographs_come_oldest_first_and_undated_last_by_name() {
        let mut photos = vec![
            photo("z.jpg", None),
            photo("b.jpg", Some("2024-05-01 10:00:00")),
            photo("a.jpg", None),
            photo("c.jpg", Some("2020-01-01 00:00:00")),
            photo("a.jpg", Some("2024-05-01 10:00:00")),
        ];
        sort(&mut photos);
        let names: Vec<&str> = photos.iter().map(|photo| photo.name.as_str()).collect();
        assert_eq!(names, ["c.jpg", "a.jpg", "b.jpg", "a.jpg", "z.jpg"]);
    }

    #[test]
    fn the_mime_type_follows_the_extension_not_the_file() {
        assert_eq!(mime("IMG_0001.JPG"), "image/jpeg");
        assert_eq!(mime("a.heic"), "application/octet-stream");
        assert_eq!(mime("noextension"), "application/octet-stream");
        assert_eq!(mime("x.png"), "image/png");
    }

    #[test]
    fn a_hash_is_64_hex_characters() {
        assert_eq!(hex(&[0u8; 32]).len(), 64);
        assert_eq!(hex(&[0xab; 32]), "ab".repeat(32));
    }
}
