//! Checking a pack, giving the originals back, and describing a pack.
//!
//! Verification means exactly one thing: decode each entry's block, hash
//! the result with BLAKE3, and compare with the original hash recorded at
//! ingest. An entry is `ok` only if the hashes and the sizes match. Nothing
//! is reported as verified unless it is.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Duration, UNIX_EPOCH};

use albumen_codecs::codec_for;
use albumen_format::CodecId;

use crate::names::{destination_for, display_name};
use crate::sync::durable_sync;
use crate::{CoreError, PackReader};

/// The check on one entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifyEntry {
    /// The original's path as stored, for display.
    pub original_name: String,
    /// The BLAKE3 recorded when the entry was written.
    pub expected_blake3: String,
    /// The codec of the entry's block.
    pub codec: CodecId,
    /// Whether decoding reproduced the recorded hash and size.
    pub ok: bool,
    /// Why not, when `ok` is false.
    pub problem: Option<String>,
}

/// The check on a whole pack.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct VerifyReport {
    /// How many commits the pack holds.
    pub commits: u64,
    /// Every committed entry, in log order.
    pub entries: Vec<VerifyEntry>,
    /// Entries of a commit that was interrupted.
    pub pending: usize,
    /// The pack is sealed.
    pub sealed: bool,
    /// Where the log is damaged, if it is.
    pub damage: Option<String>,
}

impl VerifyReport {
    /// Whether every committed entry verified and the log is intact.
    #[must_use]
    pub fn is_healthy(&self) -> bool {
        self.damage.is_none() && self.entries.iter().all(|entry| entry.ok)
    }

    /// How many entries verified.
    #[must_use]
    pub fn verified(&self) -> usize {
        self.entries.iter().filter(|entry| entry.ok).count()
    }

    /// How many entries failed.
    #[must_use]
    pub fn failed(&self) -> usize {
        self.entries.len() - self.verified()
    }
}

/// Verifies every committed entry of a pack.
///
/// # Errors
///
/// If the pack cannot be opened. A failing entry is not an error: it is in
/// the report.
pub fn verify(pack: &Path) -> Result<VerifyReport, CoreError> {
    let mut reader = PackReader::open(pack)?;
    let contents = reader.read_to_end()?;
    let mut report = VerifyReport {
        commits: contents.commits,
        pending: contents.pending.len(),
        sealed: contents.sealed,
        damage: contents.damage.map(|err| err.to_string()),
        entries: Vec::with_capacity(contents.entries.len()),
    };
    for entry in &contents.entries {
        let expected = hex(&entry.original_blake3);
        let (ok, problem) = match restore(&mut reader, entry) {
            Ok(bytes) if bytes.len() as u64 != entry.original_size => (
                false,
                Some(format!(
                    "size is {} bytes, the entry records {}",
                    bytes.len(),
                    entry.original_size
                )),
            ),
            Ok(bytes) if blake3::hash(&bytes).as_bytes() != &entry.original_blake3 => (
                false,
                Some(format!(
                    "BLAKE3 is {}",
                    hex(blake3::hash(&bytes).as_bytes())
                )),
            ),
            Ok(_) => (true, None),
            Err(err) => (false, Some(err.to_string())),
        };
        report.entries.push(VerifyEntry {
            original_name: display_name(entry),
            expected_blake3: expected,
            codec: entry.codec,
            ok,
            problem,
        });
    }
    Ok(report)
}

/// Decodes one entry's block back into the original bytes.
pub(crate) fn restore<R: std::io::Read + std::io::Seek>(
    reader: &mut PackReader<R>,
    entry: &albumen_format::Entry,
) -> Result<Vec<u8>, CoreError> {
    let block = reader.read_block(entry)?;
    if block.codec != entry.codec {
        return Err(CoreError::Format(
            albumen_format::FormatError::InvalidEntry {
                offset: 0,
                reason: "codec differs from its block's",
            },
        ));
    }
    Ok(codec_for(block.codec).decode(&block.data)?)
}

