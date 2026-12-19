//! Making writes durable.
//!
//! The two-barrier commit in `writer.rs` is only as strong as these calls, so
//! they live in one place.
//!
//! | Operating system | What this module does        | What the spec asks for |
//! | ---------------- | ---------------------------- | ---------------------- |
//! | Linux            | `fsync` on the file          | `fsync` on the file and on a created or renamed file's directory. Both done. |
//! | Windows          | `FlushFileBuffers`           | `FlushFileBuffers`. A directory cannot be flushed; nothing is done. |
//! | macOS            | plain `fsync`                | **`F_FULLFSYNC`. Not done.** See below. |
//!
//! # Open: macOS needs `F_FULLFSYNC`
//!
//! On macOS, Rust's [`std::fs::File::sync_all`] issues a plain `fsync`, which
//! only empties a drive's write cache when the drive chooses to. The spec
//! requires `F_FULLFSYNC`. Issuing it means calling `fcntl` through FFI,
//! which is `unsafe`, and this crate is `#![forbid(unsafe_code)]`. No safe,
//! permissively licensed wrapper was found (`rustix` 1.1.6 does not have
//! one). Until that is decided, a commit on macOS is weaker than on Linux
//! and Windows. See ADR 0002, "What a flush must be".

use std::fs::File;
use std::io;
use std::path::Path;

/// Flushes a file's written bytes to durable storage.
///
/// Call it once before the commit record and once after.
///
/// # Errors
///
/// Whatever the operating system reports.
pub fn durable_sync(file: &File) -> io::Result<()> {
    file.sync_all()
}

/// Flushes the directory that holds `path`, so that a newly created file's
/// name is durable.
///
/// Does nothing on Windows, where a directory cannot be flushed, and when
/// `path` has no parent.
///
/// # Errors
///
/// Whatever the operating system reports, on platforms that flush
/// directories.
pub fn sync_parent_dir(path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        match path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
        {
            Some(parent) => File::open(parent)?.sync_all(),
            None => Ok(()),
        }
    }
    #[cfg(not(unix))]
    {
        let _ = path;
        Ok(())
    }
}
