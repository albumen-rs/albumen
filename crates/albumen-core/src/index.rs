//! The SQLite index: a cache of what the packs hold.
//!
//! This is `spec/SPEC.md` section 14 and ADR 0006. The index holds one row
//! per committed entry, and nothing else: no user data (that is read from
//! the journal when it is needed) and nothing that needs an original to be
//! decoded. So deleting the file loses nothing, and [`rebuild`] makes it
//! again from the packs alone.
//!
//! A pack is known by its absolute path, and its rows are valid only while
//! the pack file's length is what it was when it was read. A pack is
//! append-only and its committed entries never change, so an unchanged
//! length means there is nothing new; any other length, or a missing file,
//! makes the pack stale until the next rebuild.

use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::{Component, Path, PathBuf};

use albumen_format::{Entry, FormatError, FrameHeader, FRAME_HEADER_SIZE};
use rusqlite::{params, Connection, ErrorCode, OptionalExtension};

use crate::progress::{keep_going, Observe, Progress};
use crate::{CoreError, Item, PackReader};

/// The schema version this code writes and reads. Version 2 added the
/// `photos` table (ADR 0007); `rebuild` makes an older index empty, which
/// loses only cached rows.
pub const SCHEMA_VERSION: i64 = 2;

/// The schema, as `SPEC.md` section 14 gives it.
const SCHEMA: &str = "
CREATE TABLE meta (
    schema_version INTEGER NOT NULL
);
CREATE TABLE packs (
    id           INTEGER PRIMARY KEY,
    path         TEXT NOT NULL UNIQUE,
    file_length  INTEGER NOT NULL,
    entry_count  INTEGER NOT NULL
);
CREATE TABLE entries (
    hash            BLOB    NOT NULL,
    pack_id         INTEGER NOT NULL REFERENCES packs(id) ON DELETE CASCADE,
    frame_offset    INTEGER NOT NULL,
    payload_length  INTEGER NOT NULL,
    original_length INTEGER NOT NULL,
    codec_id        INTEGER NOT NULL,
    name            BLOB    NOT NULL,
    name_encoding   INTEGER NOT NULL
);
CREATE INDEX entries_hash ON entries(hash);
CREATE INDEX entries_pack ON entries(pack_id);
CREATE TABLE photos (
    hash          BLOB PRIMARY KEY,
    width         INTEGER,
    height        INTEGER,
    orientation   INTEGER,
    taken_at      TEXT,
    camera_make   TEXT,
    camera_model  TEXT
);
";

/// Errors of the index. None of them touches a pack or a journal.
#[derive(Debug, thiserror::Error)]
pub enum IndexError {
    /// SQLite refused or failed something.
    #[error("the index's database failed: {0}")]
    Sqlite(#[from] rusqlite::Error),
    /// A file could not be read, written or listed.
    #[error(transparent)]
    Io(#[from] io::Error),
    /// The file at the index's path is not an Albumen index. It was left
    /// alone.
    #[error(
        "{} is not an Albumen index. It was left alone; name another file for the index.",
        .0.display()
    )]
    NotAnIndex(PathBuf),
    /// The file is an Albumen index of another schema version.
    #[error(
        "{} is an Albumen index of schema version {found}; this tool reads version {SCHEMA_VERSION}. Run `albumen index {} rebuild` to make it again. Nothing is lost: the index is only a cache.",
        path.display(),
        path.display()
    )]
    WrongSchema {
        /// The index file.
        path: PathBuf,
        /// The version the file holds.
        found: i64,
    },
    /// A pack's path is not valid UTF-8, so it cannot be a key.
    #[error(
        "the path {} is not valid UTF-8, so the index cannot name it",
        .0.display()
    )]
    PathNotUtf8(PathBuf),
    /// An offset or length does not fit in the 64-bit signed integer SQLite
    /// stores.
    #[error("a pack has an offset or length past SQLite's limit")]
    TooLarge,
    /// A pack did not read as its own walk says it should. Nothing of it
    /// was indexed.
    #[error("{} did not read consistently; nothing of it was indexed", .0.display())]
    Inconsistent(PathBuf),
}

/// An open index. It is a cache: nothing in it is worth a backup.
#[derive(Debug)]
pub struct Index {
    conn: Connection,
    path: PathBuf,
}

impl Index {
    /// Opens the index at `path`, making an empty one if there is no file
    /// there.
    ///
    /// An existing Albumen index of another schema version is made empty:
    /// it is a cache, so nothing is lost. A file that is not an Albumen
    /// index, or is not a database at all, is refused and left alone.
    ///
    /// The folder of `path` is not made; the caller makes it.
    ///
    /// # Errors
    ///
    /// [`IndexError::NotAnIndex`], [`IndexError::Io`] or
    /// [`IndexError::Sqlite`].
    pub fn open(path: impl AsRef<Path>) -> Result<Self, IndexError> {
        Self::open_common(path.as_ref(), true)
    }

