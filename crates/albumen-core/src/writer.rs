//! Writing a pack with the two-barrier commit.
//!
//! A commit is blocks, then entries, then a commit record, with a flush
//! before the record and a flush after it. See `sync.rs` for what a flush
//! is on each platform, and ADR 0002 for why one flush is not enough.

use std::collections::HashSet;
use std::fs::{File, OpenOptions};
use std::io::{self, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use albumen_format::constants::{
    MAX_BLOCK_PAYLOAD_LEN, MAX_CODEC_PARAMS_LEN, MAX_COMMITTED_ENTRIES,
};
use albumen_format::{
    encode_frame, encode_frame_header, CodecId, CommitRecord, Entry, FileHeader, FormatError,
    ItemType, UserRecord, COMMIT_FLAG_SEALED, FRAME_OVERHEAD,
};

use crate::sync::{durable_sync, sync_parent_dir, Durability};
use crate::{reader::PackReader, CoreError, NotWritable};

/// How much of a block is written at a time.
const CHUNK_LEN: usize = 64 * 1024;

/// What a successful commit did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Commit {
    /// The commit's sequence number.
    pub sequence: u64,
    /// File offset of the commit record frame.
    pub offset: u64,
    /// Entries this commit made durable.
    pub entries: u32,
    /// Whether this commit sealed the pack.
    pub sealed: bool,
}

/// A writer positioned at the end of a pack's committed log.
///
/// After any failed write the writer is **poisoned**: every later call
/// fails, and the writer must be dropped. The file may then end in frames
/// that were never committed. The next [`PackWriter::open`] removes them.
pub struct PackWriter {
    file: io::BufWriter<File>,
    /// Where the next frame will be written.
    offset: u64,
    commit_hasher: blake3::Hasher,
    pending_first: Option<u64>,
    pending_count: usize,
    /// Payload bytes of those pending entries. The walk refuses a commit
    /// that holds more than `MAX_PENDING_ENTRIES_BYTES` of them.
    pending_bytes: usize,
    sequence: u64,
    committed_entries: usize,
    /// Every block a new entry may point at.
    known_blocks: HashSet<u64>,
    sealed: bool,
    poisoned: bool,
    /// Set when a flush on this volume had to fall back from the full flush
    /// to a plain `fsync`. The error is the one the full flush returned.
    reduced_durability: Option<io::Error>,
    /// Set when this open removed a torn tail: where the removed bytes
    /// were saved.
    rescued_tail: Option<PathBuf>,
    /// Whether the file is the journal. A journal holds only user data,
    /// and a pack holds none.
    journal: bool,
    /// A user-data record has been written and is not committed yet.
    pending_user: bool,
}

impl PackWriter {
    /// Creates a new, empty pack.
    ///
    /// Fails if the file exists. Flushes the file and then its directory, so
    /// that the new file's name is durable.
    ///
    /// # Errors
    ///
    /// [`CoreError::Io`].
    pub fn create(path: impl AsRef<Path>) -> Result<Self, CoreError> {
        Self::create_with_header(path, FileHeader::new())
    }

    /// [`PackWriter::create`], with a header the caller chooses. Only the
    /// journal uses another one.
    pub(crate) fn create_with_header(
        path: impl AsRef<Path>,
        header: FileHeader,
    ) -> Result<Self, CoreError> {
        let file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(path.as_ref())?;
        let journal = header.is_journal();
        let mut writer = Self {
            file: io::BufWriter::new(file),
            offset: 0,
            commit_hasher: blake3::Hasher::new(),
            pending_first: None,
            pending_count: 0,
            pending_bytes: 0,
            sequence: 0,
            committed_entries: 0,
            known_blocks: HashSet::new(),
            sealed: false,
            poisoned: false,
            reduced_durability: None,
            rescued_tail: None,
            journal,
            pending_user: false,
        };
        let header = header.encode();
        writer.write(&header)?;
        writer.sync(path.as_ref())?;
        writer.offset = header.len() as u64;
        Ok(writer)
    }

