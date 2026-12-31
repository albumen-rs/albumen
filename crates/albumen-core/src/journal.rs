//! The user-data journal: the one file Albumen keeps that it cannot rebuild.
//!
//! Albums, favorites, tags and captions are the user's work. They live in
//! `journal.mva`, a `.mva` file that holds only user-data records
//! (`spec/SPEC.md` section 13, ADR 0005). It reuses the pack's frames,
//! checksums, commit records, flushes and torn-tail rule: what is new here
//! is the record, a commit that holds no entries, and the state the records
//! add up to.
//!
//! Every change is one commit, with the pack's two flushes. A change lost
//! to a crash is one the user can see is missing and repeat.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{File, OpenOptions};
use std::io;
use std::path::Path;

use albumen_format::{Action, FileHeader, Kind, Subject, UserRecord};

use crate::writer::PackWriter;
use crate::{Commit, CoreError, NotWritable};

/// The user's work, as the journal's committed records add up.
///
/// The state is the result of applying every committed record in order; a
/// later record replaces an earlier one for the same subject. Originals are
/// named by their BLAKE3 hash, whether or not any pack holds them.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct UserState {
    /// Tags per original, in the order the tags sort in.
    pub tags: BTreeMap<[u8; 32], BTreeSet<String>>,
    /// Originals marked as favorites.
    pub favorites: BTreeSet<[u8; 32]>,
    /// Captions per original.
    pub captions: BTreeMap<[u8; 32], String>,
    /// Living albums by ID, and their names.
    pub albums: BTreeMap<u64, String>,
    /// Members per living album. An album with no members has no entry.
    pub members: BTreeMap<u64, BTreeSet<[u8; 32]>>,
}

impl UserState {
    /// The state after applying `records` in order.
    #[must_use]
    pub fn from_records<'a>(records: impl IntoIterator<Item = &'a UserRecord>) -> Self {
        let mut state = Self::default();
        for record in records {
            state.apply(record);
        }
        state
    }

    /// Applies one record.
    pub fn apply(&mut self, record: &UserRecord) {
        match (&record.kind, record.action, &record.subject) {
            (Kind::Tag, Action::Set, Subject::Tag { original, text }) => {
                self.tags.entry(*original).or_default().insert(text.clone());
            }
            (Kind::Tag, Action::Remove, Subject::Tag { original, text }) => {
                if let Some(tags) = self.tags.get_mut(original) {
                    tags.remove(text);
                    if tags.is_empty() {
                        self.tags.remove(original);
                    }
                }
            }
            (Kind::Favorite, Action::Set, Subject::Favorite { original }) => {
                self.favorites.insert(*original);
            }
            (Kind::Favorite, Action::Remove, Subject::Favorite { original }) => {
                self.favorites.remove(original);
            }
            // A caption is always set: an empty one removes it.
            (Kind::Caption, _, Subject::Caption { original, text }) => {
                if text.is_empty() {
                    self.captions.remove(original);
                } else {
                    self.captions.insert(*original, text.clone());
                }
            }
            (Kind::Album, Action::Set, Subject::Album { album, name }) => {
                self.albums.entry(*album).or_default().clone_from(name);
            }
            // Removing an album removes its members too.
            (Kind::Album, Action::Remove, Subject::Album { album, name: _ }) => {
                self.albums.remove(album);
                self.members.remove(album);
            }
            (Kind::AlbumMember, Action::Set, Subject::AlbumMember { album, original }) => {
                self.members.entry(*album).or_default().insert(*original);
            }
            (Kind::AlbumMember, Action::Remove, Subject::AlbumMember { album, original }) => {
                if let Some(members) = self.members.get_mut(album) {
                    members.remove(original);
                    if members.is_empty() {
                        self.members.remove(album);
                    }
                }
            }
            // `UserRecord::decode` and the constructors never build one of
            // these: the subject always goes with the kind and action.
            _ => {}
        }
    }

    /// The records that hold this state and nothing else: what a compacted
    /// journal would hold.
    #[must_use]
    pub fn to_records(&self) -> Vec<UserRecord> {
        let mut out = Vec::new();
        let record = |result: Result<UserRecord, albumen_format::FormatError>| {
            result.expect("a state holds only records that can be written")
        };
        for (album, name) in &self.albums {
            out.push(record(UserRecord::album(*album, name)));
        }
        for (album, members) in &self.members {
            for original in members {
                out.push(record(UserRecord::album_member(*album, *original, true)));
            }
        }
        for (original, tags) in &self.tags {
            for text in tags {
                out.push(record(UserRecord::tag(*original, text)));
            }
        }
        for original in &self.favorites {
            out.push(UserRecord::favorite(*original, true));
        }
        for (original, text) in &self.captions {
            out.push(record(UserRecord::caption(*original, text)));
        }
        out
    }

    /// An album ID no living album uses: one more than the highest. A
    /// removed album's ID may be used again: the index is rebuilt from the
    /// journal, so nothing in Albumen can still name the old one.
    #[must_use]
    pub fn next_album_id(&self) -> u64 {
        self.albums
            .last_key_value()
            .map_or(1, |(id, _)| id.saturating_add(1))
    }

    /// Whether nothing is tagged, favorited, captioned or in an album.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.tags.is_empty()
            && self.favorites.is_empty()
            && self.captions.is_empty()
            && self.albums.is_empty()
            && self.members.is_empty()
    }
}

