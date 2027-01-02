//! Import: photographs on disk into new packs, then the caches.
//!
//! An import asks for two folders every time (ADR 0011, decision 7): the
//! photographs, and where the packs go. The originals are only read. New
//! packs are named `albumen-<UTC date and time>.mva` and added to the
//! sources list; then the caches are brought up to date (decision 8).

use std::path::{Path, PathBuf};

use albumen_core::{
    collect, ingest_observed, rebuild_index_observed, Index, IngestOptions, Observe,
};
use serde::Serialize;

use crate::{gallery, sources};

/// The name of a new pack: when it was made, to the second, in UTC. A
/// second import in the same second appends to the same pack instead of
/// colliding.
#[must_use]
pub fn pack_name(seconds: u64) -> String {
    stamp_name("albumen", seconds)
}

/// `<prefix>-<UTC date and time>.mva`, the moment to the second.
#[must_use]
pub fn stamp_name(prefix: &str, seconds: u64) -> String {
    let days = i64::try_from(seconds / 86_400).unwrap_or(i64::from(i32::MAX));
    let clock = seconds % 86_400;
    let (year, month, day) = civil_from_days(days);
    format!(
        "{prefix}-{year:04}-{month:02}-{day:02}T{:02}-{:02}-{:02}Z.mva",
        clock / 3600,
        (clock % 3600) / 60,
        clock % 60
    )
}

/// The year, month and day of a count of days since 1970-01-01 (Howard
/// Hinnant's `civil_from_days`).
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    (
        year,
        u32::try_from(month).unwrap_or(1),
        u32::try_from(day).unwrap_or(1),
    )
}

/// A pack an import wrote to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct WrittenPack {
    /// The pack.
    pub path: String,
    /// Whether this import made the pack.
    pub created: bool,
    /// Originals stored in it by this import.
    pub added: u64,
    /// Files that were already in this pack, so were not stored again.
    pub deduplicated: u64,
    /// Bytes of the originals added.
    pub original_bytes: u64,
    /// Bytes they take in the pack.
    pub stored_bytes: u64,
}

/// What an import did.
#[derive(Debug, Default, PartialEq, Eq, Serialize)]
pub struct Imported {
    /// Whether it was stopped before every file was taken. What was stored
    /// by then is committed, and the caches were not run.
    pub cancelled: bool,
    /// Files found under the photographs folder.
    pub files_found: usize,
    /// Files stored, over every pack.
    pub stored: u64,
    /// The packs written to.
    pub packs: Vec<WrittenPack>,
    /// Files that could not be stored: path, and why.
    pub skipped: Vec<(String, String)>,
    /// Files the library already held in another pack, so were not stored
    /// again: name, and the pack that holds it.
    pub already_held: Vec<(String, String)>,
    /// Files and folders that could not even be read.
    pub problems: Vec<String>,
    /// What the specification obliges to be shown (ADR 0011, decision 9):
    /// a reduced-durability volume, a torn tail that was saved.
    pub warnings: Vec<String>,
    /// What the refresh did, when it ran.
    pub refreshed: Option<gallery::Refreshed>,
    /// Set when the files were stored but the caches could not be made.
    pub refresh_problem: Option<String>,
}

