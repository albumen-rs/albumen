//! Reading a pack from a file, one frame at a time.
//!
//! This is the read procedure of `spec/SPEC.md` section 10 with file access.
//! The rules live in `albumen_format::LogWalk`; this module reads frames in
//! pieces so that a block, however large, is never held in memory.

use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::Path;

use albumen_format::constants::MAX_CODEC_PARAMS_LEN;
use albumen_format::{
    classify, frame_length, Block, CommitRecord, Entry, FileHeader, FormatError, FrameHeader,
    ItemType, LogWalk, Replay, TypeClass, UserRecord, FILE_HEADER_SIZE, FRAME_HEADER_SIZE,
    FRAME_MAGIC,
};

use crate::CoreError;

/// How much of a streamed payload is read at a time.
const CHUNK_LEN: usize = 64 * 1024;

/// How much of a block payload the walk looks at: the codec ID, the params
/// length, and the params.
const BLOCK_HEAD_LEN: usize = 2 + MAX_CODEC_PARAMS_LEN;

/// One frame, as [`PackReader::next_item`] hands it out.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Item {
    /// A block. `block.data` is empty: the original's bytes were verified
    /// against the frame's checksum and not kept. Read them with
    /// [`PackReader::read_block`].
    Block {
        /// File offset of the frame.
        offset: u64,
        /// The block's codec and params.
        block: Block,
    },
    /// An entry.
    Entry {
        /// File offset of the frame.
        offset: u64,
        /// The entry.
        entry: Entry,
    },
    /// A commit record.
    CommitRecord {
        /// File offset of the frame.
        offset: u64,
        /// The record.
        record: CommitRecord,
    },
    /// A user-data record. Only a journal holds these.
    UserData {
        /// File offset of the frame.
        offset: u64,
        /// The record.
        record: UserRecord,
    },
    /// A frame of a type this version does not define, skipped by its
    /// length.
    Ancillary {
        /// File offset of the frame.
        offset: u64,
        /// The type byte.
        item_type: u8,
    },
}

/// One frame read on its own, by [`PackReader::frame_at`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Frame {
    /// File offset of the frame.
    pub offset: u64,
    /// The frame's validated header.
    pub header: FrameHeader,
    /// The frame's whole length.
    pub frame_len: usize,
    /// The payload. For a block, or a type this version does not define,
    /// only the first bytes are kept.
    pub payload: Vec<u8>,
    /// Whether `payload` holds only the head of the payload.
    pub payload_is_head_only: bool,
}

/// A reader over a pack.
pub struct PackReader<R> {
    inner: R,
    header: FileHeader,
    walk: Option<LogWalk>,
    /// Where the next frame starts.
    pos: u64,
    /// Set once the walk has ended, cleanly or at damage.
    result: Option<Replay>,
}

impl PackReader<File> {
    /// Opens a pack for reading.
    ///
    /// Reads only the file header; nothing else is read until asked for.
    ///
    /// # Errors
    ///
    /// [`CoreError::Io`] if the file cannot be opened, [`CoreError::Format`]
    /// if it is too short for a header or the header is not a pack's.
    pub fn open(path: impl AsRef<Path>) -> Result<Self, CoreError> {
        Self::new(File::open(path)?)
    }
}

impl<R: Read + Seek> PackReader<R> {
    /// Starts reading a pack from `inner`, which must be positioned at its
    /// first byte.
    ///
    /// # Errors
    ///
    /// As [`PackReader::open`].
    pub fn new(mut inner: R) -> Result<Self, CoreError> {
        let mut header = [0u8; FILE_HEADER_SIZE];
        let got = fill(&mut inner, &mut header)?;
        if got < FILE_HEADER_SIZE {
            return Err(FormatError::TooShort {
                needed: FILE_HEADER_SIZE,
                got,
            }
            .into());
        }
        let walk = LogWalk::new(&header)?;
        Ok(Self {
            inner,
            header: walk.header(),
            walk: Some(walk),
            pos: FILE_HEADER_SIZE as u64,
            result: None,
        })
    }

    /// The pack's file header.
    #[must_use]
    pub const fn header(&self) -> FileHeader {
        self.header
    }

    /// Gives back the underlying reader, positioned after the last frame
    /// that was read.
    #[must_use]
    pub fn into_inner(self) -> R {
        self.inner
    }

    /// The result of the walk, once it has ended.
    #[must_use]
    pub fn contents(&self) -> Option<&Replay> {
        self.result.as_ref()
    }