/// A journal open for writing.
///
/// Every change is one commit: a record frame, a flush, a commit record, a
/// flush. The journal is never sealed. After any failed write the writer is
/// poisoned, like a pack's: drop it and open the journal again.
pub struct Journal {
    writer: PackWriter,
}

impl Journal {
    /// Creates a new, empty journal.
    ///
    /// Fails if the file exists. The parent folder must exist: which folder
    /// is the application's decision. Flushes the file and then its
    /// directory, so that the new file's name is durable.
    ///
    /// # Errors
    ///
    /// [`CoreError::Io`], including when the file already exists.
    pub fn create(path: impl AsRef<Path>) -> Result<Self, CoreError> {
        Ok(Self {
            writer: PackWriter::create_with_header(path, FileHeader::journal())?,
        })
    }

    /// Opens an existing journal for appending.
    ///
    /// Walks the whole log first. The file must carry the journal flag: a
    /// pack of originals is refused. A torn tail, a change that a crash
    /// interrupted, is removed under the pack's three rules: only when
    /// nothing intact follows any damage, saved first to
    /// `<journal>.torn-<offset>`, and the cut flushed before appending.
    ///
    /// # Errors
    ///
    /// [`CoreError::NotWritable`], [`CoreError::Format`] for the file
    /// header, or [`CoreError::Io`].
    pub fn open(path: impl AsRef<Path>) -> Result<Self, CoreError> {
        Ok(Self {
            writer: PackWriter::open_journal(path)?,
        })
    }

    /// Opens the journal, creating it if it does not exist.
    ///
    /// # Errors
    ///
    /// As [`Self::open`] or [`Self::create`].
    pub fn open_or_create(path: impl AsRef<Path>) -> Result<Self, CoreError> {
        let path = path.as_ref();
        // `create` is tried first, so that an existing file is never
        // opened for writing before its log has been walked.
        match Self::create(path) {
            Ok(journal) => Ok(journal),
            Err(CoreError::Io(err)) if err.kind() == io::ErrorKind::AlreadyExists => {
                Self::open(path)
            }
            Err(err) => Err(err),
        }
    }

    /// Appends one change and commits it. The change is durable when this
    /// returns.
    ///
    /// The caller decides what a record means for an album it does not
    /// hold, or an original that is in no pack: neither is an error here.
    ///
    /// # Errors
    ///
    /// [`CoreError::Format`] if the record does not follow the rules
    /// (nothing is written then), or [`CoreError::Io`], which poisons the
    /// writer.
    pub fn apply(&mut self, record: &UserRecord) -> Result<Commit, CoreError> {
        self.writer.add_user_record(record)?;
        self.writer.commit()
    }

