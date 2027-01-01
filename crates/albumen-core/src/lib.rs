//! Albumen archive operations.
//!
//! [`ingest`] adds original files to a pack, and starts the next pack when
//! one is full. [`verify`] checks that every entry decodes back to its
//! recorded hash. [`unpack`] gives the originals back. [`report`] describes
//! a pack's health. [`recover`] extracts what it can from a damaged pack.
//! [`journal`] keeps the user's own work, albums, favorites, tags and
//! captions, in a file of its own that nothing can rebuild. [`thumbs`]
//! keeps each pack's thumbnails in a sidecar file that is only a cache.
//! [`index`] is the SQLite index of what the packs hold, which is only a
//! cache too.
//! [`library`] says where the library's own files live.
//! [`reader`] and [`writer`] are the streaming reader and the two-barrier
//! writer underneath them.
//!
//! Experimental, 0.x, no stability guarantee.

#![forbid(unsafe_code)]
#![warn(missing_docs)]

pub mod index;
pub mod ingest;
pub mod journal;
pub mod library;
pub mod metadata;
pub mod names;
pub mod progress;
pub mod reader;
pub mod recover;
pub mod sync;
pub mod thumbs;
pub mod verify;
pub mod writer;

pub use index::{
    packs_in, rebuild as rebuild_index, rebuild_observed as rebuild_index_observed,
    status as index_status, DatedFilter, Index, IndexError, IndexReport, IndexedEntry, IndexedPack,
    PackIndexed, PackState, PackStatus, StatusReport, SCHEMA_VERSION,
};
pub use ingest::{
    collect, ingest, ingest_observed, is_pack_in_sequence, IngestItem, IngestOptions, IngestReport,
    PackReport, Skipped,
};
pub use journal::{
    compact_journal, copy_journal, export_text, read_journal, read_journal_from, Journal,
    JournalCompacted, JournalContents, UserState,
};
pub use metadata::{
    extract as extract_photo_metadata, photos as index_photos,
    photos_observed as index_photos_observed, PackPhotos, PhotoMetadata, PhotosReport,
};
pub use names::NameError;
pub use progress::{Observe, Progress};
pub use reader::{Frame, Item, PackReader};
pub use recover::{recover, RecoverOptions, RecoverReport, Recovered};
pub use thumbs::{
    rebuild as rebuild_thumbnails, rebuild_observed as rebuild_thumbnails_observed,
    render as render_thumbnail, sidecar_path, Compact, Storage, ThumbStore, ThumbnailError,
    ThumbnailReport, THUMBNAIL_EDGE, THUMBNAIL_QUALITY,
};
pub use verify::{
    report, restore_original, unpack, verify, UnpackReport, VerifyEntry, VerifyReport,
};
pub use writer::{Commit, PackWriter};

/// Why an existing pack cannot be written to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum NotWritable {
    /// The pack is sealed. Nothing may be appended.
    #[error("the pack is sealed: nothing may be appended")]
    Sealed,
    /// The file header sets a flag, so the pack may only be read.
    #[error("the pack's header sets flags ({0:#06x}), so it may only be read")]
    ReadOnlyFlags(u16),
    /// The file is the user-data journal. Originals are never stored in it.
    #[error("the file is the user-data journal (flags {0:#06x}): originals are not stored in it")]
    Journal(u16),
    /// The file is not the user-data journal. User data is only written to one.
    #[error("the file is not the user-data journal (flags {0:#06x}): its header does not mark it as one")]
    NotAJournal(u16),
    /// The log is damaged. A writer must not append to it.
    #[error("the pack is damaged and cannot be written to: {0}")]
    Damaged(#[from] albumen_format::FormatError),
    /// The log is damaged and an intact frame follows the damage, so
    /// writing could lose committed data. The pack was not modified.
    #[error("the pack is damaged at {damage}, and an intact frame follows at offset {next_valid}. It was not modified. Run `albumen recover` to extract what follows the damage.")]
    NeedsRecovery {
        /// What is wrong with the first bad frame.
        damage: albumen_format::FormatError,
        /// Offset of the first intact frame after the damage.
        next_valid: u64,
    },
}

/// Errors reported by archive operations.
#[derive(Debug, thiserror::Error)]
pub enum CoreError {
    /// The operation is specified but not implemented yet.
    #[error("`{0}` is not implemented yet")]
    NotImplemented(&'static str),
    /// The pack's bytes do not follow the format.
    #[error(transparent)]
    Format(#[from] albumen_format::FormatError),
    /// Reading or writing a file failed.
    #[error(transparent)]
    Io(#[from] std::io::Error),
    /// An existing pack cannot be written to.
    #[error(transparent)]
    NotWritable(#[from] NotWritable),
    /// An earlier write failed. Drop the writer; the next `open` repairs
    /// the file's tail.
    #[error("an earlier write failed; this writer must be dropped")]
    WriterPoisoned,
    /// An entry names a block the writer does not have.
    #[error("the entry names a block at offset {block_offset}, which was never added")]
    EntryWithoutBlock {
        /// The offset the entry names.
        block_offset: u64,
    },
    /// The next entry would push the pack past its entry cap.
    #[error(
        "the pack would hold more than {} committed entries",
        albumen_format::MAX_COMMITTED_ENTRIES
    )]
    TooManyEntries,
    /// A stored name cannot be written on this platform, or breaks the
    /// format's path rules.
    #[error("{0}")]
    Name(#[from] NameError),
    /// A codec refused the bytes it was given.
    #[error("codec error: {0}")]
    Codec(#[from] albumen_codecs::CodecError),
    /// Originals were added to the journal, which holds only user data.
    #[error("the journal holds only user data: originals go in a pack")]
    JournalHoldsNoOriginals,
    /// User data was added to a pack. It goes in the journal.
    #[error("a pack holds no user data: it goes in the journal")]
    PackHoldsNoUserData,
    /// A second user-data record was added before the first was committed.
    /// Every change is one commit.
    #[error("a user-data record is waiting for its commit; commit it first")]
    RecordPendingCommit,
    /// A thumbnail sidecar was opened for reading only.
    #[error("the thumbnail sidecar is open for reading only")]
    SidecarReadOnly,
    /// The journal was asked to seal. It never is.
    #[error("the journal is never sealed")]
    JournalIsNeverSealed,
    /// The SQLite index could not be read or written. No pack or journal
    /// is touched by the index.
    #[error(transparent)]
    Index(#[from] IndexError),
    /// An original was restored for viewing and did not decode to its
    /// recorded hash and size. It was not returned.
    #[error("the original at offset {offset} does not decode to its recorded hash and size")]
    OriginalMismatch {
        /// File offset of the entry's frame.
        offset: u64,
    },
}
