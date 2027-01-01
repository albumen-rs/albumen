//! What the library holds, for the window to show.
//!
//! One call answers everything the first screen needs: where the library
//! folder is and what decided that, where the journal is (with the
//! reminder that it must be backed up, which `SPEC.md` section 13 makes an
//! obligation), and every pack the sources list names with how it stands
//! against the index. Nothing here is written.

use std::fs;
use std::path::{Path, PathBuf};

use albumen_core::{index_status, library, PackState};
use serde::Serialize;

use crate::sources;

/// The first screen's answer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Overview {
    /// The library folder.
    pub library: String,
    /// What decided it: named for this run, or the default.
    pub origin: String,
    /// The user-data journal: albums, favorites, tags and captions. It
    /// cannot be rebuilt.
    pub journal: String,
    /// Whether the journal file is there yet.
    pub journal_exists: bool,
    /// The index: a cache of the packs.
    pub index: String,
    /// Whether the index file is there yet.
    pub index_exists: bool,
    /// The sources list's file.
    pub sources_file: String,
    /// The sources, each with what is wrong with it, if anything.
    pub sources: Vec<SourceLine>,
    /// Every pack the sources name, by absolute path, each once, sorted.
    pub packs: Vec<PackLine>,
    /// How many packs are not current in the index.
    pub not_current: usize,
}

/// One line of the sources list, as the app could use it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SourceLine {
    /// The path as written.
    pub path: String,
    /// Why it names no pack: when there is nothing there, or it is
    /// neither a pack nor a folder.
    pub problem: Option<String>,
}

/// One pack, and how it stands against the index.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PackLine {
    /// The pack's absolute path.
    pub path: String,
    /// `current`, `stale` or `not indexed`.
    pub state: String,
    /// Entries the index holds for it, when it is indexed.
    pub entries: Option<usize>,
}

/// The overview of the library folder `chosen`, or of the default one.
///
/// # Errors
///
/// A message for the window when the operating system gives no Documents
/// folder and none was named, or when the index cannot be read.
pub fn overview(chosen: Option<&Path>) -> Result<Overview, String> {
    let (folder, origin) = library::library_folder(chosen).map_err(|err| err.to_string())?;
    let journal = folder.join(library::JOURNAL_FILE);
    let index = folder.join(library::INDEX_FILE);
    let sources_file = folder.join(sources::SOURCES_FILE);

    let mut lines = Vec::new();
    let mut packs = Vec::new();
    for source in sources::read(&folder) {
        match packs_under(&source) {
            Ok(found) if !found.is_empty() => {
                lines.push(SourceLine {
                    path: source.to_string_lossy().into_owned(),
                    problem: None,
                });
                packs.extend(found);
            }
            Ok(_) => lines.push(SourceLine {
                path: source.to_string_lossy().into_owned(),
                problem: Some("there is no pack in it".into()),
            }),
            Err(err) => lines.push(SourceLine {
                path: source.to_string_lossy().into_owned(),
                problem: Some(err),
            }),
        }
    }
    packs.sort();
    packs.dedup();

    let states = index_status(&index, &packs).map_err(|err| err.to_string())?;
    let packs: Vec<PackLine> = states
        .packs
        .into_iter()
        .map(|status| {
            let (state, entries) = match status.state {
                PackState::Current { entries } => ("current", Some(entries)),
                PackState::Stale { entries, .. } => ("stale", Some(entries)),
                PackState::NotIndexed => ("not indexed", None),
            };
            PackLine {
                path: status.path.to_string_lossy().into_owned(),
                state: state.into(),
                entries,
            }
        })
        .collect();

    Ok(Overview {
        origin: match origin {
            library::Origin::Default => "the default, Albumen inside your Documents folder".into(),
            _ => "named for this run".into(),
        },
        library: folder.to_string_lossy().into_owned(),
        journal_exists: journal.is_file(),
        journal: journal.to_string_lossy().into_owned(),
        index_exists: index.is_file(),
        index: index.to_string_lossy().into_owned(),
        sources_file: sources_file.to_string_lossy().into_owned(),
        sources: lines,
        not_current: packs.iter().filter(|pack| pack.state != "current").count(),
        packs,
    })
}