    /// Reads the next frame.
    ///
    /// # Errors
    ///
    /// [`CoreError::Format`] for the first damaged frame. The walk ends
    /// there; the next call returns `Ok(None)`, and [`Self::contents`] holds
    /// everything committed before the damage. [`CoreError::Io`] for a read
    /// error, which does not end the walk.
    pub fn next_item(&mut self) -> Result<Option<Item>, CoreError> {
        if self.result.is_some() {
            return Ok(None);
        }
        let mut header = [0u8; FRAME_HEADER_SIZE];
        let got = fill(&mut self.inner, &mut header)?;
        let pos = self.pos;
        if got < FRAME_HEADER_SIZE {
            // The file ends inside a frame header, or exactly between
            // frames. An empty remainder is a clean end; anything else is a
            // truncated frame.
            if got == 0 {
                self.finish(None);
                return Ok(None);
            }
            let err = self
                .walk
                .as_mut()
                .expect("walk lives until it ends")
                .step(&header[..got], pos)
                .expect_err("a short header is always a truncated frame");
            return self.fail(err);
        }

        let item_type = header[4];
        let frame_len = match frame_length(&header, pos) {
            Ok(len) => len,
            Err(err) => return self.fail(err),
        };
        let payload_len = frame_len - FRAME_HEADER_SIZE - 32;
        let class = classify(item_type);
        // Entries and commit records are small and needed whole. A block is
        // verified as it streams past and only its first bytes are kept.
        let materialize = matches!(
            class,
            TypeClass::Known(ItemType::Entry | ItemType::CommitRecord | ItemType::UserData)
        );
        let is_block = matches!(class, TypeClass::Known(ItemType::Block));

        // The commit checksum takes every byte of the frame and the payload
        // checksum takes the payload alone. Both are computed while the
        // payload streams past, in chunks.
        // A streamed frame's bytes are fed to the commit checksum as they
        // pass. A frame that is kept whole is fed after the walk has taken
        // it: a commit record's own bytes must never reach the checksum it
        // is verified against, and handing it over is what starts the next
        // commit's checksum.
        let streamed = !materialize;
        if streamed {
            self.feed(item_type, &header);
        }
        let mut payload_hasher = blake3::Hasher::new();
        let mut payload = Vec::new();
        let mut chunk = scratch(payload_len);
        let mut remaining = payload_len;
        while remaining > 0 {
            let take = remaining.min(CHUNK_LEN);
            let buf = &mut chunk[..take];
            if fill(&mut self.inner, buf)? < take {
                let err = self.truncated(pos, frame_len);
                return self.fail(err);
            }
            payload_hasher.update(buf);
            if streamed {
                self.feed(item_type, buf);
            }
            if materialize {
                payload.extend_from_slice(buf);
            } else if is_block && payload.len() < BLOCK_HEAD_LEN {
                let want = BLOCK_HEAD_LEN - payload.len();
                payload.extend_from_slice(&buf[..want.min(take)]);
            }
            remaining -= take;
        }
        let mut checksum = [0u8; 32];
        if fill(&mut self.inner, &mut checksum)? < 32 {
            let err = self.truncated(pos, frame_len);
            return self.fail(err);
        }
        if checksum != *payload_hasher.finalize().as_bytes() {
            return self.fail(FormatError::BadPayloadChecksum { offset: pos });
        }

        if let Err(err) = self
            .walk
            .as_mut()
            .expect("walk lives until it ends")
            .ingest(item_type, pos, frame_len, &payload)
        {
            return self.fail(err);
        }
        if streamed {
            self.feed(item_type, &checksum);
        } else if matches!(
            class,
            TypeClass::Known(ItemType::Entry | ItemType::UserData)
        ) {
            self.feed(item_type, &header);
            self.feed(item_type, &payload);
            self.feed(item_type, &checksum);
        } else if class == TypeClass::Known(ItemType::CommitRecord) {
            // The record's own bytes are never hashed. Handing it to the
            // walk verified it; this starts the next commit's checksum.
            self.feed(item_type, &[]);
        }
        self.pos += frame_len as u64;

        Ok(Some(match class {
            TypeClass::Known(ItemType::Block) => Item::Block {
                offset: pos,
                // Only the codec and params were kept; the data streamed past.
                block: Block {
                    data: Vec::new(),
                    ..Block::decode(&payload).map_err(CoreError::Format)?
                },
            },
            TypeClass::Known(ItemType::Entry) => Item::Entry {
                offset: pos,
                entry: Entry::decode(&payload).map_err(CoreError::Format)?,
            },
            TypeClass::Known(ItemType::CommitRecord) => Item::CommitRecord {
                offset: pos,
                record: CommitRecord::decode(&payload).map_err(CoreError::Format)?,
            },
            TypeClass::Known(ItemType::UserData) => Item::UserData {
                offset: pos,
                record: UserRecord::decode(&payload).map_err(CoreError::Format)?,
            },
            _ => Item::Ancillary {
                offset: pos,
                item_type,
            },
        }))
    }