/// One committed original, restored for viewing: the entry frame at
/// `frame_offset` in `pack`, decoded, only if the bytes match the entry's
/// recorded hash and size. That is the same proof `verify` and the
/// thumbnail renderer make; nothing is shown that has not passed it.
///
/// The whole original is held in memory.
///
/// # Errors
///
/// [`CoreError::Format`] when no entry frame starts at `frame_offset`;
/// [`CoreError::OriginalMismatch`] when the bytes do not prove out.
pub fn restore_original(pack: &Path, frame_offset: u64) -> Result<Vec<u8>, CoreError> {
    let mut reader = PackReader::open(pack)?;
    let frame = reader.frame_at(frame_offset)?;
    if frame.header.item_type != albumen_format::ItemType::Entry as u8 || frame.payload_is_head_only
    {
        return Err(CoreError::Format(
            albumen_format::FormatError::InvalidType {
                offset: frame_offset,
            },
        ));
    }
    let entry = albumen_format::Entry::decode(&frame.payload)?;
    crate::thumbs::restored(&mut reader, &entry)?.ok_or(CoreError::OriginalMismatch {
        offset: frame_offset,
    })
}

/// What an unpack did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct UnpackReport {
    /// Files written, in log order.
    pub written: Vec<PathBuf>,
    /// Entries that were not written, with why.
    pub failed: Vec<(String, String)>,
    /// Entries that could not be verified. They are never written.
    pub mismatched: Vec<String>,
}

/// Extracts every committed original from a pack into `dest`.
///
/// Each original is decoded, verified against its recorded hash, and only
/// then written, under its stored relative path. A name that would escape
/// `dest`, or that cannot be written on this platform, is refused for that
/// entry. An existing file is never overwritten.
///
/// # Errors
///
/// If the pack cannot be opened or `dest` cannot be created. A single entry
/// that cannot be written is not an error: it is in the report.
pub fn unpack(pack: &Path, dest: &Path) -> Result<UnpackReport, CoreError> {
    fs::create_dir_all(dest)?;
    let mut reader = PackReader::open(pack)?;
    let contents = reader.read_to_end()?;
    let mut report = UnpackReport::default();
    for entry in &contents.entries {
        let name = display_name(entry);
        let bytes = match restore(&mut reader, entry) {
            Ok(bytes) if bytes.len() as u64 == entry.original_size => bytes,
            Ok(_) => {
                report.mismatched.push(name.clone());
                continue;
            }
            Err(err) => {
                report.mismatched.push(format!("{name}: {err}"));
                continue;
            }
        };
        if blake3::hash(&bytes).as_bytes() != &entry.original_blake3 {
            report.mismatched.push(name.clone());
            continue;
        }
        let path = match destination_for(entry, dest) {
            Ok(path) => path,
            Err(err) => {
                report.failed.push((name.clone(), err.to_string()));
                continue;
            }
        };
        match write_new(&path, &bytes, entry) {
            Ok(()) => report.written.push(path),
            Err(err) => report
                .failed
                .push((name, format!("cannot write the file: {err}"))),
        }
    }
    Ok(report)
}

/// Writes `bytes` to a file that must not already exist, flushes it, and
/// restores the original's modification time.
pub(crate) fn write_new(
    path: &Path,
    bytes: &[u8],
    entry: &albumen_format::Entry,
) -> Result<(), CoreError> {
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        fs::create_dir_all(parent)?;
    }
    let mut file = OpenOptions::new().write(true).create_new(true).open(path)?;
    file.write_all(bytes)?;
    durable_sync(&file)?;
    file.set_times(modification_time(entry))?;
    Ok(())
}

pub(crate) fn modification_time(entry: &albumen_format::Entry) -> std::fs::FileTimes {
    // Seconds and nanoseconds since the epoch, as the entry records them.
    // A time the platform cannot represent is left at the epoch.
    let nanos = entry.modified_nanos;
    let modified = if entry.modified_secs >= 0 {
        UNIX_EPOCH.checked_add(Duration::new(entry.modified_secs as u64, nanos))
    } else {
        let back = Duration::new(
            entry.modified_secs.unsigned_abs() - 1,
            1_000_000_000 - nanos,
        );
        UNIX_EPOCH.checked_sub(back)
    };
    std::fs::FileTimes::new().set_modified(modified.unwrap_or(UNIX_EPOCH))
}