/// Every pack under `source`: the file itself, or the `.mva` files below
/// the folder, following no symbolic link.
pub(crate) fn packs_under(source: &Path) -> Result<Vec<PathBuf>, String> {
    let metadata = fs::symlink_metadata(source)
        .map_err(|_| format!("there is nothing at {}", source.display()))?;
    if metadata.file_type().is_symlink() {
        return Err("it is a symbolic link, which is not followed".into());
    }
    if metadata.is_file() {
        return Ok(vec![source.to_path_buf()]);
    }
    if !metadata.is_dir() {
        return Err("it is neither a pack nor a folder".into());
    }
    let mut found = Vec::new();
    let mut queue = vec![source.to_path_buf()];
    while let Some(dir) = queue.pop() {
        let entries = fs::read_dir(&dir).map_err(|err| format!("{}: {err}", dir.display()))?;
        for entry in entries.flatten() {
            let path = entry.path();
            // `entry.metadata` does not follow the link.
            let Ok(meta) = entry.metadata() else {
                continue;
            };
            if meta.file_type().is_symlink() {
                continue;
            }
            if meta.is_dir() {
                queue.push(path);
            } else if path.extension().is_some_and(|ext| ext == "mva") {
                found.push(path);
            }
        }
    }
    Ok(found)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A fresh folder, removed when the guard drops.
    struct Dir(PathBuf);

    impl Dir {
        fn new(tag: &str) -> Self {
            let path = std::env::temp_dir().join(format!(
                "albumen-app-overview-{tag}-{}-{}",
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

    fn text(path: &Path) -> String {
        path.to_string_lossy().into_owned()
    }

    #[test]
    fn a_library_with_nothing_shows_where_everything_will_be_and_makes_none_of_it() {
        let dir = Dir::new("empty");
        let seen = overview(Some(&dir.0)).expect("an overview of nothing");
        assert_eq!(seen.library, text(&dir.0));
        assert!(seen.sources.is_empty() && seen.packs.is_empty());
        assert_eq!(seen.not_current, 0);
        assert!(!seen.journal_exists && !seen.index_exists);
        assert!(seen.journal.ends_with("journal.mva"));
        assert!(seen.index.ends_with("index.sqlite"));
        // Reading made nothing.
        assert_eq!(fs::read_dir(&dir.0).expect("list").count(), 0);
    }

    #[test]
    fn packs_come_from_every_source_once_and_say_how_they_stand() {
        let dir = Dir::new("packs");
        let inner = dir.0.join("2019").join("january");
        fs::create_dir_all(&inner).expect("folders");
        for name in ["a.mva", "b.mva", "notes.txt"] {
            fs::write(inner.join(name), b"bytes").expect("write a file");
        }
        // The same pack named twice: once as a file, once through its folder.
        crate::sources::write(
            &dir.0,
            &[
                crate::sources::Line::Source(dir.0.clone()),
                crate::sources::Line::Source(inner.join("a.mva")),
                crate::sources::Line::Source(dir.0.join("gone")),
                crate::sources::Line::Blank,
            ],
        )
        .expect("write the sources");

        let seen = overview(Some(&dir.0)).expect("an overview");
        // The index names a pack by its canonical path, which may spell
        // the temp folder differently (`RUNNER~1` on GitHub's Windows
        // runner, `/private/var` on macOS), so compare file names.
        let names: Vec<&str> = seen
            .packs
            .iter()
            .map(|pack| pack.path.rsplit(['\\', '/']).next().unwrap_or(""))
            .collect();
        assert_eq!(names, ["a.mva", "b.mva"]);
        assert!(
            seen.packs
                .iter()
                .all(|pack| std::path::Path::new(&pack.path).is_file()),
            "each pack is named as it is on disk: {:?}",
            seen.packs
        );
        assert!(seen.packs.iter().all(|pack| pack.state == "not indexed"));
        assert_eq!(seen.not_current, 2);
        assert_eq!(seen.sources.len(), 3);
        assert_eq!(seen.sources[0].problem, None);
        assert!(seen.sources[2]
            .problem
            .as_deref()
            .is_some_and(|p| p.contains("nothing")));
    }
}