    /// Reads the rest of the pack and returns the result of the walk.
    ///
    /// # Errors
    ///
    /// [`CoreError::Io`] only. Damage is reported in [`Replay::damage`].
    pub fn read_to_end(&mut self) -> Result<Replay, CoreError> {
        loop {
            match self.next_item() {
                Ok(Some(_)) => {}
                Ok(None) | Err(CoreError::Format(_)) => break,
                Err(err) => return Err(err),
            }
        }
        Ok(self
            .result
            .clone()
            .expect("the walk has ended, at the end of the file or at the first damage"))
    }

    /// Reads and decodes one entry's block from the file.
    ///
    /// The block's checksum is verified, and the reader's position in the
    /// log is left where it was.
    ///
    /// # Errors
    ///
    /// [`CoreError::Format`] if the frame at the entry's block offset is not
    /// an intact block, or [`CoreError::Io`].
    pub fn read_block(&mut self, entry: &Entry) -> Result<Block, CoreError> {
        let saved = self.pos;
        let result = self.read_block_at(entry.block_offset);
        self.inner.seek(SeekFrom::Start(saved))?;
        result
    }

    fn read_block_at(&mut self, offset: u64) -> Result<Block, CoreError> {
        self.inner.seek(SeekFrom::Start(offset))?;
        let mut header = [0u8; FRAME_HEADER_SIZE];
        let got = fill(&mut self.inner, &mut header)?;
        if got < FRAME_HEADER_SIZE {
            return Err(CoreError::Format(self.truncated(offset, FRAME_HEADER_SIZE)));
        }
        let frame_len = frame_length(&header, offset)?;
        if !matches!(classify(header[4]), TypeClass::Known(ItemType::Block)) {
            return Err(FormatError::InvalidBlock {
                offset,
                reason: "the frame at this offset is not a block",
            }
            .into());
        }
        let payload_len = frame_len - FRAME_HEADER_SIZE - 32;

        // Grown from bytes actually read, never pre-sized from the declared
        // length, so a false length cannot cause a large allocation.
        let mut payload = Vec::new();
        let mut hasher = blake3::Hasher::new();
        let mut chunk = scratch(payload_len);
        let mut remaining = payload_len;
        while remaining > 0 {
            let take = remaining.min(CHUNK_LEN);
            let buf = &mut chunk[..take];
            let got = fill(&mut self.inner, buf)?;
            if got < take {
                return Err(CoreError::Format(self.truncated(offset, frame_len)));
            }
            hasher.update(buf);
            payload.extend_from_slice(buf);
            remaining -= take;
        }
        let mut checksum = [0u8; 32];
        if fill(&mut self.inner, &mut checksum)? < 32 {
            return Err(CoreError::Format(self.truncated(offset, frame_len)));
        }
        if checksum != *hasher.finalize().as_bytes() {
            return Err(FormatError::BadPayloadChecksum { offset }.into());
        }
        Block::decode(&payload).map_err(CoreError::Format)
    }

    /// Searches forward from `from` for the first intact frame, and returns
    /// its offset. `None` if there is none before the end of the file.
    ///
    /// A frame counts only if it is whole and valid **at its true offset**:
    /// header checksum, stored offset, type, length cap, and payload
    /// checksum all check out. The frame's own offset inside its header is
    /// what rejects the frames of a pack nested inside a stored block.
    ///
    /// The reader's position in the log is left where it was.
    ///
    /// # Errors
    ///
    /// [`CoreError::Io`].
    pub fn first_valid_frame_after(&mut self, from: u64) -> Result<Option<u64>, CoreError> {
        self.scan(from, true)
            .map(|found| found.map(|(header, _)| header.offset))
    }