    /// Opens the index at `path` if there is a file there. Nothing is made
    /// or changed.
    ///
    /// `Ok(None)` when there is no file.
    ///
    /// # Errors
    ///
    /// [`IndexError::WrongSchema`] for an index of another version,
    /// [`IndexError::NotAnIndex`] for a file that is not one, or
    /// [`IndexError::Io`] or [`IndexError::Sqlite`].
    pub fn open_existing(path: impl AsRef<Path>) -> Result<Option<Self>, IndexError> {
        if !path.as_ref().exists() {
            return Ok(None);
        }
        Self::open_common(path.as_ref(), false).map(Some)
    }

    fn open_common(path: &Path, make: bool) -> Result<Self, IndexError> {
        let existed = path.exists();
        let mut index = Self {
            conn: Connection::open(path)?,
            path: path.to_path_buf(),
        };
        index.conn.pragma_update(None, "foreign_keys", "ON")?;
        match index.schema_version()? {
            Some(SCHEMA_VERSION) => {}
            // A cache of another version is started over, never kept.
            Some(_) if make => index.reset()?,
            Some(found) => {
                return Err(IndexError::WrongSchema {
                    path: path.to_path_buf(),
                    found,
                });
            }
            None if make && !existed => index.reset()?,
            None => return Err(IndexError::NotAnIndex(path.to_path_buf())),
        }
        Ok(index)
    }

    /// The index file's path.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The schema version the file holds, or `None` if the file is not an
    /// Albumen index. An empty `meta` table reads as version 0.
    fn schema_version(&self) -> Result<Option<i64>, IndexError> {
        let version: Result<Option<i64>, rusqlite::Error> = self
            .conn
            .query_row("SELECT schema_version FROM meta LIMIT 1", [], |row| {
                row.get(0)
            })
            .optional();
        match version {
            Ok(version) => Ok(Some(version.unwrap_or(0))),
            // "no such table" and "file is not a database".
            Err(rusqlite::Error::SqliteFailure(failure, _))
                if failure.code == ErrorCode::Unknown
                    || failure.code == ErrorCode::NotADatabase =>
            {
                Ok(None)
            }
            Err(err) => Err(err.into()),
        }
    }

