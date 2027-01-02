//! Organise: the user's own work, kept in the journal.
//!
//! Every change is one commit in `journal.mva`, flushed (SPEC 13), and the
//! notices the specification obliges are returned to be shown (ADR 0011,
//! decision 9). Nothing here touches a pack.

use std::path::Path;

use albumen_core::library::JOURNAL_FILE;
use albumen_core::{copy_journal, read_journal, Journal, UserState};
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
    let mut out = Changed {
        favorite: set,
        warnings: Vec::new(),
    };
    commit(
        &path,
        &UserRecord::favorite(original, set),
        &mut out.warnings,
    )?;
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

/// One change the window asked for, over one journal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Change<'a> {
    /// Add, or take off, a tag.
    Tag {
        original: [u8; 32],
        text: &'a str,
        set: bool,
    },
    /// Replace a caption; empty removes it.
    Caption { original: [u8; 32], text: &'a str },
    /// A new, empty album. Its ID comes back.
    AlbumNew { name: &'a str },
    /// Rename an album.
    AlbumRename { album: u64, name: &'a str },
    /// Delete an album, with what it holds (the journal's own rule).
    AlbumDelete { album: u64 },
    /// Put an original in an album, or take it out.
    Member {
        album: u64,
        original: [u8; 32],
        set: bool,
    },
}

impl Change<'_> {
    /// The text the user typed, as it is kept: no space at either end,
    /// and not nothing.
    fn clean(text: &str) -> Result<String, String> {
        let text = text.trim();
        if text.is_empty() {
            return Err("there is no text: type something first".into());
        }
        Ok(text.to_owned())
    }
}

/// What a change did.
#[derive(Debug, Default, PartialEq, Eq, Serialize)]
pub struct Applied {
    /// The album a new album got, or the one renamed or changed.
    pub album: Option<u64>,
    /// A reduced-durability volume, or a torn tail that was saved.
    pub warnings: Vec<String>,
}

/// Applies one change to the journal, in one commit, and returns what must
/// be shown for it. Text is trimmed; an album that is not there is refused
/// before anything is written.
///
/// # Errors
///
/// A message when the change is not allowed, the journal cannot be opened,
/// or the commit fails.
pub fn change(folder: &Path, change: Change<'_>) -> Result<Applied, String> {
    let path = folder.join(JOURNAL_FILE);
    let state = read_state(&path)?;
    let record = match &change {
        Change::Tag {
            original,
            text,
            set,
        } => {
            let text = Change::clean(text)?;
            if *set {
                UserRecord::tag(*original, text)
            } else {
                UserRecord::untag(*original, text)
            }
        }
        Change::Caption { original, text } => UserRecord::caption(*original, text.trim()),
        Change::AlbumNew { name } => UserRecord::album(state.next_album_id(), Change::clean(name)?),
        Change::AlbumRename { album, name } => {
            need_album(&state, *album)?;
            UserRecord::album(*album, Change::clean(name)?)
        }
        Change::AlbumDelete { album } => {
            need_album(&state, *album)?;
            UserRecord::remove_album(*album)
        }
        Change::Member {
            album,
            original,
            set,
        } => {
            need_album(&state, *album)?;
            UserRecord::album_member(*album, *original, *set)
        }
    }
    .map_err(|err| err.to_string())?;
    let album = match &change {
        Change::AlbumNew { .. } => Some(state.next_album_id()),
        Change::AlbumRename { album, .. }
        | Change::AlbumDelete { album }
        | Change::Member { album, .. } => Some(*album),
        _ => None,
    };
    let mut out = Applied {
        album,
        warnings: Vec::new(),
    };
    commit(&path, &record, &mut out.warnings)?;
    Ok(out)
}

/// The journal's state, or nothing when there is no journal yet.
fn read_state(path: &Path) -> Result<UserState, String> {
    match read_journal(path) {
        Ok(contents) => Ok(contents.state),
        Err(albumen_core::CoreError::Io(err)) if err.kind() == std::io::ErrorKind::NotFound => {
            Ok(UserState::default())
        }
        Err(err) => Err(format!("{}: {err}", path.display())),
    }
}

/// An album that must be there.
fn need_album(state: &UserState, album: u64) -> Result<(), String> {
    if album == 0 || !state.albums.contains_key(&album) {
        return Err(format!(
            "there is no album {album} any more; the list was refreshed"
        ));
    }
    Ok(())
}

/// One record, committed, with the writer's notices collected.
fn commit(path: &Path, record: &UserRecord, warnings: &mut Vec<String>) -> Result<(), String> {
    let mut journal = Journal::open_or_create(path).map_err(|err| err.to_string())?;
    journal
        .apply(record)
        .map_err(|err| format!("{}: {err}", path.display()))?;
    notices(&journal, path, warnings);
    Ok(())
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

    #[test]
    fn tags_captions_and_albums_follow_the_journal_rules() {
        let folder = dir("rules");
        // Nothing is written for a change that is not allowed.
        let empty = change(
            &folder,
            Change::Tag {
                original: A,
                text: "  ",
                set: true,
            },
        )
        .expect_err("no text");
        assert!(empty.contains("no text"), "{empty}");
        let gone = change(
            &folder,
            Change::Member {
                album: 7,
                original: A,
                set: true,
            },
        )
        .expect_err("no album");
        assert!(gone.contains("no album 7"), "{gone}");
        assert!(!folder.join(JOURNAL_FILE).exists(), "nothing was written");

        let first = change(
            &folder,
            Change::Tag {
                original: A,
                text: " sea ",
                set: true,
            },
        )
        .expect("a tag");
        assert!(first.album.is_none() && first.warnings.is_empty());
        change(
            &folder,
            Change::Tag {
                original: A,
                text: "sea",
                set: true,
            },
        )
        .expect("the same tag again");
        change(
            &folder,
            Change::Caption {
                original: A,
                text: "  the harbour  ",
            },
        )
        .expect("a caption");
        let sea = change(&folder, Change::AlbumNew { name: "Trips" }).expect("an album");
        let trips = sea.album.expect("its id");
        assert_eq!((trips, sea.warnings.len()), (1, 0));
        change(
            &folder,
            Change::Member {
                album: trips,
                original: A,
                set: true,
            },
        )
        .expect("a member");
        change(
            &folder,
            Change::Member {
                album: trips,
                original: B,
                set: true,
            },
        )
        .expect("another");
        change(
            &folder,
            Change::AlbumRename {
                album: trips,
                name: "Trips abroad",
            },
        )
        .expect("a rename");

        let state = read_state(&folder.join(JOURNAL_FILE)).expect("the state");
        assert_eq!(
            state.tags.get(&A),
            Some(&["sea".to_owned()].into_iter().collect())
        );
        assert_eq!(
            state.captions.get(&A).map(String::as_str),
            Some("the harbour")
        );
        assert_eq!(
            state.albums.get(&trips).map(String::as_str),
            Some("Trips abroad")
        );
        assert_eq!(
            state.members.get(&trips),
            Some(&[A, B].into_iter().collect())
        );

        // A second album gets the next id; deleting one takes its members.
        let two = change(&folder, Change::AlbumNew { name: "Two" })
            .expect("another album")
            .album
            .expect("its id");
        assert_eq!(two, 2);
        change(
            &folder,
            Change::Member {
                album: two,
                original: A,
                set: true,
            },
        )
        .expect("a member");
        change(&folder, Change::AlbumDelete { album: two }).expect("a delete");
        change(
            &folder,
            Change::Member {
                album: trips,
                original: B,
                set: false,
            },
        )
        .expect("out");
        change(
            &folder,
            Change::Tag {
                original: A,
                text: "sea",
                set: false,
            },
        )
        .expect("untagged");
        change(
            &folder,
            Change::Caption {
                original: A,
                text: "",
            },
        )
        .expect("no caption");
        let state = read_state(&folder.join(JOURNAL_FILE)).expect("the state");
        assert!(!state.albums.contains_key(&two) && !state.members.contains_key(&two));
        assert_eq!(state.members.get(&trips), Some(&[A].into_iter().collect()));
        assert!(
            state.tags.is_empty() && state.captions.is_empty(),
            "{state:?}"
        );
    }
}
