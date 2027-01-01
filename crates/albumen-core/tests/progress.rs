//! Stopping a long operation cleanly.
//!
//! The oracle, from ADR 0011: an observer that says stop gets a report
//! that says so, and whatever was finished stays exactly as finished:
//! - an import that stops holds every file it took, committed, and the
//!   pack verifies;
//! - a thumbnail rebuild that stops leaves the sidecar whole, and the next
//!   rebuild goes on from there;
//! - an index rebuild that stops changes nothing at all, since it is one
//!   transaction;
//! - a metadata run that stops keeps what it proved, and reads no pack after
//!   the one it was in.

use std::fs;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use albumen_core::{
    index_photos_observed, ingest_observed, rebuild_index, rebuild_index_observed,
    rebuild_thumbnails_observed, verify, Index, IngestItem, IngestOptions, Progress, ThumbStore,
};

const PHOTOS: [&[u8]; 5] = [
    include_bytes!("fixtures/exif-2.jpg"),
    include_bytes!("fixtures/exif-3.jpg"),
    include_bytes!("fixtures/exif-4.jpg"),
    include_bytes!("fixtures/exif-5.jpg"),
    include_bytes!("fixtures/exif-6.jpg"),
];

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
            .join(format!("{}-{tag}-{nanos}", std::process::id()));
        fs::create_dir_all(&path).expect("create temp dir");
        Self(path)
    }

    fn join(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }

    /// Five distinct photographs in a folder, as items to ingest.
    fn items(&self) -> Vec<IngestItem> {
        for (at, bytes) in PHOTOS.iter().enumerate() {
            fs::write(self.join(&format!("p{at}.jpg")), bytes).expect("write a photo");
        }
        (0..PHOTOS.len())
            .map(|at| IngestItem {
                source: self.join(&format!("p{at}.jpg")),
                stored_as: PathBuf::from(format!("p{at}.jpg")),
            })
            .collect()
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// An observer that answers the truth of `go` after each tick, counting.
struct StopAfter {
    ticks: usize,
    seen: Vec<Progress>,
}

impl StopAfter {
    fn new(ticks: usize) -> Self {
        Self {
            ticks,
            seen: Vec::new(),
        }
    }
}

/// A path as the index names it, for comparing against the index: as the
/// system names it, without Windows' `\\?\` prefix. The temp folder is
/// spelled `RUNNER~1` on GitHub's Windows runner and under `/private/var`
/// on macOS, while the index holds the canonical spelling.
fn as_index_names(path: &std::path::Path) -> PathBuf {
    let found = fs::canonicalize(path).expect("the file is there");
    let text = found.to_string_lossy();
    match text.strip_prefix(r"\\?\") {
        Some(rest) => PathBuf::from(rest),
        None => found,
    }
}

impl albumen_core::Observe for StopAfter {
    fn tick(&mut self, progress: Progress) -> bool {
        let go = self.seen.len() < self.ticks;
        self.seen.push(progress);
        go
    }
}

#[test]
fn a_stopped_import_keeps_what_it_took_and_the_pack_verifies() {
    let dir = TempDir::new("stop-ingest");
    let items = dir.items();
    let pack = dir.join("p.mva");

    let mut observer = StopAfter::new(3);
    let report = ingest_observed(&pack, &items, IngestOptions::default(), &mut observer)
        .expect("a stopped ingest is not an error");

    assert!(report.cancelled);
    assert_eq!(report.packs.len(), 1);
    assert_eq!(report.packs[0].added, 3);
    assert!(report.skipped.is_empty(), "{:?}", report.skipped);
    // Asked before each item taken; never asked about the fourth.
    assert_eq!(observer.seen.len(), 4);
    assert_eq!(observer.seen[3].done, 3);
    assert_eq!(observer.seen[0].total, Some(5));
    assert_eq!(observer.seen[0].current, "p0.jpg");

    let verified = verify(&pack).expect("verify");
    assert!(verified.is_healthy(), "{verified:?}");
    assert_eq!(verified.verified(), 3);

    // Taking the rest later adds only the rest.
    let report = albumen_core::ingest(&pack, &items, IngestOptions::default()).expect("ingest");
    assert!(!report.cancelled);
    assert_eq!(report.packs[0].added, 2);
    assert_eq!(report.packs[0].deduplicated, 3);
    // Eight entries: the five originals and three duplicate entries.
    assert_eq!(verify(&pack).expect("verify").verified(), 8);
}

#[test]
fn an_import_run_to_the_end_is_not_marked_stopped() {
    let dir = TempDir::new("stop-ingest-full");
    let items = dir.items();
    let pack = dir.join("p.mva");
    let report = albumen_core::ingest(&pack, &items, IngestOptions::default()).expect("ingest");
    assert!(!report.cancelled);
    assert_eq!(report.packs[0].added, 5);

    // An observer that never refuses is asked about every item.
    let mut seen = 0;
    let report = ingest_observed(
        &dir.join("q.mva"),
        &items,
        IngestOptions::default(),
        &mut |_: Progress| {
            seen += 1;
            true
        },
    )
    .expect("ingest");
    assert!(!report.cancelled);
    assert_eq!(seen, 5);
}

#[test]
fn a_stopped_thumbnail_rebuild_leaves_the_sidecar_whole_and_resumes() {
    let dir = TempDir::new("stop-thumbs");
    let pack = dir.join("p.mva");
    albumen_core::ingest(&pack, &dir.items(), IngestOptions::default()).expect("ingest");

    let mut store = ThumbStore::open(&albumen_core::sidecar_path(&pack)).expect("open the store");
    let mut observer = StopAfter::new(2);
    let report = rebuild_thumbnails_observed(&pack, &mut store, false, &mut observer)
        .expect("a stopped rebuild is not an error");
    store.flush().expect("flush");

    assert!(report.cancelled);
    assert_eq!(report.entries, 5);
    assert_eq!(report.made, 2, "{report:?}");
    assert!(report.failed.is_empty() && report.not_images.is_empty());
    assert_eq!(observer.seen.len(), 3);
    assert_eq!(observer.seen[2].done, 2);

    // Whole: reopening finds both records and nothing torn.
    let mut store = ThumbStore::open(&albumen_core::sidecar_path(&pack)).expect("reopen");
    assert_eq!(store.records(), 2);
    assert_eq!(store.cut(), None, "nothing torn to cut");

    // And the next rebuild makes only the rest.
    let report =
        albumen_core::rebuild_thumbnails(&pack, &mut store, false).expect("resume the rebuild");
    assert!(!report.cancelled);
    assert_eq!(report.made, 3);
    assert_eq!(report.present, 2);
    assert_eq!(store.records(), 5);
    store.flush().expect("flush");
}

#[test]
fn a_stopped_index_rebuild_changes_nothing() {
    let dir = TempDir::new("stop-index");
    let first = dir.join("a.mva");
    let second = dir.join("b.mva");
    albumen_core::ingest(&first, &dir.items()[..2], IngestOptions::default()).expect("ingest");
    albumen_core::ingest(&second, &dir.items()[2..], IngestOptions::default()).expect("ingest");
    let index = dir.join("index.sqlite");

    // An index over the first pack only.
    let before = rebuild_index(&index, std::slice::from_ref(&first)).expect("rebuild");
    assert!(!before.cancelled);
    assert_eq!(before.packs.len(), 1);

    // Stopped before the first pack: the index is as it was.
    let mut observer = StopAfter::new(0);
    let report = rebuild_index_observed(&index, &[first.clone(), second.clone()], &mut observer)
        .expect("a stopped rebuild is not an error");
    assert!(report.cancelled);
    assert!(report.packs.is_empty() && report.skipped.is_empty());
    assert_eq!(observer.seen.len(), 1);
    assert_eq!(observer.seen[0].total, Some(2));
    let held = Index::open_existing(&index)
        .expect("open")
        .expect("still there");
    assert_eq!(held.len().expect("count"), 2);
    assert_eq!(held.packs().expect("packs")[0].path, as_index_names(&first));

    // Stopped after the first pack of two: still as it was, not half new.
    let mut observer = StopAfter::new(1);
    let report = rebuild_index_observed(&index, &[first.clone(), second.clone()], &mut observer)
        .expect("a stopped rebuild is not an error");
    assert!(report.cancelled);
    assert!(report.packs.is_empty());
    let held = Index::open_existing(&index)
        .expect("open")
        .expect("still there");
    assert_eq!(held.len().expect("count"), 2);
    assert_eq!(held.packs().expect("packs").len(), 1);

    // Run to the end: both packs.
    let report = rebuild_index(&index, &[first.clone(), second.clone()]).expect("rebuild");
    assert!(!report.cancelled);
    assert_eq!(report.packs.len(), 2);
    assert_eq!(
        Index::open_existing(&index)
            .expect("open")
            .expect("there")
            .len()
            .expect("count"),
        5
    );
}

#[test]
fn a_stopped_metadata_run_keeps_what_it_proved_and_reads_no_further_pack() {
    let dir = TempDir::new("stop-photos");
    let first = dir.join("a.mva");
    let second = dir.join("b.mva");
    albumen_core::ingest(&first, &dir.items()[..3], IngestOptions::default()).expect("ingest");
    albumen_core::ingest(&second, &dir.items()[3..], IngestOptions::default()).expect("ingest");
    let index = dir.join("index.sqlite");
    rebuild_index(&index, &[first.clone(), second.clone()]).expect("rebuild");

    let mut observer = StopAfter::new(2);
    let report = index_photos_observed(
        &index,
        &[first.clone(), second.clone()],
        false,
        &mut observer,
    )
    .expect("a stopped run is not an error");
    assert!(report.cancelled);
    // Only the first pack was read; it kept the two rows it proved.
    assert_eq!(report.packs.len(), 1);
    assert_eq!(report.packs[0].path, as_index_names(&first));
    assert_eq!(report.packs[0].extracted, 2);
    assert_eq!(report.packs[0].entries, 3);
    let held = Index::open_existing(&index).expect("open").expect("there");
    assert_eq!(held.photo_hashes().expect("hashes").len(), 2);
    assert_eq!(observer.seen[1].done, 1);
    assert_eq!(observer.seen[1].total, None);

    // The rest is picked up later.
    let report = albumen_core::index_photos(&index, &[first, second], false).expect("photos");
    assert!(!report.cancelled);
    assert_eq!(report.extracted(), 3);
    assert_eq!(report.present(), 2);
}