    /// Makes the index empty: every row gone, the schema written again.
    fn reset(&mut self) -> Result<(), IndexError> {
        let tx = self.conn.transaction()?;
        tx.execute_batch(
            "DROP TABLE IF EXISTS entries;
             DROP TABLE IF EXISTS packs;
             DROP TABLE IF EXISTS photos;
             DROP TABLE IF EXISTS meta;",
        )?;
        tx.execute_batch(SCHEMA)?;
        tx.execute(
            "INSERT INTO meta (schema_version) VALUES (?1)",
            [SCHEMA_VERSION],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// Every pack the index holds, by path.
    ///
    /// # Errors
    ///
    /// [`IndexError::Sqlite`], or [`IndexError::PathNotUtf8`] if a stored
    /// path is not valid UTF-8.
    pub fn packs(&self) -> Result<Vec<IndexedPack>, IndexError> {
        let mut stmt = self
            .conn
            .prepare("SELECT path, file_length, entry_count FROM packs ORDER BY path")?;
        let rows = stmt.query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, i64>(1)?,
                row.get::<_, i64>(2)?,
            ))
        })?;
        rows.map(|row| {
            let (path, file_length, entries) = row?;
            Ok(IndexedPack {
                path: PathBuf::from(path),
                file_length: u64_len(file_length)?,
                entries: usize::try_from(entries).unwrap_or(0),
            })
        })
        .collect()
    }

    /// How many entries the index holds, over every pack.
    ///
    /// # Errors
    ///
    /// [`IndexError::Sqlite`].
    pub fn len(&self) -> Result<usize, IndexError> {
        let count: i64 = self
            .conn
            .query_row("SELECT COUNT(*) FROM entries", [], |row| row.get(0))?;
        Ok(usize::try_from(count).unwrap_or(0))
    }

    /// Whether the index holds no entries.
    ///
    /// # Errors
    ///
    /// [`IndexError::Sqlite`].
    pub fn is_empty(&self) -> Result<bool, IndexError> {
        Ok(self.len()? == 0)
    }

    /// Every entry the index holds, over every pack, in pack order: by
    /// pack path, then frame offset. One row per pack that holds a hash,
    /// so a duplicate appears once per pack.
    ///
    /// # Errors
    ///
    /// [`IndexError::Sqlite`], or [`IndexError::TooLarge`] for a column
    /// that should never hold such a value.
    pub fn entries(&self) -> Result<Vec<IndexedEntry>, IndexError> {
        self.query_entries("", &[])
    }

    /// The entry the index holds for a hash, by the rule of `SPEC.md`
    /// section 14: of every pack that holds the hash, the lowest pack
    /// path, then the lowest frame offset. `None` when the hash is in no
    /// indexed pack.
    ///
    /// # Errors
    ///
    /// [`IndexError::Sqlite`], or [`IndexError::TooLarge`] for a column
    /// that should never hold such a value.
    pub fn lookup(&self, hash: &[u8; 32]) -> Result<Option<IndexedEntry>, IndexError> {
        let row = self
            .conn
            .query_row(
                "SELECT p.path, e.frame_offset, e.payload_length,
                        e.original_length, e.codec_id, e.name, e.name_encoding,
                        (SELECT COUNT(*) FROM entries e2 WHERE e2.hash = e.hash)
                 FROM entries e JOIN packs p ON p.id = e.pack_id
                 WHERE e.hash = ?1
                 ORDER BY p.path, e.frame_offset LIMIT 1",
                [hash],
                |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, i64>(1)?,
                        row.get::<_, i64>(2)?,
                        row.get::<_, i64>(3)?,
                        row.get::<_, i64>(4)?,
                        row.get::<_, Vec<u8>>(5)?,
                        row.get::<_, i64>(6)?,
                        row.get::<_, i64>(7)?,
                    ))
                },
            )
            .optional()?;
        let Some((
            pack,
            frame_offset,
            payload_length,
            original_length,
            codec_id,
            name,
            name_encoding,
            copies,
        )) = row
        else {
            return Ok(None);
        };
        Ok(Some(IndexedEntry {
            hash: *hash,
            pack: PathBuf::from(pack),
            frame_offset: u64_len(frame_offset)?,
            payload_length: u64_len(payload_length)?,
            original_length: u64_len(original_length)?,
            codec_id: u8::try_from(codec_id).map_err(|_| IndexError::TooLarge)?,
            name,
            name_encoding: u8::try_from(name_encoding).map_err(|_| IndexError::TooLarge)?,
            copies: usize::try_from(copies).unwrap_or(1),
        }))
    }

    /// The entries whose stored name holds `text` as bytes, in pack
    /// order. The comparison is exact bytes, never folded: `Paris` and
    /// `paris` are two names, as the journal's tags are.
    ///
    /// # Errors
    ///
    /// [`IndexError::Sqlite`], or [`IndexError::TooLarge`] for a column
    /// that should never hold such a value.
    pub fn search_names(&self, text: &[u8]) -> Result<Vec<IndexedEntry>, IndexError> {
        self.query_entries("WHERE instr(e.name, ?1) > 0", &[&text])
    }

    /// The entries that have a date taken, in date order, each with its
    /// date. An original whose camera wrote no date is not in the list;
    /// a duplicate hash appears once per pack that holds it.
    ///
    /// # Errors
    ///
    /// [`IndexError::Sqlite`], or [`IndexError::TooLarge`] for a column
    /// that should never hold such a value.
    pub fn by_taken(&self) -> Result<Vec<(IndexedEntry, String)>, IndexError> {
        self.dated(DatedFilter::default())
    }

    /// The dated entries that pass a filter, in date order. A `None`
    /// bound passes everything; `camera` matches the make or the model as
    /// bytes, compared exactly; the date bounds are `YYYY-MM-DD` strings
    /// compared against the date part of `taken_at`, both bounds
    /// inclusive.
    ///
    /// # Errors
    ///
    /// [`IndexError::Sqlite`], or [`IndexError::TooLarge`] for a column
    /// that should never hold such a value.
    pub fn dated(
        &self,
        filter: DatedFilter<'_>,
    ) -> Result<Vec<(IndexedEntry, String)>, IndexError> {
        // Owned strings, so that the parameters live as long as the
        // query does, however the filter was built.
        let camera = filter.camera.map(str::to_owned);
        let from = filter.from.map(str::to_owned);
        let to = filter.to.map(str::to_owned);
        // One parameter per clause, in the order the SQL below uses them.
        let mut parameters: Vec<&dyn rusqlite::ToSql> = Vec::new();
        let mut clauses = Vec::new();
        if let Some(camera) = &camera {
            parameters.push(camera);
            parameters.push(camera);
            clauses
                .push("instr(ph.camera_make, ?) > 0 OR instr(ph.camera_model, ?) > 0".to_string());
        }
        if let Some(from) = &from {
            parameters.push(from);
            clauses.push("substr(ph.taken_at, 1, 10) >= ?".to_string());
        }
        if let Some(to) = &to {
            parameters.push(to);
            clauses.push("substr(ph.taken_at, 1, 10) <= ?".to_string());
        }
        let where_clause = if clauses.is_empty() {
            "WHERE ph.taken_at IS NOT NULL".to_string()
        } else {
            format!(
                "WHERE ph.taken_at IS NOT NULL AND ({})",
                clauses.join(") AND (")
            )
        };
        let sql = format!(
            "SELECT e.hash, p.path, e.frame_offset, e.payload_length,
                    e.original_length, e.codec_id, e.name, e.name_encoding,
                    COUNT(*) OVER (PARTITION BY e.hash), ph.taken_at
             FROM entries e
             JOIN packs p ON p.id = e.pack_id
             JOIN photos ph ON ph.hash = e.hash
             {where_clause}
             ORDER BY ph.taken_at, p.path, e.frame_offset"
        );
        let mut stmt = self.conn.prepare(&sql)?;
        let rows = stmt.query_map(rusqlite::params_from_iter(parameters), |row| {
            Ok((
                row.get::<_, Vec<u8>>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, i64>(2)?,
                row.get::<_, i64>(3)?,
                row.get::<_, i64>(4)?,
                row.get::<_, i64>(5)?,
                row.get::<_, Vec<u8>>(6)?,
                row.get::<_, i64>(7)?,
                row.get::<_, i64>(8)?,
                row.get::<_, String>(9)?,
            ))
        })?;
        rows.map(|row| {
            let (
                hash,
                pack,
                frame_offset,
                payload_length,
                original_length,
                codec_id,
                name,
                name_encoding,
                copies,
                taken_at,
            ) = row?;
            Ok((
                IndexedEntry {
                    hash: hash.try_into().map_err(|_| IndexError::TooLarge)?,
                    pack: PathBuf::from(pack),
                    frame_offset: u64_len(frame_offset)?,
                    payload_length: u64_len(payload_length)?,
                    original_length: u64_len(original_length)?,
                    codec_id: u8::try_from(codec_id).map_err(|_| IndexError::TooLarge)?,
                    name,
                    name_encoding: u8::try_from(name_encoding).map_err(|_| IndexError::TooLarge)?,
                    copies: usize::try_from(copies).unwrap_or(1),
                },
                taken_at,
            ))
        })
        .collect()
    }

    /// The entries one WHERE clause selects, in pack order.
    fn query_entries(
        &self,
        where_clause: &str,
        parameter: &'_ [&'_ dyn rusqlite::ToSql],
    ) -> Result<Vec<IndexedEntry>, IndexError> {
        let sql = format!(
            "SELECT e.hash, p.path, e.frame_offset, e.payload_length,
                    e.original_length, e.codec_id, e.name, e.name_encoding,
                    COUNT(*) OVER (PARTITION BY e.hash)
             FROM entries e JOIN packs p ON p.id = e.pack_id
             {where_clause}
             ORDER BY p.path, e.frame_offset"
        );
        let mut stmt = self.conn.prepare(&sql)?;
        let rows = stmt.query_map(parameter, |row| {
            Ok((
                row.get::<_, Vec<u8>>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, i64>(2)?,
                row.get::<_, i64>(3)?,
                row.get::<_, i64>(4)?,
                row.get::<_, i64>(5)?,
                row.get::<_, Vec<u8>>(6)?,
                row.get::<_, i64>(7)?,
                row.get::<_, i64>(8)?,
            ))
        })?;
        rows.map(|row| {
            let (
                hash,
                pack,
                frame_offset,
                payload_length,
                original_length,
                codec_id,
                name,
                name_encoding,
                copies,
            ) = row?;
            Ok(IndexedEntry {
                hash: hash.try_into().map_err(|_| IndexError::TooLarge)?,
                pack: PathBuf::from(pack),
                frame_offset: u64_len(frame_offset)?,
                payload_length: u64_len(payload_length)?,
                original_length: u64_len(original_length)?,
                codec_id: u8::try_from(codec_id).map_err(|_| IndexError::TooLarge)?,
                name,
                name_encoding: u8::try_from(name_encoding).map_err(|_| IndexError::TooLarge)?,
                copies: usize::try_from(copies).unwrap_or(1),
            })
        })
        .collect()
    }

    /// The hashes that have a row in the `photos` table, as a set for
    /// skipping what is already extracted.
    ///
    /// # Errors
    ///
    /// [`IndexError::Sqlite`], or [`IndexError::TooLarge`] for a row
    /// whose hash is not 32 bytes, which no writer of this version makes.
    pub fn photo_hashes(&self) -> Result<HashSet<[u8; 32]>, IndexError> {
        let mut stmt = self.conn.prepare("SELECT hash FROM photos")?;
        let rows = stmt.query_map([], |row| row.get::<_, Vec<u8>>(0))?;
        rows.map(|row| {
            let hash = row?;
            let bytes: [u8; 32] = hash.try_into().map_err(|_| IndexError::TooLarge)?;
            Ok(bytes)
        })
        .collect()
    }

    /// The metadata the index holds for a hash, or `None` if there is no
    /// row for it yet.
    ///
    /// # Errors
    ///
    /// [`IndexError::Sqlite`].
    pub fn photo(
        &self,
        hash: &[u8; 32],
    ) -> Result<Option<crate::metadata::PhotoMetadata>, IndexError> {
        let row = self
            .conn
            .query_row(
                "SELECT width, height, orientation, taken_at, camera_make, camera_model
                 FROM photos WHERE hash = ?1",
                [hash],
                |row| {
                    Ok((
                        row.get::<_, Option<i64>>(0)?,
                        row.get::<_, Option<i64>>(1)?,
                        row.get::<_, Option<i64>>(2)?,
                        row.get::<_, Option<String>>(3)?,
                        row.get::<_, Option<String>>(4)?,
                        row.get::<_, Option<String>>(5)?,
                    ))
                },
            )
            .optional()?;
        let Some((width, height, orientation, taken_at, camera_make, camera_model)) = row else {
            return Ok(None);
        };
        Ok(Some(crate::metadata::PhotoMetadata {
            width: width.map(|v| v as u32),
            height: height.map(|v| v as u32),
            orientation: orientation.map(|v| v as u16),
            taken_at,
            camera_make,
            camera_model,
        }))
    }

    /// Writes one hash's metadata, replacing whatever row it had.
    ///
    /// # Errors
    ///
    /// [`IndexError::Sqlite`].
    pub fn upsert_photo(
        &self,
        hash: &[u8; 32],
        metadata: &crate::metadata::PhotoMetadata,
    ) -> Result<(), IndexError> {
        self.conn.execute(
            "INSERT INTO photos (hash, width, height, orientation, taken_at, camera_make, camera_model)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
             ON CONFLICT(hash) DO UPDATE SET
                width = excluded.width,
                height = excluded.height,
                orientation = excluded.orientation,
                taken_at = excluded.taken_at,
                camera_make = excluded.camera_make,
                camera_model = excluded.camera_model",
            params![
                hash,
                metadata.width.map(i64::from),
                metadata.height.map(i64::from),
                metadata.orientation.map(i64::from),
                metadata.taken_at,
                metadata.camera_make,
                metadata.camera_model
            ],
        )?;
        Ok(())
    }
}

