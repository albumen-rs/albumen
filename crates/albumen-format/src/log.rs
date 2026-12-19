//! Replaying a pack's log, purely in memory.
//!
//! This is the read procedure of `spec/SPEC.md` section 10, without file I/O
//! and without the recovery scan. Given the whole of a pack, it returns the
//! committed entries, the entries of an interrupted commit, and, if the log
//! is damaged, where the walk stopped. File access, the recovery scan, and
//! the `--ignore-critical` override belong to `albumen-core`.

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
use crate::{Block, CommitRecord, Entry, ItemType};

/// The result of replaying a pack.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Replay {
    /// The pack's file header.
    pub header: FileHeader,
    /// Every committed entry, in log order.
    pub entries: Vec<Entry>,
    /// How many commits were validated.
    pub commits: u64,
    /// Whether the last validated commit sealed the pack.
    pub sealed: bool,
    /// Entries of a commit whose commit record was never validated, because
    /// the file ends inside that commit. Never part of `entries`.
    pub pending: Vec<Entry>,
    /// Where the walk stopped, if the log is damaged before its end. `None`
    /// means the whole file was walked.
    pub damage: Option<FormatError>,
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
    let header = FileHeader::decode(bytes)?;
    if !header.is_readable() {
        return Err(FormatError::ReaderAffectingFlags(header.flags));
    }

    let mut result = Replay {
        header,
        entries: Vec::new(),
        commits: 0,
        sealed: false,
        pending: Vec::new(),
        damage: None,
    };
    let mut commit_hasher = Hasher::new();
    let mut pending: Vec<(u64, Entry)> = Vec::new();
    let mut pending_bytes = 0usize;
    let mut block_codecs: HashMap<u64, crate::CodecId> = HashMap::new();

    let mut pos = u64::try_from(FILE_HEADER_SIZE).expect("fits");
    let len = bytes.len();

    while pos < len as u64 {
        let start = pos as usize;

        let failure = walk_one(
            &bytes[start..],
            pos,
            &mut result,
            &mut commit_hasher,
            &mut pending,
            &mut pending_bytes,
            &mut block_codecs,
        );
        let advanced = match failure {
            Ok(frame_len) => frame_len,
            Err(err) => {
                result.damage = Some(err);
                break;
            }
        };
        pos += advanced;
    }

    result.pending = pending.into_iter().map(|(_, entry)| entry).collect();
    Ok(result)
}

/// Validates the frame at `offset`, feeds it to the state, and returns its
/// length so the caller can step to the next frame.
#[allow(clippy::too_many_arguments)]
fn walk_one(
    bytes: &[u8],
    offset: u64,
    result: &mut Replay,
    commit_hasher: &mut Hasher,
    pending: &mut Vec<(u64, Entry)>,
    pending_bytes: &mut usize,
    block_codecs: &mut HashMap<u64, crate::CodecId>,
) -> Result<u64, FormatError> {
    if result.sealed {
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
    let frame_header = FrameHeader::decode(bytes, offset)?;
    frame_header.check_type_and_length()?;

    let payload_len = frame_header.payload_len as usize;
    let frame_len = FRAME_HEADER_SIZE + payload_len + 32;
    if bytes.len() < frame_len {
        return Err(FormatError::TruncatedFrame {
            offset,
            needed: frame_len as u64,
            available: bytes.len() as u64,
        });
    }
    let frame = &bytes[..frame_len];
    let payload = &frame[FRAME_HEADER_SIZE..FRAME_HEADER_SIZE + payload_len];
    let checksum: [u8; 32] = frame[FRAME_HEADER_SIZE + payload_len..]
        .try_into()
        .expect("32 bytes");
    if checksum != payload_checksum(payload) {
        return Err(FormatError::BadPayloadChecksum { offset });
    }

    match classify(frame_header.item_type) {
        TypeClass::Known(ItemType::Block) => {
            let block = Block::decode(payload).map_err(|err| FormatError::InvalidBlock {
                offset,
                reason: match err {
                    FormatError::UnknownCodec(_) => "codec ID is not in the registry",
                    FormatError::CodecParamsTooLong(_) => "codec params are longer than 255 bytes",
                    _ => "payload is shorter than the codec ID and params length",
                },
            })?;
            block_codecs.insert(offset, block.codec);
        }
        TypeClass::Known(ItemType::Entry) => {
            let entry = Entry::decode_at(payload, offset)?;
            match block_codecs.get(&entry.block_offset) {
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
            *pending_bytes += payload_len;
            if *pending_bytes > MAX_PENDING_ENTRIES_BYTES {
                return Err(FormatError::PendingLimit { offset });
            }
            pending.push((offset, entry));
        }
        TypeClass::Known(ItemType::CommitRecord) => {
            let record = CommitRecord::decode_at(payload, offset)?;
            check_commit(&record, pending, commit_hasher, result.commits + 1, offset)?;
            result.commits += 1;
            result.sealed = record.flags & COMMIT_FLAG_SEALED != 0;
            result
                .entries
                .extend(pending.drain(..).map(|(_, entry)| entry));
            *pending_bytes = 0;
            if result.entries.len() > MAX_COMMITTED_ENTRIES {
                return Err(FormatError::TooManyEntries);
            }
        }
        TypeClass::Ancillary => {}
        TypeClass::Critical | TypeClass::Invalid => {
            unreachable!("check_type_and_length rejects critical and invalid types")
        }
    }

    // Every walked frame feeds the commit checksum, skipped frames included,
    // so a reader that knows a type and one that does not agree. A commit
    // record's own frame is never part of it: its checksum covers only what
    // precedes it. Validating the record starts the next commit's checksum.
    if frame_header.item_type == ItemType::CommitRecord.to_u8() {
        *commit_hasher = Hasher::new();
    } else {
        commit_hasher.update(frame);
    }

    Ok(frame_len as u64)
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
    let first_ok = count == 0 || record.first_entry_offset == pending[0].0;
    if sequence_ok && count_ok && checksum_ok && first_ok {
        Ok(())
    } else {
        Err(FormatError::CommitMismatch { offset })
    }
}