    /// Searches forward from `from` for the first frame whose **header** is
    /// valid at its true offset, and returns the header.
    ///
    /// Unlike [`Self::first_valid_frame_after`], this does not check the
    /// type against the registry or the payload against its checksum. It is
    /// for recovery, which must see a frame of an unknown critical type in
    /// order to stop at it rather than skip it. A caller must check
    /// [`FrameHeader::check_type_and_length`] and the payload itself.
    ///
    /// The reader's position in the log is left where it was.
    ///
    /// # Errors
    ///
    /// [`CoreError::Io`].
    pub fn next_frame_header(&mut self, from: u64) -> Result<Option<FrameHeader>, CoreError> {
        self.scan(from, false)
            .map(|found| found.map(|(header, _)| header))
    }

    /// Reads the whole frame at `offset`, verifying it, without feeding it
    /// to the walk.
    ///
    /// For a block, or a frame of a type this version does not define, the
    /// payload's checksum is verified as it streams past and only its first
    /// bytes are kept, so that a large block is never held in memory.
    ///
    /// The reader's position in the log is left where it was.
    ///
    /// # Errors
    ///
    /// [`CoreError::Format`] if no whole, valid frame starts at `offset`.
    pub fn frame_at(&mut self, offset: u64) -> Result<Frame, CoreError> {
        let saved = self.pos;
        let found = self.read_frame_at(offset);
        self.inner.seek(SeekFrom::Start(saved))?;
        found
    }

    fn read_frame_at(&mut self, offset: u64) -> Result<Frame, CoreError> {
        self.inner.seek(SeekFrom::Start(offset))?;
        let mut header = [0u8; FRAME_HEADER_SIZE];
        if fill(&mut self.inner, &mut header)? < FRAME_HEADER_SIZE {
            return Err(self.truncated(offset, FRAME_HEADER_SIZE).into());
        }
        let frame_header = FrameHeader::decode(&header, offset)?;
        frame_header.check_type_and_length()?;
        let frame_len = frame_length(&header, offset)?;
        let payload_len = frame_len - FRAME_HEADER_SIZE - 32;
        let keep_whole = matches!(
            classify(frame_header.item_type),
            TypeClass::Known(ItemType::Entry | ItemType::CommitRecord | ItemType::UserData)
        );

        let mut hasher = blake3::Hasher::new();
        let mut payload = Vec::new();
        let mut chunk = scratch(payload_len);
        let mut remaining = payload_len;
        while remaining > 0 {
            let take = remaining.min(CHUNK_LEN);
            let buf = &mut chunk[..take];
            if fill(&mut self.inner, buf)? < take {
                return Err(self.truncated(offset, frame_len).into());
            }
            hasher.update(buf);
            if keep_whole {
                payload.extend_from_slice(buf);
            } else if payload.len() < BLOCK_HEAD_LEN {
                let want = BLOCK_HEAD_LEN - payload.len();
                payload.extend_from_slice(&buf[..want.min(take)]);
            }
            remaining -= take;
        }
        let mut checksum = [0u8; 32];
        if fill(&mut self.inner, &mut checksum)? < 32 {
            return Err(self.truncated(offset, frame_len).into());
        }
        if checksum != *hasher.finalize().as_bytes() {
            return Err(FormatError::BadPayloadChecksum { offset }.into());
        }
        Ok(Frame {
            offset,
            header: frame_header,
            frame_len,
            payload,
            payload_is_head_only: !keep_whole,
        })
    }

    /// Scans forward for the first frame header that is valid at its true
    /// offset. With `whole`, the frame's type and payload checksum must also
    /// be valid.
    fn scan(&mut self, from: u64, whole: bool) -> Result<Option<(FrameHeader, bool)>, CoreError> {
        let saved = self.pos;
        let found = self.scan_inner(from, whole);
        self.inner.seek(SeekFrom::Start(saved))?;
        found
    }

    fn scan_inner(
        &mut self,
        from: u64,
        whole: bool,
    ) -> Result<Option<(FrameHeader, bool)>, CoreError> {
        self.inner.seek(SeekFrom::Start(from))?;
        let magic = FRAME_MAGIC;
        let mut base = from;
        // The last few bytes of one read are kept, so a magic that straddles
        // two reads is still found.
        let mut carry: Vec<u8> = Vec::new();
        let mut buf = vec![0u8; CHUNK_LEN];
        loop {
            let got = fill(&mut self.inner, &mut buf)?;
            if got == 0 {
                return Ok(None);
            }
            let mut data = std::mem::take(&mut carry);
            data.extend_from_slice(&buf[..got]);
            // Start positions at which a whole magic fits: none when fewer
            // than four bytes remain after the damage.
            let last_start = (data.len() + 1).saturating_sub(magic.len());
            for i in 0..last_start {
                if data[i..i + magic.len()] == magic {
                    let at = base + i as u64;
                    let resume = base + data.len() as u64;
                    let found = match self.header_is_valid_at(at)? {
                        None => false,
                        Some(header) => {
                            if !whole {
                                true
                            } else {
                                header.check_type_and_length().is_ok()
                                    && self.frame_is_valid_at(at)?
                            }
                        }
                    };
                    // The checks moved the file; carry on where we were.
                    self.inner.seek(SeekFrom::Start(resume))?;
                    if found {
                        let header = self.header_is_valid_at(at)?.expect("it was just found");
                        self.inner.seek(SeekFrom::Start(resume))?;
                        return Ok(Some((header, whole)));
                    }
                }
            }
            let keep = data.len().saturating_sub(magic.len() - 1);
            carry = data.split_off(keep);
            base += keep as u64;
        }
    }