    /// Opens an existing pack for appending.
    ///
    /// Walks the whole log first, and refuses a pack that is sealed, that is
    /// the journal, or that sets a header flag.
    ///
    /// # Torn tails
    ///
    /// If the log ends in frames that no commit record covers, they are
    /// removed before anything is appended, and only under these rules:
    ///
    /// 1. **Only a torn tail is removed.** If the walk found damage, the
    ///    bytes after it are searched for an intact frame. If there is one,
    ///    committed data may follow the damage, so the pack is refused with
    ///    [`NotWritable::NeedsRecovery`] and the file is not touched.
    /// 2. **The removed bytes are saved first**, to `<pack>.torn-<offset>`
    ///    beside the pack, flushed to disk. The blocks of an interrupted
    ///    import are sometimes the only copy of a photo.
    /// 3. **The cut is flushed before anything is appended.**
    ///
    /// Nothing that a commit ever covered is removed.
    ///
    /// # Errors
    ///
    /// [`CoreError::NotWritable`], [`CoreError::Format`] for the file
    /// header, or [`CoreError::Io`].
    pub fn open(path: impl AsRef<Path>) -> Result<Self, CoreError> {
        Self::open_where(path, |replay| {
            if replay.header.is_journal() {
                return Err(NotWritable::Journal(replay.header.flags).into());
            }
            if !replay.header.is_writable() {
                return Err(NotWritable::ReadOnlyFlags(replay.header.flags).into());
            }
            if replay.sealed {
                return Err(NotWritable::Sealed.into());
            }
            Ok(())
        })
    }

    /// [`PackWriter::open`] for the journal: the file must carry the journal
    /// flag, whatever else its header says, and is never sealed. Only
    /// [`PackWriter::add_user_record`] may be written to the result. The
    /// torn-tail rules are the pack's, unchanged: a change that was
    /// interrupted is not committed, and its frame is saved before it is cut.
    pub(crate) fn open_journal(path: impl AsRef<Path>) -> Result<Self, CoreError> {
        Self::open_where(path, |replay| {
            if replay.header.is_journal() {
                Ok(())
            } else {
                Err(NotWritable::NotAJournal(replay.header.flags).into())
            }
        })
    }

    /// Opens a file for appending once `check` has accepted the walk of it.
    fn open_where(
        path: impl AsRef<Path>,
        check: impl FnOnce(&albumen_format::Replay) -> Result<(), CoreError>,
    ) -> Result<Self, CoreError> {
        let path = path.as_ref();
        let mut file = OpenOptions::new().read(true).write(true).open(path)?;
        let replay = PackReader::new(&mut file)?.read_to_end()?;
        check(&replay)?;

        let committed_end = replay.committed_end;
        let file_len = file.metadata()?.len();
        let has_tail = file_len > committed_end;
        let torn_tail = if has_tail {
            match replay.damage {
                None => true,
                Some(damage) => {
                    // Damage inside the tail. Remove the tail only if
                    // nothing intact follows the damage: intact frames
                    // there may be committed data.
                    let from = damage.offset().ok_or(NotWritable::Damaged(damage))?;
                    // The first reader left the file at its end. Rewind
                    // before reading its header again.
                    file.rewind()?;
                    match PackReader::new(&mut file)?.first_valid_frame_after(from)? {
                        Some(next_valid) => {
                            return Err(NotWritable::NeedsRecovery { damage, next_valid }.into());
                        }
                        None => true,
                    }
                }
            }
        } else {
            false
        };

        let (rescued_tail, reduced) = if torn_tail {
            let (sidecar, reduced) = rescue_tail(&mut file, path, committed_end, file_len)?;
            (Some(sidecar), reduced)
        } else {
            (None, None)
        };
        // Copying the tail out moved the file's position. Nothing may be
        // appended anywhere but at the end of the last validated commit.
        file.seek(SeekFrom::Start(committed_end))?;

        let known_blocks = replay
            .entries
            .iter()
            .map(|entry| entry.block_offset)
            .collect();
        Ok(Self {
            file: io::BufWriter::new(file),
            offset: committed_end,
            commit_hasher: blake3::Hasher::new(),
            pending_first: None,
            pending_count: 0,
            pending_bytes: 0,
            sequence: replay.commits,
            committed_entries: replay.entries.len(),
            known_blocks,
            sealed: false,
            poisoned: false,
            reduced_durability: reduced,
            rescued_tail,
            journal: replay.header.is_journal(),
            pending_user: false,
        })
    }

