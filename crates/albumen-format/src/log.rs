//! Walking a pack's log.
//!
//! This is the read procedure of `spec/SPEC.md` section 10, without file I/O
//! and without the recovery scan. Walking returns the committed entries, the
//! entries of an interrupted commit, and, if the log is damaged, where the
//! walk stopped. File access, the recovery scan, and the `--ignore-critical`
//! override belong to `albumen-core`.
//!
//! [`replay`] walks a pack held in memory. [`LogWalk`] is the same walk
//! driven one frame at a time, for a reader that streams from a file.

use std::collections::HashMap;

use blake3::Hasher;

use crate::commit::COMMIT_FLAG_SEALED;
use crate::constants::{
    classify, TypeClass, FILE_HEADER_SIZE, FRAME_HEADER_SIZE, MAX_COMMITTED_ENTRIES,
    MAX_PENDING_ENTRIES_BYTES,
};
use crate::error::FormatError;
use crate::file_header::FileHeader;
use crate::frame::{payload_checksum, FrameHeader};
use crate::{Block, CommitRecord, Entry, ItemType, UserRecord};

/// The result of replaying a pack.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Replay {
    /// The pack's file header.
    pub header: FileHeader,
    /// Every committed entry, in log order.
    pub entries: Vec<Entry>,
    /// Every committed user-data record of a journal, in log order. Always
    /// empty for a pack of originals.
    pub user_records: Vec<UserRecord>,
    /// How many commits were validated.
    pub commits: u64,
    /// Whether the last validated commit sealed the pack.
    pub sealed: bool,
    /// Entries of a commit whose commit record was never validated, because
    /// the file ends inside that commit. Never part of `entries`.
    pub pending: Vec<Entry>,
    /// User-data records of a commit whose commit record was never
    /// validated, because the file ends inside that commit: a change that
    /// was interrupted. Never part of `user_records`.
    pub pending_user_records: Vec<UserRecord>,
    /// Where the walk stopped, if the log is damaged before its end. `None`
    /// means the whole file was walked.
    pub damage: Option<FormatError>,
    /// The file offset just past the last validated commit record frame. 32
    /// when no commit has been validated. Everything after it is either an
    /// interrupted commit or damage.
    pub committed_end: u64,
}

impl Replay {
    /// The file offset where a recovery scan must start, if the log is
    /// damaged. `None` when the whole log was walked.
    #[must_use]
    pub const fn recovery_start(&self) -> Option<u64> {
        match self.damage {
            Some(err) => err.offset(),
            None => None,
        }
    }

    /// Whether the pack must be opened read-only because of a reader-safe
    /// flag.
    #[must_use]
    pub const fn is_read_only(&self) -> bool {
        !self.header.is_writable()
    }

    /// Whether the file is the user-data journal.
    #[must_use]
    pub const fn is_journal(&self) -> bool {
        self.header.is_journal()
    }
}

/// Validates the frame header at `offset` and returns the frame's whole
/// length: header, payload, and payload checksum.
///
/// The caller uses this to know how many bytes to read. It does not check
/// that the bytes exist: a caller that finds fewer must treat the frame as
/// truncated.
///
/// # Errors
///
/// Whatever [`FrameHeader::decode`] and
/// [`FrameHeader::check_type_and_length`] report.
pub fn frame_length(bytes: &[u8], offset: u64) -> Result<usize, FormatError> {
    let frame_header = FrameHeader::decode(bytes, offset)?;
    frame_header.check_type_and_length()?;
    Ok(FRAME_HEADER_SIZE + frame_header.payload_len as usize + 32)
}

/// Replays a pack held in memory.
///
/// # Errors
///
/// Only for the file header: too short, bad magic, wrong header size, an
/// unsupported version, or a reader-affecting flag. Damage inside the log is
/// not an error: it is reported in [`Replay::damage`], and everything
/// committed before it is intact in [`Replay::entries`].
pub fn replay(bytes: &[u8]) -> Result<Replay, FormatError> {
    let mut walk = LogWalk::new(bytes)?;
    let mut pos = FILE_HEADER_SIZE;
    while pos < bytes.len() {
        let offset = pos as u64;
        match walk.step(&bytes[pos..], offset) {
            Ok(frame_len) => pos += frame_len,
            Err(err) => return Ok(walk.finish_damaged(err)),
        }
    }
    Ok(walk.finish())
}

/// The state of walking a pack's log, one frame at a time.
///
/// [`replay`] is a loop over this. A reader that cannot hold a whole pack in
/// memory drives it directly: validate a frame header with [`frame_length`],
/// read exactly that many bytes, and hand them to [`LogWalk::step`].
pub struct LogWalk {
    header: FileHeader,
    entries: Vec<Entry>,
    user_records: Vec<UserRecord>,
    commits: u64,
    sealed: bool,
    committed_end: u64,
    pending: Vec<(u64, Entry)>,
    pending_bytes: usize,
    pending_user_records: Vec<UserRecord>,
    block_codecs: HashMap<u64, crate::CodecId>,
    commit_hasher: Hasher,
}