/// One entry, as the index holds it: exactly what its pack holds for it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IndexedEntry {
    /// BLAKE3 of the original bytes.
    pub hash: [u8; 32],
    /// Absolute path of the pack that holds it.
    pub pack: PathBuf,
    /// File offset of the entry's frame in its pack.
    pub frame_offset: u64,
    /// Length of the entry's block payload: the bytes the original takes
    /// in the pack.
    pub payload_length: u64,
    /// Size of the original file.
    pub original_length: u64,
    /// The codec ID the entry records.
    pub codec_id: u8,
    /// The original's relative path, as bytes.
    pub name: Vec<u8>,
    /// The name's encoding byte, as `albumen_format::NameEncoding` stores
    /// it.
    pub name_encoding: u8,
    /// How many indexed packs hold this hash. 1 unless the same original
    /// is in more than one of them.
    pub copies: usize,
}

/// A pack the index holds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IndexedPack {
    /// The pack's absolute path.
    pub path: PathBuf,
    /// The pack file's length when it was read.
    pub file_length: u64,
    /// How many entries the index holds for it.
    pub entries: usize,
}

/// A filter for [`Index::dated`]: every bound is optional, and `None`
/// passes everything. The camera matches the make or the model as bytes;
/// the date bounds are `YYYY-MM-DD` strings, both inclusive, compared
/// against the date part of the stored `taken_at`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DatedFilter<'a> {
    /// Text the camera's make or model must hold, compared exactly.
    pub camera: Option<&'a str>,
    /// Oldest date still listed, `YYYY-MM-DD`.
    pub from: Option<&'a str>,
    /// Newest date still listed, `YYYY-MM-DD`.
    pub to: Option<&'a str>,
}

