//! Where the library's own files are.
//!
//! The **library folder** holds the journal and the index. It is
//! `Albumen` inside the operating system's Documents folder unless another
//! folder is named (ADR 0008). The rule lives here, once, so that the
//! command-line tools and the desktop app cannot disagree about it.
//!
//! Pack paths are never defaulted: packs are wherever the user put them.

use std::path::{Path, PathBuf};

use crate::CoreError;

/// The folder's name inside Documents.
pub const LIBRARY_FOLDER_NAME: &str = "Albumen";
/// The user-data journal's file name.
pub const JOURNAL_FILE: &str = "journal.mva";
/// The index's file name.
pub const INDEX_FILE: &str = "index.sqlite";

/// What decided a resolved path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Origin {
    /// The path was given explicitly. It wins over everything.
    Given,
    /// A library folder was named for this run.
    Library(PathBuf),
    /// The default: `Albumen` inside the Documents folder.
    Default,
}

/// The default library folder, when the operating system has a Documents
/// folder. `None` means there is no default and one must be named.
#[must_use]
pub fn default_folder() -> Option<PathBuf> {
    dirs::document_dir().map(|documents| documents.join(LIBRARY_FOLDER_NAME))
}

/// The library folder of this run: `chosen` when one was named, else the
/// default.
///
/// # Errors
///
/// [`CoreError::Io`] when no folder was named and the operating system
/// gives no Documents folder. There is no hidden fallback (ADR 0008).
pub fn library_folder(chosen: Option<&Path>) -> Result<(PathBuf, Origin), CoreError> {
    if let Some(folder) = chosen {
        return Ok((folder.to_path_buf(), Origin::Library(folder.to_path_buf())));
    }
    default_folder()
        .map(|folder| (folder, Origin::Default))
        .ok_or_else(|| {
            CoreError::Io(std::io::Error::other(
                "the OS gives no Documents folder, so there is no default library folder. Name one explicitly.",
            ))
        })
}

/// The file to use for a journal or an index: the one given, else
/// `file_name` inside the library folder of this run. An explicit path
/// always wins.
///
/// # Errors
///
/// What [`library_folder`] returns.
pub fn resolve(
    chosen: Option<&Path>,
    given: Option<&Path>,
    file_name: &str,
) -> Result<(PathBuf, Origin), CoreError> {
    if let Some(path) = given {
        return Ok((path.to_path_buf(), Origin::Given));
    }
    let (folder, origin) = library_folder(chosen)?;
    Ok((folder.join(file_name), origin))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("albumen-library-{name}-{}", std::process::id()));
        dir
    }

    #[test]
    fn a_named_folder_wins_and_is_marked_as_named() {
        let chosen = tmp("chosen");
        let (folder, origin) = library_folder(Some(&chosen)).expect("named");
        assert_eq!(folder, chosen);
        assert_eq!(origin, Origin::Library(chosen.clone()));
        let (path, origin) = resolve(Some(&chosen), None, JOURNAL_FILE).expect("named");
        assert_eq!(path, chosen.join("journal.mva"));
        assert_eq!(origin, Origin::Library(chosen));
    }

    #[test]
    fn a_given_file_wins_over_the_folder() {
        let chosen = tmp("given");
        let other = tmp("other").join("x.mva");
        let (path, origin) = resolve(Some(&chosen), Some(&other), JOURNAL_FILE).expect("given");
        assert_eq!(path, other);
        assert_eq!(origin, Origin::Given);
    }

    #[test]
    fn without_a_folder_the_default_is_answered_or_refused_never_guessed() {
        // Both answers are well formed on any machine; which one comes
        // depends on whether the OS has a Documents folder.
        match library_folder(None) {
            Ok((folder, Origin::Default)) => assert!(folder.ends_with(LIBRARY_FOLDER_NAME)),
            Ok(_) => panic!("the default is not marked as another origin"),
            Err(err) => assert!(err.to_string().contains("no Documents folder"), "{err}"),
        }
    }
}