    /// Why commits in this journal are less durable than the format
    /// promises, if a flush on its volume was refused and a plain `fsync`
    /// was used. Must be shown to the user as a warning, such as "reduced
    /// durability on this volume". Never a silent downgrade.
    #[must_use]
    pub fn reduced_durability(&self) -> Option<&io::Error> {
        self.writer.reduced_durability()
    }

    /// Where the bytes of a torn tail were saved when this journal was
    /// opened, if any were removed: a change that was interrupted. Must be
    /// told to the user.
    #[must_use]
    pub fn rescued_tail(&self) -> Option<&Path> {
        self.writer.rescued_tail()
    }
}

/// Copies a journal to `to`, never overwriting, and flushes the copy before
/// returning its size in bytes. This is what "back the journal up" means:
/// the one file Albumen cannot rebuild, in a second place.
///
/// # Errors
///
/// [`CoreError::Io`], including when `to` exists.
pub fn copy_journal(from: impl AsRef<Path>, to: impl AsRef<Path>) -> Result<u64, CoreError> {
    let to = to.as_ref();
    let mut source = File::open(from.as_ref())?;
    let mut target = OpenOptions::new().write(true).create_new(true).open(to)?;
    let copied = io::copy(&mut source, &mut target)?;
    // No fallback to a plain flush here: a backup whose durability is in
    // doubt is not a backup, so a volume that refuses the full flush makes
    // this fail, and the user can copy the journal somewhere else.
    target.sync_all()?;
    crate::sync::sync_parent_dir(to)?;
    Ok(copied)
}

/// The journal's committed state as a human-readable text file, so that the
/// user's work can be read without Albumen.
///
/// Every kind of state is here: albums with their members, favorites, tags,
/// captions. Everything sorts by hash or album ID, so one state always
/// renders as the same text. Only committed records are described; records
/// of an interrupted change are not, so check [`JournalContents::damage`]
/// and [`JournalContents::pending`] before trusting the export as complete.
///
/// Backslashes, newlines and tabs in text are escaped, so one item is one
/// line and the file is stable however the text was typed.
#[must_use]
pub fn export_text(contents: &JournalContents) -> String {
    let state = &contents.state;
    let mut out = String::new();
    out.push_str("Albumen journal, readable export\n");
    out.push_str(&format!(
        "state: {} albums, {} favorites, {} originals tagged, {} captions; {} committed changes\n",
        state.albums.len(),
        state.favorites.len(),
        state.tags.len(),
        state.captions.len(),
        contents.commits
    ));
    out.push_str(
        "The journal holds the user's own work and cannot be rebuilt. \
         Back the journal up; this file only describes it.\n\
         Backslashes, newlines and tabs are escaped.\n",
    );
    if !state.albums.is_empty() {
        out.push_str("albums\n");
        for (id, name) in &state.albums {
            out.push_str(&format!("  {}: {}\n", id, escape_text(name)));
            for original in state.members.get(id).into_iter().flatten() {
                out.push_str(&format!("    {}\n", hex_line(original)));
            }
        }
    }
    if !state.favorites.is_empty() {
        out.push_str("favorites\n");
        for original in &state.favorites {
            out.push_str(&format!("  {}\n", hex_line(original)));
        }
    }
    if !state.tags.is_empty() {
        out.push_str("tags\n");
        for (original, tags) in &state.tags {
            let names: Vec<String> = tags.iter().map(|tag| escape_text(tag)).collect();
            out.push_str(&format!("  {}: {}\n", hex_line(original), names.join(", ")));
        }
    }
    if !state.captions.is_empty() {
        out.push_str("captions\n");
        for (original, text) in &state.captions {
            out.push_str(&format!(
                "  {}: {}\n",
                hex_line(original),
                escape_text(text)
            ));
        }
    }
    out
}