    /// Whether this writer is writing the journal.
    #[must_use]
    pub const fn is_journal(&self) -> bool {
        self.journal
    }

    /// How many entries are committed in this pack.
    #[must_use]
    pub fn committed_entries(&self) -> usize {
        self.committed_entries
    }

    /// How many entries have been added since the last commit. They are not
    /// durable until the next [`Self::commit`].
    #[must_use]
    pub fn pending_entries(&self) -> usize {
        self.pending_count
    }

    /// Payload bytes of the entries added since the last commit.
    ///
    /// A commit may hold at most [`albumen_format::MAX_PENDING_ENTRIES_BYTES`]
    /// of them: the walk treats a commit with more as damage. A caller that
    /// adds many entries must [`Self::commit`] before that can happen.
    #[must_use]
    pub fn pending_entry_bytes(&self) -> usize {
        self.pending_bytes
    }

    /// The file offset where the next frame will be written.
    #[must_use]
    pub fn offset(&self) -> u64 {
        self.offset
    }

    /// Why commits in this pack are less durable than the format promises,
    /// if a flush on its volume was refused and a plain `fsync` was used.
    ///
    /// A caller **must** show this to the user as a warning, such as
    /// "reduced durability on this volume": the pack is then only as durable
    /// as plain `fsync` makes it. It is never a silent downgrade. The value
    /// is the error the full flush returned, the first time it happened.
    ///
    /// TODO: surface this in the CLI and in `report` when they are
    /// implemented.
    #[must_use]
    pub fn reduced_durability(&self) -> Option<&io::Error> {
        self.reduced_durability.as_ref()
    }

    /// Where the bytes of a torn tail were saved when this pack was opened,
    /// if any were removed.
    ///
    /// A caller **must** tell the user: the file holds the blocks and entries
    /// of a commit that was interrupted, which may be the only copy of
    /// photos from an import that did not finish.
    #[must_use]
    pub fn rescued_tail(&self) -> Option<&Path> {
        self.rescued_tail.as_deref()
    }

    /// Adds a block holding one original, encoded by `codec`, and returns
    /// the block's frame offset for an entry to name.
    ///
    /// The block is not durable until the next [`Self::commit`]. Its data is
    /// streamed to the file and never held whole in memory.
    ///
    /// # Errors
    ///
    /// [`CoreError::Format`] if the params or the payload are too large;
    /// nothing is written then. [`CoreError::WriterPoisoned`] after an
    /// earlier failure. [`CoreError::Io`], which poisons the writer.
    pub fn add_block(
        &mut self,
        codec: CodecId,
        params: &[u8],
        data: &[u8],
    ) -> Result<u64, CoreError> {
        self.check()?;
        if self.journal {
            return Err(CoreError::JournalHoldsNoOriginals);
        }
        if params.len() > MAX_CODEC_PARAMS_LEN {
            return Err(FormatError::CodecParamsTooLong(params.len()).into());
        }
        let prefix_len = 2 + params.len();
        let payload_len = prefix_len
            .checked_add(data.len())
            .filter(|len| *len as u64 <= u64::from(MAX_BLOCK_PAYLOAD_LEN))
            .ok_or(FormatError::InvalidBlock {
                offset: self.offset,
                reason: "payload is larger than a block may hold",
            })?;

        let offset = self.offset;
        let item_type = ItemType::Block.to_u8();
        let mut prefix = Vec::with_capacity(prefix_len);
        prefix.push(codec.to_u8());
        prefix.push(params.len() as u8);
        prefix.extend_from_slice(params);

        let mut payload_hasher = blake3::Hasher::new();
        let written = (|| -> io::Result<()> {
            let header = encode_frame_header(
                item_type,
                0,
                offset,
                u32::try_from(payload_len).expect("checked against the block cap"),
            );
            self.file.write_all(&header)?;
            self.commit_hasher.update(&header);
            self.file.write_all(&prefix)?;
            self.commit_hasher.update(&prefix);
            payload_hasher.update(&prefix);
            for chunk in data.chunks(CHUNK_LEN) {
                self.file.write_all(chunk)?;
                self.commit_hasher.update(chunk);
                payload_hasher.update(chunk);
            }
            let checksum = *payload_hasher.finalize().as_bytes();
            self.file.write_all(&checksum)?;
            self.commit_hasher.update(&checksum);
            Ok(())
        })();
        if let Err(err) = written {
            self.poisoned = true;
            return Err(err.into());
        }
        self.offset += (FRAME_OVERHEAD + payload_len) as u64;
        self.known_blocks.insert(offset);
        Ok(offset)
    }