/// One pack as [`rebuild`] read it.
#[derive(Debug)]
pub struct PackIndexed {
    /// The pack's absolute path.
    pub path: PathBuf,
    /// The pack file's length when it was read.
    pub file_length: u64,
    /// Committed entries indexed.
    pub entries: usize,
    /// Entries of a commit whose commit record was never validated, because
    /// the file ends inside it. Not indexed.
    pub pending: usize,
    /// Where the pack is damaged, if the walk stopped before its end. What
    /// was committed before that is indexed.
    pub damage: Option<FormatError>,
}

/// What one [`rebuild`] did.
#[derive(Debug)]
pub struct IndexReport {
    /// The index file.
    pub index: PathBuf,
    /// Packs that were read, in the order they were given.
    pub packs: Vec<PackIndexed>,
    /// What was given and not indexed: the path, and why.
    pub skipped: Vec<(PathBuf, String)>,
    /// Packs the index held before that were not among those given, so
    /// their rows are gone.
    pub removed: usize,
    /// Whether the file was there and was not a usable index (another
    /// schema version), so it was started again.
    pub started_over: bool,
    /// Whether [`rebuild_observed`] stopped because its observer said so.
    /// The index was not changed: it is the file it was.
    pub cancelled: bool,
}

/// How a pack stands against the index.
#[derive(Debug, PartialEq, Eq)]
pub enum PackState {
    /// Indexed, and the file's length is what it was when it was read.
    Current {
        /// Entries the index holds for it.
        entries: usize,
    },
    /// Indexed, but the file's length has changed since.
    Stale {
        /// What the index holds for it.
        entries: usize,
        /// The file's length when it was read.
        indexed_length: u64,
        /// The file's length now.
        now: u64,
    },
    /// Not in the index.
    NotIndexed,
}

impl PackState {
    /// Whether the pack's rows can be used as they are.
    #[must_use]
    pub const fn is_current(&self) -> bool {
        matches!(self, Self::Current { .. })
    }