/// Renders a pack's health as text.
///
/// # Errors
///
/// If the pack cannot be opened.
pub fn report(pack: &Path) -> Result<String, CoreError> {
    let verified = verify(pack)?;
    let mut out = String::new();
    out.push_str(&format!("pack:    {}\n", pack.display()));
    out.push_str(&format!("commits: {}\n", verified.commits));
    out.push_str(&format!(
        "entries: {} ({} verified, {} failed)\n",
        verified.entries.len(),
        verified.verified(),
        verified.failed()
    ));
    if verified.pending > 0 {
        out.push_str(&format!(
            "pending: {} entries of an interrupted commit (not committed, not verified)\n",
            verified.pending
        ));
    }
    if verified.sealed {
        out.push_str("sealed:  yes, nothing may be appended\n");
    }
    match &verified.damage {
        Some(damage) => out.push_str(&format!(
            "damage:  {damage}. Run `albumen recover` to extract what follows it.\n"
        )),
        None => out.push_str("damage:  none\n"),
    }
    let mut by_codec: Vec<(CodecId, usize)> = Vec::new();
    for entry in &verified.entries {
        match by_codec.iter_mut().find(|(codec, _)| *codec == entry.codec) {
            Some((_, count)) => *count += 1,
            None => by_codec.push((entry.codec, 1)),
        }
    }
    for (codec, count) in by_codec {
        out.push_str(&format!("codec {codec}: {count} entries\n"));
    }
    for entry in verified.entries.iter().filter(|e| !e.ok) {
        let problem = entry.problem.as_deref().unwrap_or("unknown");
        out.push_str(&format!(
            "FAILED   {} ({}): {problem}\n",
            entry.original_name, entry.codec
        ));
        out.push_str(&format!(
            "         expected BLAKE3 {}\n",
            entry.expected_blake3
        ));
    }
    out.push_str(if verified.is_healthy() {
        "result:  healthy\n"
    } else {
        "result:  NOT healthy. Keep every copy you have.\n"
    });
    Ok(out)
}

/// A hash as lowercase hex.
fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::restore_original;
    use crate::ingest::{collect, ingest, IngestOptions};
    use std::path::PathBuf;

    /// A fresh folder, removed when the guard drops.
    struct Dir(PathBuf);

    impl Dir {
        fn new(tag: &str) -> Self {
            let path = std::env::temp_dir().join(format!(
                "albumen-restore-{tag}-{}-{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .expect("clock")
                    .as_nanos()
            ));
            std::fs::create_dir_all(&path).expect("make the folder");
            Self(path)
        }
    }

    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// The first entry frame's offset, and the first block frame's.
    fn frames(pack: &std::path::Path) -> Option<(u64, u64)> {
        let mut reader = crate::PackReader::open(pack).expect("open");
        let (mut entry, mut block) = (None, None);
        while let Some(item) = reader.next_item().expect("walk") {
            match item {
                crate::Item::Entry { offset, .. } => entry = entry.or(Some(offset)),
                crate::Item::Block { offset, .. } => block = block.or(Some(offset)),
                _ => {}
            }
        }
        Some((entry?, block?))
    }

    #[test]
    fn an_original_comes_back_by_its_entry_offset_and_nothing_else_does() {
        let dir = Dir::new("ok");
        let original = b"the bytes of a photograph";
        std::fs::write(dir.0.join("a.txt"), original).expect("write the input");
        let pack = dir.0.join("p.mva");
        let mut items = Vec::new();
        collect(&dir.0.join("a.txt"), &pack, &mut items, &mut Vec::new());
        ingest(&pack, &items, IngestOptions::default()).expect("ingest");

        let (offset, _) = frames(&pack).expect("read");
        assert!(offset > albumen_format::FILE_HEADER_SIZE as u64);

        let back = restore_original(&pack, offset).expect("restored");
        assert_eq!(back, original);

        // Not an entry frame: the file header is not one.
        let err = restore_original(&pack, albumen_format::FILE_HEADER_SIZE as u64)
            .expect_err("the first frame is a block, not an entry");
        assert!(matches!(err, crate::CoreError::Format(_)), "{err}");
        // Past the end.
        assert!(restore_original(&pack, 1 << 40).is_err());
    }

    #[test]
    fn an_original_that_no_longer_proves_out_is_refused_not_shown() {
        let dir = Dir::new("torn");
        std::fs::write(dir.0.join("a.txt"), b"0123456789").expect("write the input");
        let pack = dir.0.join("p.mva");
        let mut items = Vec::new();
        collect(&dir.0.join("a.txt"), &pack, &mut items, &mut Vec::new());
        ingest(&pack, &items, IngestOptions::default()).expect("ingest");

        let (offset, block) = frames(&pack).expect("read");
        let mut bytes = std::fs::read(&pack).expect("read the pack");
        // Flip one byte of the block's data: the frame checksum catches it
        // before anything is decoded.
        bytes[block as usize + albumen_format::FRAME_HEADER_SIZE] ^= 0x01;
        std::fs::write(&pack, &bytes).expect("damage the pack");

        let err = restore_original(&pack, offset).expect_err("a damaged block");
        assert!(
            matches!(err, crate::CoreError::Format(_))
                || matches!(err, crate::CoreError::OriginalMismatch { .. }),
            "{err}"
        );
    }
}