/// Imports the photographs under `photographs` into new packs in
/// `destination`, adds the packs to the sources of `folder`, and brings
/// the caches up to date. The observer is asked before every unit of
/// work and may stop it cleanly.
///
/// Nothing under `photographs` is written. An import that is stopped
/// keeps what it stored, lists the pack, and leaves the caches to the
/// window's Update action.
///
/// # Errors
///
/// A message when the folders cannot be used, a pack cannot be written,
/// or the sources list cannot be updated (the packs are then named, since
/// they exist).
pub fn import(
    folder: &Path,
    index_path: &Path,
    photographs: &Path,
    destination: &Path,
    report: &dyn Fn(gallery::Step),
    observer: &mut dyn Observe,
) -> Result<Imported, String> {
    let photos = canonical(photographs, "the photographs")?;
    let packs_folder = canonical(destination, "the folder for packs")?;
    if !packs_folder.is_dir() {
        return Err(format!("{} is not a folder", destination.display()));
    }
    if photos.is_dir() && packs_folder.starts_with(&photos) {
        return Err(
            "the packs cannot go inside the photographs' folder: later imports would take the packs for photographs"
                .into(),
        );
    }

    let mut out = Imported::default();
    // The pack is named under the folder as the user named it, not under
    // its canonical spelling, which on Windows carries a `\\?\` prefix
    // that belongs in no file a user may edit (the sources list).
    let pack = if destination.is_absolute() {
        destination.to_path_buf()
    } else {
        packs_folder.clone()
    }
    .join(pack_name(now()));
    let mut items = Vec::new();
    collect(&photos, &pack, &mut items, &mut out.problems);
    out.files_found = items.len();
    // A file the library already holds is not stored twice. The index says
    // which those are, and it is trusted only once it is brought up to
    // date for the packs that are listed already.
    if let Some(index) = held(folder, index_path, report, observer, &mut out)? {
        let mut fresh = Vec::new();
        for item in items {
            let mut file = std::fs::File::open(&item.source)
                .map_err(|err| format!("cannot read {}: {err}", item.source.display()))?;
            let mut hasher = blake3::Hasher::new();
            hasher
                .update_reader(&mut file)
                .map_err(|err| format!("{}: {err}", item.source.display()))?;
            let digest: [u8; 32] = *hasher.finalize().as_bytes();
            match index.lookup(&digest).map_err(|err| err.to_string())? {
                Some(entry) => out.already_held.push((
                    item.stored_as.to_string_lossy().into_owned(),
                    entry.pack.to_string_lossy().into_owned(),
                )),
                None => fresh.push(item),
            }
        }
        items = fresh;
    }
    if out.cancelled || items.is_empty() {
        return Ok(out);
    }

    let ingested = ingest_observed(&pack, &items, IngestOptions::default(), &mut |progress| {
        report(gallery::Step::from_progress("import", &progress));
        observer.tick(progress)
    })
    .map_err(|err| err.to_string())?;
    out.cancelled = ingested.cancelled;
    for written in &ingested.packs {
        out.stored += written.added;
        out.warnings
            .extend(written.reduced_durability.as_deref().map(|why| {
                format!(
                    "reduced durability on this volume, {}: {why}",
                    written.path.display()
                )
            }));
        out.warnings
            .extend(written.rescued_tail.as_deref().map(|saved| {
                format!(
                    "a torn end of {} was cut off and saved to {}",
                    written.path.display(),
                    saved.display()
                )
            }));
        if written.added > 0 || written.deduplicated > 0 {
            out.packs.push(WrittenPack {
                path: written.path.to_string_lossy().into_owned(),
                created: written.created,
                added: written.added,
                deduplicated: written.deduplicated,
                original_bytes: written.original_bytes,
                stored_bytes: written.stored_bytes,
            });
        }
    }
    out.skipped = ingested
        .skipped
        .iter()
        .map(|file| (file.name.clone(), file.reason.clone()))
        .collect();
    if out.packs.is_empty() {
        // Nothing was taken, so the pack this import made is an empty
        // file that nothing lists. Only a pack this import created goes.
        if let Some(first) = ingested.packs.first().filter(|pack| pack.created) {
            std::fs::remove_file(&first.path).map_err(|err| {
                format!(
                    "cannot remove the empty pack {}: {err}",
                    first.path.display()
                )
            })?;
        }
        return Ok(out);
    }

    for written in &out.packs {
        sources::add_to(folder, Path::new(&written.path)).map_err(|err| {
            format!(
                "the packs were written ({}) but the sources list was not updated: {err}",
                out.packs
                    .iter()
                    .map(|pack| pack.path.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            )
        })?;
    }
    if out.cancelled {
        return Ok(out);
    }
    match gallery::refresh(folder, index_path, report, observer) {
        Ok(refreshed) => out.refreshed = Some(refreshed),
        Err(err) => out.refresh_problem = Some(err),
    }
    Ok(out)
}

/// The library's index brought up to date for the packs already listed,
/// when there are any. `None` when the library holds no pack yet. A stop
/// during it is reported in `out` and leaves nothing to import under.
///
/// # Errors
///
/// A message when the index cannot be rebuilt.
fn held(
    folder: &Path,
    index_path: &Path,
    report: &dyn Fn(gallery::Step),
    observer: &mut dyn Observe,
    out: &mut Imported,
) -> Result<Option<Index>, String> {
    let packs = gallery::packs_of(folder)?;
    if packs.is_empty() {
        return Ok(None);
    }
    let rebuilt = rebuild_index_observed(index_path, &packs, &mut |progress| {
        report(gallery::Step::from_progress("index", &progress));
        observer.tick(progress)
    })
    .map_err(|err| err.to_string())?;
    out.cancelled = rebuilt.cancelled;
    if out.cancelled || rebuilt.skipped.len() == packs.len() {
        return Ok(None);
    }
    let Some(index) = Index::open_existing(index_path).map_err(|err| err.to_string())? else {
        return Ok(None);
    };
    Ok(if index.is_empty().map_err(|err| err.to_string())? {
        None
    } else {
        Some(index)
    })
}

/// The path as the disk spells it, or a message naming it.
fn canonical(path: &Path, what: &str) -> Result<PathBuf, String> {
    path.canonicalize()
        .map_err(|err| format!("cannot read {what} at {}: {err}", path.display()))
}

/// Seconds since the epoch. The clock before 1970 reads as 1970.
pub(crate) fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|since| since.as_secs())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sources::Line;

    const PHOTOS: [&[u8]; 3] = [
        include_bytes!("../../../crates/albumen-core/tests/fixtures/exif-2.jpg"),
        include_bytes!("../../../crates/albumen-core/tests/fixtures/exif-3.jpg"),
        include_bytes!("../../../crates/albumen-core/tests/fixtures/exif-4.jpg"),
    ];

    struct Dir(PathBuf);

    impl Dir {
        fn new(tag: &str) -> Self {
            let path = std::env::temp_dir().join(format!(
                "albumen-app-import-{tag}-{}-{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .expect("clock")
                    .as_nanos()
            ));
            let _ = std::fs::remove_dir_all(&path);
            std::fs::create_dir_all(&path).expect("make the folder");
            Self(path)
        }
    }

    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// A photographs folder holding three pictures, one in a subfolder, and
    /// an empty destination folder beside it.
    fn folders(tag: &str) -> (Dir, PathBuf, PathBuf) {
        let dir = Dir::new(tag);
        let photos = dir.0.join("holiday");
        std::fs::create_dir_all(photos.join("day 2")).expect("make a subfolder");
        std::fs::write(photos.join("a.jpg"), PHOTOS[0]).expect("write a photo");
        std::fs::write(photos.join("day 2").join("b.jpg"), PHOTOS[1]).expect("write a photo");
        std::fs::write(photos.join("day 2").join("c.jpg"), PHOTOS[2]).expect("write a photo");
        let packs = dir.0.join("packs");
        std::fs::create_dir_all(&packs).expect("make the packs folder");
        (dir, photos, packs)
    }

    fn index(dir: &Dir) -> PathBuf {
        dir.0.join("index.sqlite")
    }

    /// An observer that stops after `ticks` answers.
    struct StopAfter(usize);

    impl Observe for StopAfter {
        fn tick(&mut self, _: albumen_core::Progress) -> bool {
            self.0 = self.0.saturating_sub(1);
            self.0 > 0
        }
    }

    #[test]
    fn a_pack_is_named_for_the_moment_in_utc() {
        assert_eq!(pack_name(0), "albumen-1970-01-01T00-00-00Z.mva");
        assert_eq!(pack_name(951_782_400), "albumen-2000-02-29T00-00-00Z.mva");
        assert_eq!(pack_name(2_000_000_000), "albumen-2033-05-18T03-33-20Z.mva");
    }

    #[test]
    fn an_import_stores_the_files_lists_the_pack_and_makes_the_caches() {
        let (dir, photos, packs) = folders("whole");
        let phases = std::cell::RefCell::new(Vec::new());
        let done = import(
            &dir.0,
            &index(&dir),
            &photos,
            &packs,
            &|step| phases.borrow_mut().push(step.phase),
            &mut |_| true,
        )
        .expect("an import");

        assert!(!done.cancelled);
        assert_eq!((done.files_found, done.stored), (3, 3));
        assert_eq!(done.packs.len(), 1, "{done:?}");
        assert!(done.packs[0].created);
        assert_eq!(done.packs[0].added, 3);
        assert_eq!(
            done.packs[0].original_bytes,
            PHOTOS.iter().map(|photo| photo.len() as u64).sum::<u64>()
        );
        assert!(
            done.skipped.is_empty() && done.problems.is_empty() && done.warnings.is_empty(),
            "{done:?}"
        );
        let refreshed = done.refreshed.as_ref().expect("the caches ran");
        assert_eq!(
            (
                refreshed.packs,
                refreshed.entries,
                refreshed.thumbnails_made
            ),
            (1, 3, 3)
        );

        // The pack is named for now, and the sources name it.
        // The pack is named for now, under the folder as it was named (no
        // canonical prefix, on any platform), and the sources name it.
        let pack = Path::new(&done.packs[0].path);
        assert!(pack
            .file_name()
            .is_some_and(|name| name.to_string_lossy().starts_with(&pack_name(now())[..8])));
        assert_eq!(pack.parent(), Some(packs.as_path()));
        assert!(
            !done.packs[0].path.contains("\\\\?\\"),
            "{}",
            done.packs[0].path
        );
        assert_eq!(sources::read(&dir.0), vec![pack.to_path_buf()]);

        // The gallery shows them under the folder they came from, and the
        // originals are untouched.
        let seen = gallery::photos(&index(&dir), &dir.0.join("journal.mva"))
            .expect("the gallery")
            .photos;
        let mut names: Vec<String> = seen.into_iter().map(|photo| photo.name).collect();
        names.sort();
        assert_eq!(
            names,
            [
                "holiday/a.jpg",
                "holiday/day 2/b.jpg",
                "holiday/day 2/c.jpg"
            ]
        );
        assert_eq!(
            std::fs::read(photos.join("a.jpg")).expect("the original"),
            PHOTOS[0]
        );

        let ran: Vec<&str> = phases.into_inner();
        assert!(
            ran.first() == Some(&"import") && ran.contains(&"index"),
            "{ran:?}"
        );
    }

    #[test]
    fn a_stopped_import_keeps_what_it_stored_and_leaves_the_caches() {
        let (dir, photos, packs) = folders("stopped");
        // Tick 1 lets the first file be stored, tick 2 stops before the second.
        let done = import(
            &dir.0,
            &index(&dir),
            &photos,
            &packs,
            &|_| {},
            &mut StopAfter(2),
        )
        .expect("an import");

        assert!(done.cancelled, "{done:?}");
        assert_eq!(done.stored, 1);
        assert_eq!(
            done.packs.len(),
            1,
            "the pack with one photograph is listed"
        );
        assert!(done.refreshed.is_none() && done.refresh_problem.is_none());
        assert!(!index(&dir).exists(), "the caches were not run");
        assert_eq!(sources::read(&dir.0).len(), 1);

        // The window's Update brings the caches up to date from there.
        let refreshed =
            gallery::refresh(&dir.0, &index(&dir), &|_| {}, &mut |_| true).expect("a refresh");
        assert_eq!((refreshed.entries, refreshed.thumbnails_made), (1, 1));
    }

    #[test]
    fn an_empty_folder_imports_nothing_and_makes_no_pack() {
        let dir = Dir::new("empty");
        let photos = dir.0.join("photos");
        let packs = dir.0.join("packs");
        std::fs::create_dir_all(&photos).expect("make the folder");
        std::fs::create_dir_all(&packs).expect("make the folder");
        crate::sources::write(&dir.0, &[]).expect("the sources");

        let done = import(&dir.0, &index(&dir), &photos, &packs, &|_| {}, &mut |_| {
            true
        })
        .expect("an import");
        assert_eq!((done.files_found, done.stored), (0, 0));
        assert!(done.packs.is_empty() && done.refreshed.is_none());
        assert_eq!(
            std::fs::read_dir(&packs).expect("list").count(),
            0,
            "no pack was made"
        );
    }

    #[test]
    fn the_packs_cannot_go_inside_the_photographs() {
        let (dir, photos, _) = folders("inside");
        let inside = photos.join("packs-here");
        std::fs::create_dir_all(&inside).expect("make the folder");
        let err = import(&dir.0, &index(&dir), &photos, &inside, &|_| {}, &mut |_| {
            true
        })
        .expect_err("refused");
        assert!(err.contains("inside the photographs"), "{err}");
        assert_eq!(
            std::fs::read_dir(&inside).expect("list").count(),
            0,
            "no pack was made"
        );
        assert_eq!(
            sources::read(&dir.0),
            Vec::<PathBuf>::new(),
            "nothing was listed"
        );

        // The photographs inside the packs' folder is the other way round, and allowed.
        std::fs::create_dir_all(dir.0.join("all").join("packs")).expect("make the folder");
        let moved = dir.0.join("all").join("holiday");
        std::fs::rename(&photos, &moved).expect("move the photographs");
        let done = import(
            &dir.0,
            &index(&dir),
            &moved,
            &dir.0.join("all").join("packs"),
            &|_| {},
            &mut |_| true,
        )
        .expect("an import");
        assert_eq!(done.stored, 3);
    }

    #[test]
    fn a_sources_list_that_cannot_be_written_names_the_pack_that_was_written() {
        let (dir, photos, packs) = folders("sources");
        // A folder where the sources file should be blocks the write.
        std::fs::create_dir_all(dir.0.join(sources::SOURCES_FILE)).expect("make the blocker");
        let err = import(&dir.0, &index(&dir), &photos, &packs, &|_| {}, &mut |_| {
            true
        })
        .expect_err("the sources list");
        assert!(
            err.contains("the packs were written") && err.contains(".mva"),
            "{err}"
        );
        assert_eq!(
            std::fs::read_dir(&packs).expect("list").count(),
            1,
            "the pack is there"
        );
        assert_eq!(sources::parse("").len(), 0);
        let _ = Line::Blank;
    }

    #[test]
    fn a_file_the_library_already_holds_is_not_stored_twice() {
        let (dir, photos, packs) = folders("twice");
        let first = import(&dir.0, &index(&dir), &photos, &packs, &|_| {}, &mut |_| {
            true
        })
        .expect("the first import");
        assert_eq!((first.stored, first.already_held.len()), (3, 0));
        let pack_count = std::fs::read_dir(&packs).expect("list").count();

        // The same folder again: every file is known, nothing is written.
        let again = import(&dir.0, &index(&dir), &photos, &packs, &|_| {}, &mut |_| {
            true
        })
        .expect("the second import");
        assert_eq!((again.files_found, again.stored), (3, 0), "{again:?}");
        assert_eq!(again.already_held.len(), 3);
        assert!(
            again.already_held[0].0.starts_with("holiday")
                && again.already_held[0].1.ends_with(".mva")
        );
        assert!(again.packs.is_empty());
        assert_eq!(
            std::fs::read_dir(&packs).expect("list").count(),
            pack_count,
            "no new pack"
        );
        assert_eq!(sources::read(&dir.0).len(), 1);
        assert_eq!(
            gallery::photos(&index(&dir), &dir.0.join("journal.mva"))
                .expect("the gallery")
                .photos
                .len(),
            3
        );

        // A new file among them is stored, on its own; the rest are named.
        // The same picture with one more byte is another file.
        let mut other = PHOTOS[0].to_vec();
        other.push(0);
        std::fs::write(photos.join("new.jpg"), other).expect("write a photo");
        let mixed = import(&dir.0, &index(&dir), &photos, &packs, &|_| {}, &mut |_| {
            true
        })
        .expect("a third import");
        assert_eq!(
            (mixed.files_found, mixed.stored, mixed.already_held.len()),
            (4, 1, 3)
        );
        assert_eq!(mixed.packs.len(), 1, "a second pack holds the one new file");
    }
}