    /// Adds an entry naming a block added with [`Self::add_block`] in this
    /// session. Several entries may name the same block: that is a
    /// duplicate.
    ///
    /// # Errors
    ///
    /// [`CoreError::EntryWithoutBlock`] if the entry names a block this
    /// writer does not know, [`CoreError::TooManyEntries`] if the commit
    /// would push the pack past its entry cap, [`CoreError::Format`] if the
    /// entry is not valid. Nothing is written in any of those cases.
    pub fn add_entry(&mut self, entry: &Entry) -> Result<u64, CoreError> {
        self.check()?;
        if self.journal {
            return Err(CoreError::JournalHoldsNoOriginals);
        }
        if !self.known_blocks.contains(&entry.block_offset) {
            return Err(CoreError::EntryWithoutBlock {
                block_offset: entry.block_offset,
            });
        }
        if self.committed_entries + self.pending_count >= MAX_COMMITTED_ENTRIES {
            return Err(CoreError::TooManyEntries);
        }
        let payload = entry.encode()?;
        self.pending_bytes += payload.len();
        let offset = self.offset;
        let frame = encode_frame(ItemType::Entry.to_u8(), 0, offset, &payload);
        if let Err(err) = self.file.write_all(&frame) {
            self.poisoned = true;
            return Err(err.into());
        }
        self.commit_hasher.update(&frame);
        self.pending_first.get_or_insert(offset);
        self.pending_count += 1;
        self.offset += frame.len() as u64;
        Ok(offset)
    }

    /// Adds one user-data record to the journal, to be made durable by the
    /// next [`Self::commit`]. Nothing else may be pending.
    ///
    /// # Errors
    ///
    /// [`CoreError::JournalHoldsNoOriginals`] on a file that is not the
    /// journal, [`CoreError::Format`] if the record does not follow the
    /// rules, or [`CoreError::WriterPoisoned`] after an earlier failure.
    pub(crate) fn add_user_record(&mut self, record: &UserRecord) -> Result<u64, CoreError> {
        self.check()?;
        if !self.journal {
            return Err(CoreError::PackHoldsNoUserData);
        }
        // A commit record's entry count does not count it, and a second
        // record waits for the first one's commit.
        if self.pending_user {
            return Err(CoreError::RecordPendingCommit);
        }
        let payload = record.encode()?;
        let offset = self.offset;
        let frame = encode_frame(ItemType::UserData.to_u8(), 0, offset, &payload);
        if let Err(err) = self.file.write_all(&frame) {
            self.poisoned = true;
            return Err(err.into());
        }
        self.commit_hasher.update(&frame);
        self.pending_user = true;
        self.offset += frame.len() as u64;
        Ok(offset)
    }

    /// Makes everything added since the last commit durable.
    ///
    /// # Errors
    ///
    /// [`CoreError::Io`], which poisons the writer.
    pub fn commit(&mut self) -> Result<Commit, CoreError> {
        self.finish_commit(false)
    }

    /// Commits, and seals the pack. Nothing may be appended afterwards.
    ///
    /// # Errors
    ///
    /// As [`Self::commit`].
    pub fn seal(&mut self) -> Result<Commit, CoreError> {
        if self.journal {
            return Err(CoreError::JournalIsNeverSealed);
        }
        self.finish_commit(true)
    }