    fn render(&self) -> String {
        match self {
            Self::Current { entries } => format!("indexed, {entries} entries"),
            Self::Stale {
                entries,
                indexed_length,
                now,
            } => {
                let way = if *now < *indexed_length {
                    "shorter"
                } else {
                    "longer"
                };
                format!(
                    "stale: {entries} entries indexed at {indexed_length} bytes, the file is {now} bytes now ({way})"
                )
            }
            Self::NotIndexed => "not indexed".into(),
        }
    }
}

/// One pack as [`status`] found it.
#[derive(Debug)]
pub struct PackStatus {
    /// The pack's path.
    pub path: PathBuf,
    /// How it stands.
    pub state: PackState,
}

/// What one [`status`] found.
#[derive(Debug)]
pub struct StatusReport {
    /// The index file, whether or not there is one.
    pub index: PathBuf,
    /// The packs given, in order.
    pub packs: Vec<PackStatus>,
    /// Packs the index holds that were not among those given.
    pub unchecked: usize,
    /// Whether there was an index file at all.
    pub existed: bool,
}

impl StatusReport {
    /// How many packs given are not [`PackState::Current`].
    #[must_use]
    pub fn problems(&self) -> usize {
        self.packs.iter().filter(|p| !p.state.is_current()).count()
    }

    /// The report as text, one line per pack, for a tool that prints it.
    #[must_use]
    pub fn render(&self) -> String {
        let mut out = String::new();
        for pack in &self.packs {
            out.push_str(&format!(
                "{}\t{}\n",
                pack.state.render(),
                pack.path.display()
            ));
        }
        if self.unchecked > 0 {
            out.push_str(&format!(
                "{} pack{} in the index were not among those given\n",
                self.unchecked,
                if self.unchecked == 1 { "" } else { "s" }
            ));
        }
        out
    }
}

/// The packs meant by what was given: a file is itself, a folder is every
/// `.mva` directly inside it, sorted by name. The same pack given twice is
/// listed once.
///
/// Every path given must be there. A misspelled folder is an error before
/// the index is touched, not a pack that is missing: otherwise a rebuild
/// would replace a good index with what is left.
///
/// # Errors
///
/// [`IndexError::Io`] if a path given is not there or a folder cannot be
/// listed, or [`IndexError::PathNotUtf8`].
pub fn packs_in(sources: &[PathBuf]) -> Result<Vec<PathBuf>, IndexError> {
    let mut packs = Vec::new();
    for source in sources {
        if source.is_dir() {
            let mut inside = Vec::new();
            for entry in std::fs::read_dir(source)? {
                let path = entry?.path();
                if path.is_file() && path.extension().is_some_and(|ext| ext == "mva") {
                    inside.push(path);
                }
            }
            inside.sort();
            packs.extend(inside);
        } else if source.exists() {
            packs.push(source.clone());
        } else {
            return Err(IndexError::Io(io::Error::new(
                io::ErrorKind::NotFound,
                format!("there is no pack or folder at {}", source.display()),
            )));
        }
    }
    unique(packs)
}

/// Absolute paths, in the order given, each once. A pack given both
/// directly and through its folder is listed once.
fn unique(packs: Vec<PathBuf>) -> Result<Vec<PathBuf>, IndexError> {
    let mut seen = Vec::new();
    for path in packs {
        let path = absolute(&path)?;
        if !seen.contains(&path) {
            seen.push(path);
        }
    }
    Ok(seen)
}

/// The path as the index names it: absolute, with `.` and `..` resolved.
/// A file that is there is named as the system names it, so that two
/// spellings of one path (a case, a symlink) are one pack.
fn absolute(path: &Path) -> Result<PathBuf, IndexError> {
    let absolute = match std::fs::canonicalize(path) {
        Ok(found) => strip_verbatim(found),
        Err(_) => {
            let joined = if path.is_absolute() {
                path.to_path_buf()
            } else {
                std::env::current_dir()?.join(path)
            };
            strip_verbatim(clean(&joined))
        }
    };
    Ok(absolute)
}

/// `.` and `..` resolved without looking at the file system.
fn clean(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            component => out.push(component),
        }
    }
    out
}

/// Windows' `\\?\` prefix, which `canonicalize` adds, taken off.
fn strip_verbatim(path: PathBuf) -> PathBuf {
    let text = path.to_string_lossy();
    if let Some(rest) = text.strip_prefix(r"\\?\UNC\") {
        PathBuf::from(format!(r"\\{rest}"))
    } else if let Some(rest) = text.strip_prefix(r"\\?\") {
        PathBuf::from(rest)
    } else {
        path
    }
}

/// The pack's path as the key stored for it.
fn path_key(path: &Path) -> Result<String, IndexError> {
    path.to_str()
        .map(str::to_owned)
        .ok_or_else(|| IndexError::PathNotUtf8(path.to_path_buf()))
}

/// A SQLite integer as a length or offset.
fn u64_len(value: i64) -> Result<u64, IndexError> {
    u64::try_from(value).map_err(|_| IndexError::TooLarge)
}

/// A length or offset as a SQLite integer.
fn i64_len(value: u64) -> Result<i64, IndexError> {
    i64::try_from(value).map_err(|_| IndexError::TooLarge)
}