impl LogWalk {
    /// Starts a walk from a pack's first 32 bytes.
    ///
    /// The walk keeps the header's journal flag: a journal holds only
    /// user-data records, and only a journal holds them.
    ///
    /// # Errors
    ///
    /// For the file header, as [`replay`] does.
    pub fn new(bytes: &[u8]) -> Result<Self, FormatError> {
        let header = FileHeader::decode(bytes)?;
        if !header.is_readable() {
            return Err(FormatError::ReaderAffectingFlags(header.flags));
        }
        Ok(Self {
            header,
            entries: Vec::new(),
            user_records: Vec::new(),
            commits: 0,
            sealed: false,
            committed_end: FILE_HEADER_SIZE as u64,
            pending: Vec::new(),
            pending_bytes: 0,
            pending_user_records: Vec::new(),
            block_codecs: HashMap::new(),
            commit_hasher: Hasher::new(),
        })
    }

    /// The pack's file header.
    #[must_use]
    pub const fn header(&self) -> FileHeader {
        self.header
    }

    /// Whether the file being walked is the journal.
    #[must_use]
    pub const fn is_journal(&self) -> bool {
        self.header.is_journal()
    }

    /// How many commits have been validated so far.
    #[must_use]
    pub const fn commits(&self) -> u64 {
        self.commits
    }

    /// The file offset just past the last validated commit record frame.
    #[must_use]
    pub const fn committed_end(&self) -> u64 {
        self.committed_end
    }

    /// Validates the frame at `offset`, feeds it to the state, and returns
    /// its length so the caller can step to the next frame.
    ///
    /// `bytes` must start at `offset` and may hold more than this frame. It
    /// may hold less than the frame: that is reported as a truncated frame,
    /// which is how a caller signals the end of the file.
    ///
    /// # Errors
    ///
    /// Whatever is wrong with the frame. The walk must stop at the first
    /// error; everything committed before it is kept.
    pub fn step(&mut self, bytes: &[u8], offset: u64) -> Result<usize, FormatError> {
        if self.sealed {
            return Err(FormatError::FramesAfterSeal { offset });
        }
        if bytes.len() < FRAME_HEADER_SIZE {
            return Err(FormatError::TruncatedFrame {
                offset,
                needed: FRAME_HEADER_SIZE as u64,
                available: bytes.len() as u64,
            });
        }

        // Order matters: nothing is read or allocated on the strength of a
        // number until the header that holds it has been validated.
        let frame_len = frame_length(bytes, offset)?;
        if bytes.len() < frame_len {
            return Err(FormatError::TruncatedFrame {
                offset,
                needed: frame_len as u64,
                available: bytes.len() as u64,
            });
        }
        let frame = &bytes[..frame_len];
        let payload_len = frame_len - FRAME_HEADER_SIZE - 32;
        let payload = &frame[FRAME_HEADER_SIZE..FRAME_HEADER_SIZE + payload_len];
        let checksum: [u8; 32] = frame[FRAME_HEADER_SIZE + payload_len..]
            .try_into()
            .expect("32 bytes");
        if checksum != payload_checksum(payload) {
            return Err(FormatError::BadPayloadChecksum { offset });
        }
        let item_type = frame[4];

        self.ingest(item_type, offset, frame_len, payload)?;
        self.feed(item_type, frame);
        Ok(frame_len)
    }