/// A hash as 64 lowercase hexadecimal characters.
fn hex_line(hash: &[u8; 32]) -> String {
    hash.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// Escapes a backslash, a newline, a carriage return and a tab, so that one
/// item of the export is one line.
fn escape_text(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for character in text.chars() {
        match character {
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            _ => out.push(character),
        }
    }
    out
}

/// What a journal holds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JournalContents {
    /// Every committed record, in log order.
    pub records: Vec<UserRecord>,
    /// How many commits were validated.
    pub commits: u64,
    /// Records of a change whose commit record was never validated, because
    /// the file ends inside it. Never part of `records`.
    pub pending: Vec<UserRecord>,
    /// Where the walk stopped, if the log is damaged before its end. `None`
    /// means the whole file was walked.
    pub damage: Option<albumen_format::FormatError>,
    /// The state the committed records add up to.
    pub state: UserState,
}

/// Reads a journal and returns what it holds.
///
/// The file must carry the journal flag: a pack of originals is refused.
/// Damage is not an error: it is reported in [`JournalContents::damage`],
/// and everything committed before it is intact in
/// [`JournalContents::records`].
///
/// # Errors
///
/// [`CoreError::NotWritable`] if the file is not a journal,
/// [`CoreError::Format`] for the file header, or [`CoreError::Io`].
pub fn read_journal(path: impl AsRef<Path>) -> Result<JournalContents, CoreError> {
    read_journal_from(crate::reader::PackReader::open(path)?)
}

