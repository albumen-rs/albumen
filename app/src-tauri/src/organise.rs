//! Organise: the user's own work, kept in the journal.
//!
//! Every change is one commit in `journal.mva`, flushed (SPEC 13), and the
//! notices the specification obliges are returned to be shown (ADR 0011,
//! decision 9). Nothing here touches a pack.

use std::path::Path;

use albumen_core::library::JOURNAL_FILE;
use albumen_core::{copy_journal, Journal};
use albumen_format::UserRecord;
use serde::Serialize;

use crate::import::stamp_name;

/// What one change did, and what must be shown for it.
#[derive(Debug, Default, PartialEq, Eq, Serialize)]
pub struct Changed {
    /// Whether the original is a favorite now.
    pub favorite: bool,
    /// A reduced-durability volume, or a torn tail that was saved.
    pub warnings: Vec<String>,
}

/// Marks, or unmarks, an original as a favorite. The journal is made when
/// there is none yet: the first change is what a new library needs.
///
/// # Errors
///
/// A message when the journal cannot be opened or the change committed.
pub fn set_favorite(folder: &Path, original: [u8; 32], set: bool) -> Result<Changed, String> {
    let path = folder.join(JOURNAL_FILE);
    let mut journal = Journal::open_or_create(&path).map_err(|err| err.to_string())?;
    let mut out = Changed {
        favorite: set,
        warnings: Vec::new(),
    };
    journal
        .apply(&UserRecord::favorite(original, set))
        .map_err(|err| format!("{}: {err}", path.display()))?;
    notices(&journal, &path, &mut out.warnings);
    Ok(out)
}

/// The notices a journal writer owes the user after a change.
fn notices(journal: &Journal, path: &Path, warnings: &mut Vec<String>) {
    if let Some(why) = journal.reduced_durability() {
        warnings.push(format!(
            "reduced durability on this volume, {}: {why}. The change is saved, but only with a plain flush; back the journal up.",
            path.display()
        ));
    }
    if let Some(saved) = journal.rescued_tail() {
        warnings.push(format!(
            "a change that was interrupted was cut off {} and saved to {}",
            path.display(),
            saved.display()
        ));
    }
}

/// The favorites in the journal, as 64 hex characters, or none when there
/// is no journal yet.
pub fn favorites(folder: &Path) -> Result<Vec<String>, String> {
    let path = folder.join(JOURNAL_FILE);
    match albumen_core::read_journal(&path) {
        Ok(contents) => Ok(contents
            .state
            .favorites
            .iter()
            .map(crate::gallery::hex)
            .collect()),
        Err(albumen_core::CoreError::Io(err)) if err.kind() == std::io::ErrorKind::NotFound => {
            Ok(Vec::new())
        }
        Err(err) => Err(format!("{}: {err}", path.display())),
    }
}

/// Copies the journal into `to`, under a name with the moment of the copy
/// in it, never overwriting. Returns the copy's path and size in bytes.
/// This is what "back the journal up" means: the one file Albumen cannot
/// rebuild, in a second place.
///
/// # Errors
///
/// A message when there is no journal yet, or the copy cannot be made and
/// flushed.
pub fn backup(folder: &Path, to: &Path, seconds: u64) -> Result<Backup, String> {
    let from = folder.join(JOURNAL_FILE);
    if !from.is_file() {
        return Err(
            "there is no journal yet: it is made with your first favorite, tag, caption or album"
                .into(),
        );
    }
    let target = to.join(stamp_name("journal", seconds));
    let bytes = copy_journal(&from, &target).map_err(|err| match err {
        albumen_core::CoreError::Io(ref io) if io.kind() == std::io::ErrorKind::AlreadyExists => {
            format!("{} is there already", target.display())
        }
        err => format!("{}: {err}", target.display()),
    })?;
    Ok(Backup {
        path: target.to_string_lossy().into_owned(),
        bytes,
    })
}

/// A copy of the journal that was made.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Backup {
    /// The copy.
    pub path: String,
    /// Its size in bytes.
    pub bytes: u64,
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn dir(tag: &str) -> PathBuf {
        let path = std::env::temp_dir().join(format!(
            "albumen-app-organise-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("clock")
                .as_nanos()
        ));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).expect("make the folder");
        path
    }

    const A: [u8; 32] = [0x11; 32];
    const B: [u8; 32] = [0x22; 32];

    #[test]
    fn a_favorite_is_written_once_and_read_back_and_taken_back() {
        let folder = dir("favorite");
        assert!(
            favorites(&folder).expect("none").is_empty(),
            "no journal, no favorites"
        );

        let first = set_favorite(&folder, A, true).expect("a favorite");
        assert!(first.favorite && first.warnings.is_empty(), "{first:?}");
        assert!(folder.join(JOURNAL_FILE).is_file(), "the journal was made");
        assert_eq!(favorites(&folder).expect("read"), vec!["11".repeat(32)]);

        let second = set_favorite(&folder, B, true).expect("another");
        assert!(second.warnings.is_empty());
        let mut both = favorites(&folder).expect("read");
        both.sort();
        assert_eq!(both, ["11".repeat(32), "22".repeat(32)]);

        let back = set_favorite(&folder, A, false).expect("unfavorite");
        assert!(!back.favorite && back.warnings.is_empty());
        assert_eq!(favorites(&folder).expect("read"), vec!["22".repeat(32)]);
    }

    #[test]
    fn a_backup_is_a_second_copy_and_never_overwrites() {
        let folder = dir("backup");
        let elsewhere = dir("elsewhere");
        let no = backup(&folder, &elsewhere, 0).expect_err("no journal yet");
        assert!(no.contains("no journal yet"), "{no}");

        set_favorite(&folder, A, true).expect("a favorite");
        let made = backup(&folder, &elsewhere, 951_782_400).expect("a backup");
        assert!(
            made.path.ends_with("journal-2000-02-29T00-00-00Z.mva"),
            "{}",
            made.path
        );
        assert_eq!(
            made.bytes,
            std::fs::metadata(folder.join(JOURNAL_FILE))
                .expect("size")
                .len()
        );
        assert_eq!(
            std::fs::read(&made.path).expect("the copy"),
            std::fs::read(folder.join(JOURNAL_FILE)).expect("the journal")
        );

        // The same moment again is refused; the copy is left as it was.
        let again = backup(&folder, &elsewhere, 951_782_400).expect_err("it is there");
        assert!(again.contains("is there already"), "{again}");
    }
}