/// Makes the index hold exactly the packs given, and nothing else.
///
/// Every pack is read for its committed entries, and the index is replaced
/// in one transaction: either every pack that could be read is in, or the
/// index is as it was. A pack that cannot be read, or is the journal, is
/// skipped and reported, and does not stop the others. Entries of an
/// interrupted commit are not indexed. A damaged pack has what was
/// committed before the damage indexed, and the damage reported. No pack
/// is written to.
///
/// # Errors
///
/// If the index cannot be opened or written, or a folder cannot be listed.
/// The index is then as it was.
pub fn rebuild(
    index_path: impl AsRef<Path>,
    sources: &[PathBuf],
) -> Result<IndexReport, IndexError> {
    rebuild_observed(index_path, sources, &mut |_| true)
}

/// [`rebuild`] that reports and can be stopped.
///
/// The observer is asked before each pack, with the packs read so far
/// and how many there are. When it answers `false`, the rebuild stops
/// and **nothing is changed**: the index is written in one transaction,
/// which is rolled back, so the index is exactly the file it was, and
/// [`IndexReport::cancelled`] is set. A half-rebuilt index would look
/// like a library missing packs, which is worse than a stale one.
///
/// # Errors
///
/// What [`rebuild`] returns.
pub fn rebuild_observed(
    index_path: impl AsRef<Path>,
    sources: &[PathBuf],
    observer: &mut dyn Observe,
) -> Result<IndexReport, IndexError> {
    let index_path = index_path.as_ref();
    let packs = packs_in(sources)?;
    let mut started_over = false;
    let before: Vec<PathBuf> = match Index::open_existing(index_path) {
        Ok(Some(index)) => index.packs()?.into_iter().map(|pack| pack.path).collect(),
        // Another schema version: a cache, so it is started again.
        Err(IndexError::WrongSchema { .. }) => {
            started_over = true;
            Vec::new()
        }
        Ok(None) => Vec::new(),
        Err(err) => return Err(err),
    };
    let mut index = Index::open(index_path)?;
    let mut report = IndexReport {
        index: index_path.to_path_buf(),
        packs: Vec::new(),
        skipped: Vec::new(),
        cancelled: false,
        removed: 0,
        started_over,
    };

    let tx = index.conn.transaction()?;
    tx.execute("DELETE FROM entries", [])?;
    tx.execute("DELETE FROM packs", [])?;
    let mut insert_pack =
        tx.prepare("INSERT INTO packs (path, file_length, entry_count) VALUES (?1, ?2, ?3)")?;
    let mut insert_entry = tx.prepare(
        "INSERT INTO entries (hash, pack_id, frame_offset, payload_length, original_length, codec_id, name, name_encoding)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
    )?;
    let mut done = 0;
    let mut cancelled = false;
    for path in &packs {
        let unread = |reason: String| (path.clone(), reason);
        if !keep_going(
            observer,
            Progress {
                done,
                total: Some(packs.len()),
                current: path.display().to_string(),
            },
        ) {
            cancelled = true;
            break;
        }
        match read_pack(path) {
            Ok(read) => {
                let key = path_key(path)?;
                let id = insert_pack.insert(params![
                    key,
                    i64_len(read.file_length)?,
                    i64_len(read.rows.len() as u64)?
                ])?;
                for row in &read.rows {
                    insert_entry.execute(params![
                        row.hash,
                        id,
                        i64_len(row.frame_offset)?,
                        i64_len(row.payload_length)?,
                        i64_len(row.original_length)?,
                        row.codec_id,
                        row.name,
                        row.name_encoding
                    ])?;
                }
                report.packs.push(PackIndexed {
                    path: path.clone(),
                    file_length: read.file_length,
                    entries: read.rows.len(),
                    pending: read.pending,
                    damage: read.damage,
                });
                done += 1;
            }
            Err(PackUnread::Skip(reason)) => {
                done += 1;
                report.skipped.push(unread(reason))
            }
            Err(PackUnread::Index(err)) => return Err(err),
        }
    }
    drop(insert_entry);
    drop(insert_pack);
    if cancelled {
        // The transaction is dropped without a commit: rolled back.
        report.cancelled = true;
        report.packs.clear();
        report.skipped.clear();
        return Ok(report);
    }
    tx.commit()?;
    report.removed = before
        .iter()
        .filter(|path| !report.packs.iter().any(|read| &read.path == *path))
        .count();
    Ok(report)
}

/// One row to write for an entry.
struct EntryRow {
    hash: [u8; 32],
    block_offset: u64,
    frame_offset: u64,
    payload_length: u64,
    original_length: u64,
    codec_id: u8,
    name: Vec<u8>,
    name_encoding: u8,
}

/// One pack as it was read.
struct PackRead {
    file_length: u64,
    rows: Vec<EntryRow>,
    pending: usize,
    damage: Option<FormatError>,
}

/// Why a pack was not indexed.
enum PackUnread {
    /// The file is not a readable pack of originals. The others go on.
    Skip(String),
    /// The index's own failure. The rebuild stops, and the index is as it
    /// was.
    Index(IndexError),
}