    /// The valid frame header at `offset`, if one starts there. Leaves the
    /// file positioned anywhere.
    fn header_is_valid_at(&mut self, offset: u64) -> Result<Option<FrameHeader>, CoreError> {
        self.inner.seek(SeekFrom::Start(offset))?;
        let mut header = [0u8; FRAME_HEADER_SIZE];
        if fill(&mut self.inner, &mut header)? < FRAME_HEADER_SIZE {
            return Ok(None);
        }
        Ok(FrameHeader::decode(&header, offset).ok())
    }

    /// Whether a whole, valid frame starts at `offset`. Its header must
    /// already be known valid. Leaves the file positioned anywhere.
    fn frame_is_valid_at(&mut self, offset: u64) -> Result<bool, CoreError> {
        self.inner.seek(SeekFrom::Start(offset))?;
        let mut header = [0u8; FRAME_HEADER_SIZE];
        if fill(&mut self.inner, &mut header)? < FRAME_HEADER_SIZE {
            return Ok(false);
        }
        let Ok(frame_len) = frame_length(&header, offset) else {
            return Ok(false);
        };
        let payload_len = frame_len - FRAME_HEADER_SIZE - 32;
        let mut hasher = blake3::Hasher::new();
        let mut chunk = scratch(payload_len);
        let mut remaining = payload_len;
        while remaining > 0 {
            let take = remaining.min(CHUNK_LEN);
            let buf = &mut chunk[..take];
            if fill(&mut self.inner, buf)? < take {
                return Ok(false);
            }
            hasher.update(buf);
            remaining -= take;
        }
        let mut checksum = [0u8; 32];
        if fill(&mut self.inner, &mut checksum)? < 32 {
            return Ok(false);
        }
        Ok(checksum == *hasher.finalize().as_bytes())
    }

    /// The error for a frame at `offset` that needs `needed` bytes and runs
    /// past the end of the file. Reports how many bytes the file holds from
    /// `offset` on.
    fn truncated(&mut self, offset: u64, needed: usize) -> FormatError {
        let end = self
            .inner
            .seek(SeekFrom::End(0))
            .unwrap_or(offset)
            .max(offset);
        FormatError::TruncatedFrame {
            offset,
            needed: needed as u64,
            available: end - offset,
        }
    }

    /// Feeds a piece of the current frame to the commit checksum.
    fn feed(&mut self, item_type: u8, bytes: &[u8]) {
        self.walk
            .as_mut()
            .expect("walk lives until it ends")
            .feed(item_type, bytes);
    }

    fn finish(&mut self, damage: Option<FormatError>) {
        let walk = self.walk.take().expect("the walk ends once");
        self.result = Some(match damage {
            None => walk.finish(),
            Some(err) => walk.finish_damaged(err),
        });
    }

    fn fail(&mut self, err: FormatError) -> Result<Option<Item>, CoreError> {
        self.finish(Some(err));
        Err(CoreError::Format(err))
    }
}

/// A scratch buffer for streaming a payload of `payload_len` bytes: one
/// chunk, or less if the payload is smaller than a chunk.
fn scratch(payload_len: usize) -> Vec<u8> {
    vec![0u8; CHUNK_LEN.min(payload_len.max(1))]
}

/// Reads up to `buf.len()` bytes, stopping early only at the end of the file.
fn fill<R: Read>(inner: &mut R, buf: &mut [u8]) -> Result<usize, io::Error> {
    let mut filled = 0;
    while filled < buf.len() {
        match inner.read(&mut buf[filled..]) {
            Ok(0) => break,
            Ok(n) => filled += n,
            Err(err) if err.kind() == io::ErrorKind::Interrupted => {}
            Err(err) => return Err(err),
        }
    }
    Ok(filled)
}