/// [`read_journal`] from an open reader, positioned at the file's first
/// byte. The same walk, without touching the file system again.
///
/// # Errors
///
/// As [`read_journal`].
pub fn read_journal_from<R: std::io::Read + std::io::Seek>(
    mut inner: crate::reader::PackReader<R>,
) -> Result<JournalContents, CoreError> {
    if !inner.header().is_journal() {
        return Err(NotWritable::NotAJournal(inner.header().flags).into());
    }
    let replay = inner.read_to_end()?;
    Ok(JournalContents {
        state: UserState::from_records(&replay.user_records),
        records: replay.user_records,
        commits: replay.commits,
        pending: replay.pending_user_records,
        damage: replay.damage,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use albumen_format::Action;

    #[test]
    fn the_writer_under_the_journal_keeps_the_journal_rules() {
        let dir = tempfile_dir("writer-rules");
        let path = dir.0.join("journal.mva");
        let mut writer = Journal::create(&path).expect("create").writer;
        assert!(writer.is_journal());
        writer
            .add_user_record(&UserRecord::favorite([1; 32], true))
            .expect("record");
        // The count is zero: a journal's commit holds no entries.
        let commit = writer.commit().expect("commit");
        assert_eq!(commit.entries, 0);
        assert!(!commit.sealed);
        assert_eq!(
            writer.seal().unwrap_err().to_string(),
            CoreError::JournalIsNeverSealed.to_string()
        );
        // And a second record waits for the first one's commit.
        writer
            .add_user_record(&UserRecord::favorite([2; 32], true))
            .expect("record");
        assert!(matches!(
            writer.add_user_record(&UserRecord::favorite([3; 32], true)),
            Err(CoreError::RecordPendingCommit)
        ));
        writer.commit().expect("commit");
        assert_eq!(read_journal(&path).expect("read").commits, 2);
    }

    #[test]
    fn a_journal_writer_adds_no_originals() {
        let dir = tempfile_dir("no-originals");
        let path = dir.0.join("journal.mva");
        let mut writer = Journal::create(&path).expect("create").writer;
        assert!(matches!(
            writer.add_block(albumen_format::CodecId::Stored, &[], b"a photo"),
            Err(CoreError::JournalHoldsNoOriginals)
        ));
        assert_eq!(std::fs::metadata(&path).expect("metadata").len(), 32);
    }

    #[test]
    fn a_state_ignores_a_record_that_cannot_exist() {
        // `decode` and the constructors never build a record whose subject
        // does not go with its kind; applying one changes nothing.
        let mut state = UserState::default();
        state.apply(&UserRecord {
            kind: Kind::Favorite,
            action: Action::Set,
            subject: Subject::Tag {
                original: [9; 32],
                text: "nowhere".into(),
            },
        });
        assert!(state.is_empty());
    }

    /// A fresh folder under the system temp dir, removed when dropped.
    fn tempfile_dir(tag: &str) -> TempDir {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("clock after the epoch")
            .as_nanos();
        let path = std::env::temp_dir()
            .join("albumen-journal-unit-tests")
            .join(format!("{}-{}-{nanos}", std::process::id(), tag));
        std::fs::create_dir_all(&path).expect("create temp dir");
        TempDir(path)
    }

    struct TempDir(std::path::PathBuf);

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
}

#[cfg(test)]
mod export_tests {
    use super::*;

    fn hash(byte: u8) -> [u8; 32] {
        [byte; 32]
    }

    fn contents(state: &UserState, commits: u64) -> JournalContents {
        JournalContents {
            records: state.to_records(),
            commits,
            pending: Vec::new(),
            damage: None,
            state: state.clone(),
        }
    }

    #[test]
    fn the_text_holds_every_kind_of_state_in_a_stable_order() {
        let mut state = UserState::default();
        state.apply(&UserRecord::album(1, "Trip 2019").expect("album"));
        state.apply(&UserRecord::album(2, "Family").expect("album"));
        state.apply(&UserRecord::album_member(1, hash(0x01), true).expect("member"));
        state.apply(&UserRecord::album_member(1, hash(0x02), true).expect("member"));
        state.apply(&UserRecord::favorite(hash(0x03), true));
        state.apply(&UserRecord::tag(hash(0x01), "Paris").expect("tag"));
        state.apply(&UserRecord::tag(hash(0x01), "paris").expect("tag"));
        state.apply(&UserRecord::caption(hash(0x02), "sunset over the bay").expect("caption"));
        let text = export_text(&contents(&state, 8));

        assert!(
            text.starts_with("Albumen journal, readable export\n"),
            "{text}"
        );
        assert!(
            text.contains("state: 2 albums, 1 favorites, 1 originals tagged, 1 captions; 8 committed changes\n"),
            "{text}"
        );
        // Albums first, by ID, with their members beneath.
        let albums = text.split("albums\n").nth(1).expect("albums section");
        let expected_albums = format!(
            "  1: Trip 2019\n    {}\n    {}\n  2: Family\n",
            hex_line(&hash(0x01)),
            hex_line(&hash(0x02))
        );
        assert!(albums.starts_with(&expected_albums), "{text}");
        assert!(text.contains(&format!("favorites\n  {}\n", hex_line(&hash(0x03)))));
        assert!(
            text.contains(&format!(
                "tags\n  {}: Paris, paris\n",
                hex_line(&hash(0x01))
            )),
            "{text}"
        );
        assert!(text.contains(&format!(
            "captions\n  {}: sunset over the bay\n",
            hex_line(&hash(0x02))
        )));
        // Rendered twice, byte for byte the same.
        assert_eq!(export_text(&contents(&state, 8)), text);
    }

    #[test]
    fn an_empty_state_renders_only_the_summary() {
        let text = export_text(&contents(&UserState::default(), 0));
        assert_eq!(
            text,
            "Albumen journal, readable export\n\
             state: 0 albums, 0 favorites, 0 originals tagged, 0 captions; 0 committed changes\n\
             The journal holds the user's own work and cannot be rebuilt. Back the journal up; this file only describes it.\n\
             Backslashes, newlines and tabs are escaped.\n"
        );
    }

    #[test]
    fn text_with_newlines_tabs_and_backslashes_is_escaped_one_item_per_line() {
        let mut state = UserState::default();
        state
            .apply(&UserRecord::tag(hash(0x01), "line one\nline two\ttabbed\\slash").expect("tag"));
        state.apply(&UserRecord::album(1, "a\nb").expect("album"));
        let text = export_text(&contents(&state, 2));

        assert!(
            text.contains(&format!(
                "tags\n  {}: line one\\nline two\\ttabbed\\\\slash\n",
                hex_line(&hash(0x01))
            )),
            "{text}"
        );
        // The album line stays one line although the name held a newline.
        let albums = text.split("albums\n").nth(1).expect("albums section");
        assert_eq!(
            albums.lines().next().expect("album line"),
            "  1: a\\nb",
            "{text}"
        );
        // Whatever the escaping hid, the raw text is never in the file.
        assert!(!text.contains("line one\nline two"));
    }
}