impl From<IndexError> for PackUnread {
    fn from(err: IndexError) -> Self {
        Self::Index(err)
    }
}

/// A pack's committed entries with their offsets.
///
/// An entry counts as committed only once its commit record has been
/// validated by the walk: entries are held back until the record follows,
/// and left out if the file ends or is damaged before it does.
fn read_pack(path: &Path) -> Result<PackRead, PackUnread> {
    let mut reader = match PackReader::open(path) {
        Ok(reader) => reader,
        Err(err) => return Err(PackUnread::Skip(err.to_string())),
    };
    if reader.header().is_journal() {
        return Err(PackUnread::Skip(
            "it is the user-data journal, not a pack of originals".into(),
        ));
    }
    // Taken before the walk, so that a commit appended while it runs
    // leaves the pack stale rather than wrongly current.
    let file_length = std::fs::metadata(path).map_err(IndexError::from)?.len();
    let mut held: Vec<(u64, Entry)> = Vec::new();
    let mut rows = Vec::new();
    let mut damage = None;
    loop {
        match reader.next_item() {
            Ok(Some(Item::Entry { offset, entry })) => held.push((offset, entry)),
            Ok(Some(Item::CommitRecord { .. })) => {
                for (frame_offset, entry) in held.drain(..) {
                    rows.push(EntryRow {
                        hash: entry.original_blake3,
                        block_offset: entry.block_offset,
                        frame_offset,
                        // Read from the block's frame header below.
                        payload_length: 0,
                        original_length: entry.original_size,
                        codec_id: entry.codec.to_u8(),
                        name: entry.name,
                        name_encoding: entry.name_encoding.to_u8(),
                    });
                }
            }
            Ok(Some(_)) => {}
            Ok(None) => break,
            Err(CoreError::Format(err)) => {
                damage = Some(err);
                break;
            }
            Err(err) => return Err(PackUnread::Skip(err.to_string())),
        }
    }
    let pending = held.len();
    let walked = reader
        .contents()
        .expect("the walk has ended, at the end of the file or at the first damage");
    if rows.len() != walked.entries.len() {
        return Err(IndexError::Inconsistent(path.to_path_buf()).into());
    }

    // The length of each entry's stored bytes, from its block frame's
    // header: one short read per block.
    let mut lengths: HashMap<u64, u64> = HashMap::new();
    let mut file = File::open(path).map_err(IndexError::from)?;
    let mut header = [0u8; FRAME_HEADER_SIZE];
    for row in &mut rows {
        let length = match lengths.get(&row.block_offset) {
            Some(length) => *length,
            None => {
                file.seek(SeekFrom::Start(row.block_offset))
                    .map_err(IndexError::from)?;
                if file.read_exact(&mut header).is_err() {
                    return Err(PackUnread::Skip(format!(
                        "its block at offset {} cannot be read",
                        row.block_offset
                    )));
                }
                let header = FrameHeader::decode(&header, row.block_offset)
                    .map_err(|_| IndexError::Inconsistent(path.to_path_buf()))?;
                let length = u64::from(header.payload_len);
                lengths.insert(row.block_offset, length);
                length
            }
        };
        row.payload_length = length;
    }
    Ok(PackRead {
        file_length,
        rows,
        pending,
        damage,
    })
}

/// Compares the packs given with what the index holds. Nothing is made or
/// changed.
///
/// A pack is current while its file's length is what it was when it was
/// read. A pack in the index that was not given is counted, not checked:
/// one whose file is gone is among those, as a path that is not there
/// cannot be given.
///
/// # Errors
///
/// If the index file is there and is not one this tool can read, or a
/// folder cannot be listed.
pub fn status(
    index_path: impl AsRef<Path>,
    sources: &[PathBuf],
) -> Result<StatusReport, IndexError> {
    let index_path = index_path.as_ref();
    let packs = packs_in(sources)?;
    let index = Index::open_existing(index_path)?;
    let existed = index.is_some();
    let mut held: HashMap<PathBuf, IndexedPack> = index
        .map(|index| index.packs())
        .transpose()?
        .unwrap_or_default()
        .into_iter()
        .map(|pack| (pack.path.clone(), pack))
        .collect();
    let mut report = StatusReport {
        index: index_path.to_path_buf(),
        packs: Vec::new(),
        unchecked: 0,
        existed,
    };
    for path in packs {
        // Every pack given is there ([`packs_in`]); one that is gone by now
        // is an error, not a result.
        let now = std::fs::metadata(&path).map_err(IndexError::from)?.len();
        let state = match held.remove(&path) {
            None => PackState::NotIndexed,
            Some(pack) if now == pack.file_length => PackState::Current {
                entries: pack.entries,
            },
            Some(pack) => PackState::Stale {
                entries: pack.entries,
                indexed_length: pack.file_length,
                now,
            },
        };
        report.packs.push(PackStatus {
            path: path.clone(),
            state,
        });
    }
    report.unchecked = held.len();
    Ok(report)
}
