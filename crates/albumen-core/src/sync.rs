//! Making writes durable.
//!
//! The two-barrier commit in `writer.rs` is only as strong as these calls, so
//! they live in one place.
//!
//! # What a flush is, per platform
//!
//! | Operating system | File                          | Directory of a new file                    |
//! | ---------------- | ----------------------------- | ------------------------------------------ |
//! | Linux            | `fsync`                       | `fsync`. A failure is reported.            |
//! | Windows          | `FlushFileBuffers`            | Nothing. Best-effort by platform, see below. |
//! | macOS            | `F_FULLFSYNC`, else `fsync`   | The same, with the same fallback.          |
//!
//! [`std::fs::File::sync_all`] already does the right thing on every
//! platform. On Apple targets it calls `fcntl(F_FULLFSYNC)` rather than plain
//! `fsync` (rust-lang/rust PR 60121), which is what the specification asks
//! for.
//!
//! # When the full flush is refused
//!
//! Some volumes reject `F_FULLFSYNC`: typically exFAT and FAT USB drives and
//! network shares, which is exactly where people keep photo archives. The
//! standard library returns that error and does not fall back.
//!
//! This module does fall back, on Apple targets only, to a plain `fsync`
//! through `rustix::fs::fsync`. The fallback is **not silent**:
//! [`durable_sync`] returns [`Durability::Reduced`] with the original error,
//! and the writer keeps it so that the CLI and the report can show a
//! "reduced durability on this volume" warning. A commit is then only as
//! durable as plain `fsync` makes it, and the user is told so.
//!
//! # Flushing a directory on Windows
//!
//! Windows offers no way to flush a directory, so nothing is done there. The
//! name of a newly created pack is therefore not guaranteed to survive a
//! power loss by Albumen's own effort. It is best-effort: the operating
//! system's own journaling usually keeps it, but that is not a promise this
//! format makes.

use std::fs::File;
use std::io;
use std::path::Path;

/// How durable a flush turned out to be.
#[derive(Debug)]
pub enum Durability {
    /// The full flush the specification asks for succeeded.
    Full,
    /// The full flush was refused and a plain `fsync` was used instead.
    /// `cause` is the error the full flush returned.
    Reduced {
        /// Why the full flush was refused.
        cause: io::Error,
    },
}

/// Flushes a file's written bytes to durable storage.
///
/// Call it once before the commit record and once after.
///
/// # Errors
///
/// Whatever the operating system reports, when neither the full flush nor
/// the fallback succeeded.
pub fn durable_sync(file: &File) -> io::Result<Durability> {
    match file.sync_all() {
        Ok(()) => Ok(Durability::Full),
        Err(cause) => fallback_sync(file, cause),
    }
}

/// On Apple targets, a refused `F_FULLFSYNC` is downgraded to a plain
/// `fsync`. Anywhere else `sync_all` already is a plain `fsync`, so its
/// error stands.
#[cfg(target_vendor = "apple")]
fn fallback_sync(file: &File, cause: io::Error) -> io::Result<Durability> {
    match rustix::fs::fsync(file) {
        Ok(()) => Ok(Durability::Reduced { cause }),
        Err(err) => Err(io::Error::new(
            err.kind(),
            format!("{err}; the full flush had failed first with {cause}"),
        )),
    }
}

#[cfg(not(target_vendor = "apple"))]
fn fallback_sync(_file: &File, cause: io::Error) -> io::Result<Durability> {
    Err(cause)
}

/// Flushes the directory that holds `path`, so that a newly created file's
/// name is durable.
///
/// Does nothing on Windows, where a directory cannot be flushed and the
/// durability of a new file's name is best-effort, and when `path` has no
/// parent.
///
/// # Errors
///
/// Whatever the operating system reports, on platforms that flush
/// directories.
pub fn sync_parent_dir(path: &Path) -> io::Result<Durability> {
    #[cfg(unix)]
    {
        match path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
        {
            Some(parent) => durable_sync(&File::open(parent)?),
            None => Ok(Durability::Full),
        }
    }
    #[cfg(not(unix))]
    {
        let _ = path;
        // Best-effort: Windows cannot flush a directory.
        Ok(Durability::Full)
    }
}