    fn finish_commit(&mut self, sealed: bool) -> Result<Commit, CoreError> {
        self.check()?;
        // Barrier 1: every block and entry is durable before the commit
        // record exists.
        if let Err(err) = self.sync_current() {
            self.poisoned = true;
            return Err(err.into());
        }
        let offset = self.offset;
        let record = CommitRecord {
            sequence: self.sequence + 1,
            first_entry_offset: self.pending_first.unwrap_or(0),
            entry_count: u32::try_from(self.pending_count).expect("bounded by the entry cap"),
            flags: if sealed { COMMIT_FLAG_SEALED } else { 0 },
            commit_checksum: *self.commit_hasher.finalize().as_bytes(),
        };
        let frame = encode_frame(ItemType::CommitRecord.to_u8(), 0, offset, &record.encode());
        if let Err(err) = self.file.write_all(&frame) {
            self.poisoned = true;
            return Err(err.into());
        }
        // Barrier 2: the commit record itself.
        if let Err(err) = self.sync_current() {
            self.poisoned = true;
            return Err(err.into());
        }
        let commit = Commit {
            sequence: record.sequence,
            offset,
            entries: record.entry_count,
            sealed,
        };
        self.sequence = record.sequence;
        self.committed_entries += self.pending_count;
        self.pending_count = 0;
        self.pending_bytes = 0;
        self.pending_first = None;
        self.commit_hasher = blake3::Hasher::new();
        self.pending_user = false;
        self.sealed = sealed;
        self.offset += frame.len() as u64;
        Ok(commit)
    }

    fn check(&self) -> Result<(), CoreError> {
        if self.poisoned {
            Err(CoreError::WriterPoisoned)
        } else {
            Ok(())
        }
    }

    fn write(&mut self, bytes: &[u8]) -> Result<(), CoreError> {
        if let Err(err) = self.file.write_all(bytes) {
            self.poisoned = true;
            return Err(err.into());
        }
        Ok(())
    }

    /// Empties the buffer into the file and flushes the file to durable
    /// storage. A flush that had to fall back is remembered, not reported as
    /// a failure: see [`PackWriter::reduced_durability`].
    fn sync_current(&mut self) -> io::Result<()> {
        self.file.flush()?;
        match durable_sync(self.file.get_ref())? {
            Durability::Full => {}
            Durability::Reduced { cause } => self.note_reduced(cause),
        }
        Ok(())
    }

    /// [`sync_current`], then the containing directory.
    fn sync(&mut self, path: &Path) -> Result<(), CoreError> {
        if let Err(err) = self.sync_current() {
            self.poisoned = true;
            return Err(err.into());
        }
        match sync_parent_dir(path) {
            Ok(Durability::Full) => {}
            Ok(Durability::Reduced { cause }) => self.note_reduced(cause),
            Err(err) => {
                self.poisoned = true;
                return Err(err.into());
            }
        }
        Ok(())
    }

    fn note_reduced(&mut self, cause: io::Error) {
        self.reduced_durability.get_or_insert(cause);
    }
}

/// Saves the bytes of a torn tail, then cuts the file back to `cut`.
///
/// The tail, from `cut` to the end of the file, is copied to
/// `<path>.torn-<cut>` and flushed, and the directory is flushed, **before**
/// the file is cut. If the copy fails, the file is left exactly as it was.
/// The cut itself is flushed before this returns, so nothing is appended
/// until it is durable. A flush that had to fall back is returned, not
/// hidden.
fn rescue_tail(
    file: &mut File,
    path: &Path,
    cut: u64,
    file_len: u64,
) -> Result<(PathBuf, Option<io::Error>), CoreError> {
    let tail_len = file_len - cut;
    let mut name = path
        .file_name()
        .ok_or_else(|| CoreError::Io(io::Error::other("the pack path has no file name")))?
        .to_os_string();
    name.push(format!(".torn-{cut}"));
    let sidecar = path.with_file_name(name);

    // Never overwrite an earlier rescue.
    let target = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&sidecar)?;
    let mut target = io::BufWriter::new(target);
    file.seek(SeekFrom::Start(cut))?;
    let copied = io::copy(file, &mut target)?;
    if copied != tail_len {
        return Err(CoreError::Io(io::Error::other(format!(
            "copied {copied} bytes of the torn tail, expected {tail_len}"
        ))));
    }
    target.flush()?;
    durable_sync(target.get_ref())?;
    sync_parent_dir(&sidecar)?;

    // Only now, with the tail safe on disk, is the file cut.
    file.set_len(cut)?;
    let reduced = match durable_sync(file)? {
        Durability::Full => None,
        Durability::Reduced { cause } => Some(cause),
    };
    Ok((sidecar, reduced))
}