    /// Feeds one validated frame to the walk's state, without the frame's
    /// checksum handling.
    ///
    /// [`Self::step`] calls this for you. Call it directly only when reading
    /// a frame's bytes in pieces: validate the header, stream the payload
    /// and its checksum and compare it, then call this and [`Self::feed`].
    ///
    /// For a block, `payload` needs to hold only the codec ID, the params
    /// length, and the params: at most 257 bytes. Its data is never looked
    /// at here.
    ///
    /// # Errors
    ///
    /// Whatever is wrong with the frame's contents.
    pub fn ingest(
        &mut self,
        item_type: u8,
        offset: u64,
        frame_len: usize,
        payload: &[u8],
    ) -> Result<(), FormatError> {
        match classify(item_type) {
            TypeClass::Known(ItemType::Block) => {
                self.refuse_pack_item_in_journal(item_type, offset)?;
                let block = Block::decode(payload).map_err(|err| FormatError::InvalidBlock {
                    offset,
                    reason: match err {
                        FormatError::UnknownCodec(_) => "codec ID is not in the registry",
                        FormatError::CodecParamsTooLong(_) => {
                            "codec params are longer than 255 bytes"
                        }
                        _ => "payload is shorter than the codec ID and params length",
                    },
                })?;
                self.block_codecs.insert(offset, block.codec);
            }
            TypeClass::Known(ItemType::Entry) => {
                self.refuse_pack_item_in_journal(item_type, offset)?;
                let entry = Entry::decode_at(payload, offset)?;
                match self.block_codecs.get(&entry.block_offset) {
                    Some(codec) if *codec == entry.codec => {}
                    Some(_) => {
                        return Err(FormatError::InvalidEntry {
                            offset,
                            reason: "codec differs from its block's",
                        });
                    }
                    None => {
                        return Err(FormatError::InvalidEntry {
                            offset,
                            reason: "block offset does not name a block written before it",
                        });
                    }
                }
                self.pending_bytes += payload.len();
                if self.pending_bytes > MAX_PENDING_ENTRIES_BYTES {
                    return Err(FormatError::PendingLimit { offset });
                }
                self.pending.push((offset, entry));
            }
            TypeClass::Known(ItemType::CommitRecord) => {
                let record = CommitRecord::decode_at(payload, offset)?;
                if self.is_journal() && record.flags & COMMIT_FLAG_SEALED != 0 {
                    // Section 13: the journal is never sealed.
                    return Err(FormatError::InvalidCommitRecord {
                        offset,
                        reason: "a journal is never sealed",
                    });
                }
                check_commit(
                    &record,
                    &self.pending,
                    &self.commit_hasher,
                    self.commits + 1,
                    offset,
                )?;
                self.commits += 1;
                self.sealed = record.flags & COMMIT_FLAG_SEALED != 0;
                self.entries
                    .extend(self.pending.drain(..).map(|(_, entry)| entry));
                self.pending_bytes = 0;
                self.user_records.append(&mut self.pending_user_records);
                self.committed_end = offset + frame_len as u64;
                if self.entries.len() > MAX_COMMITTED_ENTRIES {
                    return Err(FormatError::TooManyEntries);
                }
            }
            TypeClass::Known(ItemType::UserData) => {
                if !self.is_journal() {
                    return Err(FormatError::UserDataOutsideJournal { offset });
                }
                let record = UserRecord::decode_at(payload, offset)?;
                self.pending_user_records.push(record);
            }
            TypeClass::Ancillary => {}
            TypeClass::Critical | TypeClass::Invalid => {
                unreachable!("check_type_and_length rejects critical and invalid types")
            }
        }
        Ok(())
    }

    /// A journal holds only user data: a block or an entry in one is damage
    /// from that frame on.
    fn refuse_pack_item_in_journal(&self, item_type: u8, offset: u64) -> Result<(), FormatError> {
        if self.is_journal() {
            Err(FormatError::PackItemInJournal { offset, item_type })
        } else {
            Ok(())
        }
    }

    /// Feeds a frame's bytes to the commit checksum.
    ///
    /// May be called more than once for one frame, with its pieces in order.
    /// Every walked frame is fed, skipped frames included, so a reader that
    /// knows a type and one that does not agree. A commit record's own frame
    /// is never part of it: its checksum covers only what precedes it, and
    /// feeding one starts the next commit's checksum instead.
    pub fn feed(&mut self, item_type: u8, bytes: &[u8]) {
        if item_type == ItemType::CommitRecord.to_u8() {
            self.commit_hasher = Hasher::new();
        } else {
            self.commit_hasher.update(bytes);
        }
    }

    /// Ends the walk at the end of the file. Entries of a commit that was
    /// never committed are reported as pending.
    #[must_use]
    pub fn finish(self) -> Replay {
        self.finish_with(None)
    }

    /// Ends the walk at `err`, the first damaged frame. Everything committed
    /// before it is kept.
    #[must_use]
    pub fn finish_damaged(self, err: FormatError) -> Replay {
        self.finish_with(Some(err))
    }

    fn finish_with(mut self, damage: Option<FormatError>) -> Replay {
        Replay {
            header: self.header,
            pending: self.pending.drain(..).map(|(_, entry)| entry).collect(),
            entries: self.entries,
            user_records: self.user_records,
            pending_user_records: self.pending_user_records,
            commits: self.commits,
            sealed: self.sealed,
            committed_end: self.committed_end,
            damage,
        }
    }
}

/// Checks a commit record against the frames it claims to commit.
fn check_commit(
    record: &CommitRecord,
    pending: &[(u64, Entry)],
    commit_hasher: &Hasher,
    expected_sequence: u64,
    offset: u64,
) -> Result<(), FormatError> {
    let count = record.entry_count as usize;
    let sequence_ok = record.sequence == expected_sequence;
    let count_ok = count == pending.len();
    let checksum_ok = record.commit_checksum == *commit_hasher.finalize().as_bytes();
    // `pending.first` and not `pending[0]`: a record may claim entries when
    // none are pending. That is a mismatch, never a panic.
    let first_ok = count == 0
        || pending
            .first()
            .is_some_and(|first| first.0 == record.first_entry_offset);
    if sequence_ok && count_ok && checksum_ok && first_ok {
        Ok(())
    } else {
        Err(FormatError::CommitMismatch { offset })
    }
}
