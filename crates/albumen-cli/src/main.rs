//! `albumen`: command-line interface for the `.mva` format.
//!
//! `pack` adds originals to a pack, `unpack` gives them back, `verify`
//! checks that every entry still decodes to its recorded hash, `recover`
//! extracts what it can from a damaged pack, `report` describes a pack's
//! health, `journal` keeps the user's own work (tags, favorites,
//! captions, albums) in the one file that cannot be rebuilt, and
//! `thumbnails` makes and inspects the 256 px previews beside a pack, and
//! `index` makes and inspects the library's SQLite index, a cache of what
//! the packs hold.
//!
//! Exit status: `0` when everything asked for succeeded, `1` when anything
//! was skipped, failed, or did not verify, `2` for a command-line error.
//! Warnings go to standard error, results to standard output.

#![forbid(unsafe_code)]

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use albumen_core::{
    ingest, report, unpack, verify, IngestItem, IngestOptions, NotWritable, UserState,
};
use albumen_format::{EXTENSION, FORMAT_VERSION};
use clap::{Parser, Subcommand};

#[derive(Debug, Parser)]
#[command(
    name = "albumen",
    version,
    about = "Lossless photo archive (.mva) tool. Pre-alpha: experimental format, always keep your original files."
)]
struct Cli {
    /// The library folder for this run, in place of the default
    /// (`Albumen` inside the OS's Documents folder, ADR 0008). It decides
    /// only what is used when a file is not named.
    #[arg(long, global = true, value_name = "DIR")]
    library: Option<PathBuf>,
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Add files to a .mva pack. Input files are never modified.
    Pack {
        /// Pack to write to. Created if it does not exist. When it is full,
        /// the next one is started beside it: `name-1.mva`, `name-2.mva`.
        pack: PathBuf,
        /// Files or directories to add. A directory is added whole, under
        /// its own name.
        #[arg(required = true)]
        inputs: Vec<PathBuf>,
        /// Start the next pack once the current one has grown past this many
        /// bytes (default 64 MiB).
        #[arg(long, value_name = "BYTES")]
        target_size: Option<u64>,
    },
    /// Extract originals from a .mva pack, bit-for-bit. Never overwrites a file.
    Unpack {
        /// Pack to read from.
        pack: PathBuf,
        /// Directory to write into.
        out: PathBuf,
    },
    /// Check that every entry decodes to its recorded BLAKE3 hash.
    Verify {
        /// Pack to check.
        pack: PathBuf,
    },
    /// Extract every original that can be recovered from a damaged pack.
    ///
    /// Writes only files that decode to their recorded hash. Files found
    /// after the damage are marked: their commit could not be verified.
    Recover {
        /// Pack to read from.
        pack: PathBuf,
        /// Directory to write into.
        out: PathBuf,
        /// Skip frames of a kind this tool does not know, instead of
        /// stopping. They may one day mean an entry was deleted, so deleted
        /// entries could come back.
        #[arg(long)]
        ignore_critical: bool,
    },
    /// Print a health report for a pack.
    Report {
        /// Pack to report on.
        pack: PathBuf,
    },
    /// Keep the user's own work: tags, favorites, captions and albums.
    ///
    /// It lives in one journal file, which cannot be rebuilt and must be
    /// backed up. Every change is made durable before the command returns.
    Journal {
        /// The journal file. With no file named, `journal.mva` in the
        /// library folder (see --library).
        #[arg(value_name = "JOURNAL")]
        journal: Option<PathBuf>,
        #[command(subcommand)]
        command: JournalCommand,
    },
    /// Make and inspect a pack's thumbnails.
    ///
    /// They live in `<pack>.thumbs` beside the pack, as 256 px WebP images,
    /// and are only a cache: the file can be deleted and built again from
    /// the originals. The pack itself is never written to.
    Thumbnails {
        /// The pack whose thumbnails are meant.
        #[arg(value_name = "PACK")]
        pack: PathBuf,
        #[command(subcommand)]
        command: ThumbnailsCommand,
    },
    /// Make and inspect the library's index.
    ///
    /// The index is one SQLite file in the library folder that lists what
    /// the packs hold. It is only a cache: it can be deleted and built
    /// again from the packs, and it holds none of the user's own work. The
    /// packs are never written to.
    Index {
        /// The index file. With no file named, `index.sqlite` in the
        /// library folder (see --library).
        #[arg(value_name = "INDEX")]
        index: Option<PathBuf>,
        #[command(subcommand)]
        command: IndexCommand,
    },
    /// Print where the library's files are, and what decided each path:
    /// the default in Documents, --library, or a file named on the
    /// command line. Makes nothing.
    Where,
    /// Print version information.
    Version,
}

#[derive(Debug, Subcommand)]
enum IndexCommand {
    /// Make the index hold exactly the packs given: each file, or every
    /// `.mva` directly inside each folder. A pack that cannot be read is
    /// skipped and reported. What was in the index before is replaced.
    Rebuild {
        /// The packs or folders of packs to index.
        #[arg(value_name = "PACK_OR_FOLDER", required = true)]
        sources: Vec<PathBuf>,
    },
    /// Say for each pack given whether the index is up to date with it.
    /// Nothing is created or changed. A pack is stale when its file's
    /// length has changed since it was indexed.
    Status {
        /// The packs or folders of packs to check.
        #[arg(value_name = "PACK_OR_FOLDER", required = true)]
        sources: Vec<PathBuf>,
    },
    /// Print entries the index holds, one per line. Without any of the
    /// filters, every entry in pack order; with one, only entries whose
    /// camera wrote a date taken, in date order, oldest first, passing
    /// the filter. Nothing is created or changed.
    List {
        /// Only entries with a date taken, sorted by it.
        #[arg(long)]
        taken: bool,
        /// Only entries whose camera's make or model holds this text,
        /// compared exactly. Implies --taken.
        #[arg(long, value_name = "TEXT")]
        camera: Option<String>,
        /// Only entries taken on or after this date, `YYYY-MM-DD`.
        /// Implies --taken.
        #[arg(long, value_name = "DATE")]
        from: Option<String>,
        /// Only entries taken on or before this date, `YYYY-MM-DD`.
        /// Implies --taken.
        #[arg(long, value_name = "DATE")]
        to: Option<String>,
    },
    /// Print the entries whose stored name holds the text, as bytes,
    /// compared exactly: `Paris` does not find `paris`. Nothing is
    /// created or changed.
    Search {
        /// The text to find in the name.
        #[arg(value_name = "TEXT")]
        text: String,
    },
    /// Say where an original named by its BLAKE3 hash is stored, and what
    /// it is. When several indexed packs hold the same hash, the lowest
    /// pack path wins, and the others are counted.
    Find {
        /// The original's BLAKE3 hash, 64 hexadecimal characters.
        #[arg(value_name = "HASH")]
        original: String,
    },
    /// Fill the index's photo metadata from the originals in the packs
    /// given: dimensions, orientation, date taken, camera make and model,
    /// read from each original's own header after its hash has been
    /// proved. A hash that already has a row is skipped; `--again` reads
    /// it again. A Lepton-compressed original is fully decoded for this,
    /// which takes a fraction of a second per photo.
    Photos {
        /// The packs or folders of packs to read.
        #[arg(value_name = "PACK_OR_FOLDER", required = true)]
        sources: Vec<PathBuf>,
        /// Extract again, for originals that already have a row.
        #[arg(long)]
        again: bool,
    },
}

#[derive(Debug, Subcommand)]
enum JournalCommand {
    /// Print what the journal holds, and remind that it must be backed up.
    Show,
    /// Copy the journal to a file. Never overwrites one.
    Export {
        /// Where to write the copy.
        out: PathBuf,
    },
    /// Write the journal's committed state as a readable text file, so
    /// that your work can be read without Albumen. Never overwrites one.
    /// An export of a damaged journal describes only what was committed
    /// before the damage, and says so.
    ExportText {
        /// Where to write the text.
        out: PathBuf,
    },
    /// Rewrite the journal to hold only the current state, dropping the
    /// history of changes. The new journal is written beside this one,
    /// checked against the state it was written from, and only then
    /// replaces it; until then this journal is left whole. A journal that
    /// is damaged, or ends in an interrupted change, is refused.
    Compact,
    /// Tag an original, named by its BLAKE3 hash.
    Tag {
        /// The original's BLAKE3 hash, 64 hexadecimal characters.
        #[arg(value_name = "HASH")]
        original: String,
        /// The tag. Compared exactly: `Paris` and `paris` are two tags.
        #[arg(value_name = "TAG")]
        text: String,
    },
    /// Remove a tag from an original.
    Untag {
        /// The original's BLAKE3 hash.
        #[arg(value_name = "HASH")]
        original: String,
        /// The tag.
        #[arg(value_name = "TAG")]
        text: String,
    },
    /// Mark an original as a favorite.
    Favorite {
        /// The original's BLAKE3 hash.
        #[arg(value_name = "HASH")]
        original: String,
    },
    /// Unmark an original as a favorite.
    Unfavorite {
        /// The original's BLAKE3 hash.
        #[arg(value_name = "HASH")]
        original: String,
    },
    /// Set an original's caption. With no text, remove the caption.
    Caption {
        /// The original's BLAKE3 hash.
        #[arg(value_name = "HASH")]
        original: String,
        /// The caption.
        #[arg(value_name = "TEXT")]
        text: Option<String>,
    },
    /// Create an empty album and print its ID.
    Album {
        /// The album's name.
        #[arg(value_name = "NAME")]
        name: String,
    },
    /// Remove an album, and its members with it.
    AlbumDelete {
        /// The album's ID.
        #[arg(value_name = "ID")]
        album: u64,
    },
    /// Add an original to an album.
    AlbumAdd {
        /// The album's ID.
        #[arg(value_name = "ID")]
        album: u64,
        /// The original's BLAKE3 hash.
        #[arg(value_name = "HASH")]
        original: String,
    },
    /// Take an original out of an album.
    AlbumRemove {
        /// The album's ID.
        #[arg(value_name = "ID")]
        album: u64,
        /// The original's BLAKE3 hash.
        #[arg(value_name = "HASH")]
        original: String,
    },
}

#[derive(Debug, Subcommand)]
enum ThumbnailsCommand {
    /// Make the thumbnails the pack is missing. Entries that are not
    /// images, or not an image this tool decodes, are listed and skipped.
    Build {
        /// Make every thumbnail again, the ones already there too.
        #[arg(long)]
        again: bool,
    },
    /// Say what the sidecar holds. Nothing is created or changed.
    Status,
    /// Write one thumbnail to a file. Never overwrites a file.
    Extract {
        /// The original's BLAKE3 hash.
        #[arg(value_name = "HASH")]
        original: String,
        /// Where to write the WebP image.
        #[arg(value_name = "FILE")]
        out: PathBuf,
    },
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    match &cli.command {
        None | Some(Command::Version) => {
            println!("albumen {}", env!("CARGO_PKG_VERSION"));
            println!(
                "format  .{FORMAT_VERSION} ({EXTENSION}), experimental: no stability guarantee"
            );
            // Whether this build can decode HEIC, HEIF and AVIF for
            // thumbnails (ADR 0009). Compile-time fact, always honest.
            #[cfg(feature = "heic")]
            let heic = "enabled";
            #[cfg(not(feature = "heic"))]
            let heic = "disabled (thumbnails are made from JPEG, PNG, GIF, WebP, BMP and TIFF; build with --features heic to add HEIC, HEIF and AVIF)";
            println!("heic    {heic}");
            ExitCode::SUCCESS
        }
        Some(command) => match run(&cli, command) {
            Ok(code) => code,
            Err(err) => {
                eprintln!("albumen: {err}");
                if let albumen_core::CoreError::NotWritable(NotWritable::NeedsRecovery { .. }) = err
                {
                    eprintln!(
                        "albumen: the pack was not modified. Nothing was lost by this command."
                    );
                }
                ExitCode::FAILURE
            }
        },
    }
}

/// The library folder this run resolves to: `--library DIR` when given,
/// else `Albumen` inside the OS's Documents folder (ADR 0008). The OS
/// giving no Documents folder is not an error to hide: the command asks
/// for an explicit path instead.
fn library_folder(cli: &Cli) -> Result<(PathBuf, String), albumen_core::CoreError> {
    if let Some(folder) = &cli.library {
        return Ok((folder.clone(), format!("--library {}", folder.display())));
    }
    match dirs::document_dir() {
        Some(documents) => Ok((
            documents.join("Albumen"),
            "the default, Albumen inside your Documents folder".into(),
        )),
        None => Err(problem(
            "the OS gives no Documents folder, so there is no default library folder. Name the file explicitly, or pass --library DIR.".into(),
        )),
    }
}

/// The file to use for a journal or index command: the one named on the
/// command line, or the library folder's. Returns the path and what
/// decided it.
fn resolve(
    cli: &Cli,
    given: &Option<PathBuf>,
    file_name: &str,
) -> Result<(PathBuf, String), albumen_core::CoreError> {
    if let Some(path) = given {
        return Ok((path.clone(), "named on the command line".into()));
    }
    let (folder, source) = library_folder(cli)?;
    Ok((folder.join(file_name), format!("{source} ({file_name})")))
}

fn run(cli: &Cli, command: &Command) -> Result<ExitCode, albumen_core::CoreError> {
    match command {
        Command::Pack {
            pack,
            inputs,
            target_size,
        } => run_pack(pack, inputs, *target_size),
        Command::Unpack { pack, out } => run_unpack(pack, out),
        Command::Verify { pack } => run_verify(pack),
        Command::Recover {
            pack,
            out,
            ignore_critical,
        } => run_recover(pack, out, *ignore_critical),
        Command::Report { pack } => {
            print!("{}", report(pack)?);
            // The text says NOT healthy; the exit status must agree.
            Ok(if verify(pack)?.is_healthy() {
                ExitCode::SUCCESS
            } else {
                ExitCode::FAILURE
            })
        }
        Command::Journal { journal, command } => {
            let (journal, _) = resolve(cli, journal, "journal.mva")?;
            run_journal(&journal, command)
        }
        Command::Thumbnails { pack, command } => run_thumbnails(pack, command),
        Command::Index { index, command } => {
            let (index, _) = resolve(cli, index, "index.sqlite")?;
            run_index(&index, command)
        }
        Command::Where => run_where(cli),
        Command::Version => Ok(ExitCode::SUCCESS),
    }
}

fn run_thumbnails(
    pack: &Path,
    command: &ThumbnailsCommand,
) -> Result<ExitCode, albumen_core::CoreError> {
    let sidecar = albumen_core::sidecar_path(pack);
    match command {
        ThumbnailsCommand::Status => {
            let store = albumen_core::ThumbStore::open_existing(&sidecar)?;
            println!("pack:    {}", pack.display());
            match store {
                None => println!(
                    "thumbs:  none yet beside it ({}). The pack is complete without them; `albumen thumbnails {} build` makes them.",
                    sidecar.display(),
                    pack.display()
                ),
                Some(store) => {
                    let contents = albumen_core::PackReader::open(pack)?.read_to_end()?;
                    let covered = contents
                        .entries
                        .iter()
                        .filter(|entry| store.contains(&entry.original_blake3))
                        .count();
                    println!(
                        "thumbs:  {} in {} ({} bytes): {} of the pack's {} committed originals have one",
                        store.len(),
                        sidecar.display(),
                        store.file_len(),
                        covered,
                        contents.entries.len()
                    );
                    if store.records() != store.len() {
                        println!(
                            "         {} records, some superseded by a later one for the same original",
                            store.records()
                        );
                    }
                    if store.file_len() > store.valid_len() {
                        eprintln!(
                            "albumen: {} ends in {} bytes of an unfinished record. They are ignored, and cut off at the next `build`.",
                            sidecar.display(),
                            store.file_len() - store.valid_len()
                        );
                    }
                }
            }
            Ok(ExitCode::SUCCESS)
        }
        ThumbnailsCommand::Build { again } => {
            // Before anything is created beside it: a pack that is not
            // there gets no sidecar.
            if !pack.exists() {
                return Err(problem(format!("there is no pack at {}", pack.display())));
            }
            let mut store = albumen_core::ThumbStore::open(&sidecar)?;
            let report = albumen_core::rebuild_thumbnails(pack, &mut store, *again)?;
            // Nothing may have been appended, and a torn tail must not
            // outlive the run that looked at it.
            store.make_whole()?;
            store.flush()?;
            let (replaced, cut, held) = (store.replaced(), store.cut(), store.len());
            // A run that made every thumbnail again has superseded every
            // record it had: leave only the last one for each original.
            let compacted = if *again {
                drop(store);
                Some(albumen_core::ThumbStore::compact(&sidecar)?)
            } else {
                None
            };
            // Warnings first, then the result, as everywhere in this tool.
            if replaced {
                eprintln!(
                    "albumen: {} was not a thumbnail file. It was replaced by an empty one.",
                    sidecar.display()
                );
            }
            if let Some(cut) = cut {
                eprintln!(
                    "albumen: NOTE: {} ended in {cut} bytes of an unfinished record. They were cut off. Nothing in this file is irreplaceable.",
                    sidecar.display()
                );
            }
            for name in &report.not_images {
                eprintln!(
                    "albumen: no thumbnail, not a JPEG, PNG, GIF, WebP, BMP or TIFF image: {name}"
                );
            }
            for (name, reason) in &report.failed {
                eprintln!("albumen: FAILED, no thumbnail made for {name}: {reason}");
            }
            if let Some(compact) = compacted {
                println!(
                    "{} compacted: {} bytes to {} ({} thumbnails)",
                    sidecar.display(),
                    compact.before,
                    compact.after,
                    compact.kept
                );
            }
            println!(
                "thumbnails {}: {} made, {} already there, {} not images, {} failed ({} in {})",
                pack.display(),
                report.made,
                report.present,
                report.not_images.len(),
                report.failed.len(),
                held,
                sidecar.display()
            );
            Ok(if report.failed.is_empty() {
                ExitCode::SUCCESS
            } else {
                ExitCode::FAILURE
            })
        }
        ThumbnailsCommand::Extract { original, out } => {
            let hash = parse_hash(original)?;
            let Some(mut store) = albumen_core::ThumbStore::open_existing(&sidecar)? else {
                return Err(problem(format!(
                    "there is no thumbnail file at {}. Run `albumen thumbnails {} build` first.",
                    sidecar.display(),
                    pack.display()
                )));
            };
            let Some(image) = store.get(&hash)? else {
                return Err(problem(format!(
                    "no thumbnail for {} in {}. Run `albumen thumbnails {} build`.",
                    hex(&hash),
                    sidecar.display(),
                    pack.display()
                )));
            };
            write_new_file(out, &image)?;
            println!(
                "thumbnail {}: {} bytes written to {}",
                hex(&hash),
                image.len(),
                out.display()
            );
            Ok(ExitCode::SUCCESS)
        }
    }
}

/// Writes bytes to a file that must not already exist, and flushes it.
fn write_new_file(out: &Path, bytes: &[u8]) -> Result<(), albumen_core::CoreError> {
    if let Some(parent) = out.parent().filter(|p| !p.as_os_str().is_empty()) {
        fs::create_dir_all(parent)?;
    }
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(out)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    Ok(())
}

fn run_index(index: &Path, command: &IndexCommand) -> Result<ExitCode, albumen_core::CoreError> {
    match command {
        IndexCommand::Rebuild { sources } => {
            // The library folder is made on the first change, as for the
            // journal; the index itself makes no folder.
            if let Some(parent) = index.parent().filter(|p| !p.as_os_str().is_empty()) {
                fs::create_dir_all(parent)?;
            }
            let report = albumen_core::rebuild_index(index, sources)?;
            // Warnings first, then the result, as everywhere in this tool.
            if report.started_over {
                eprintln!(
                    "albumen: {} was an index of another schema version. It was started again; nothing is lost, an index is only a cache.",
                    index.display()
                );
            }
            for (path, reason) in &report.skipped {
                eprintln!(
                    "albumen: SKIPPED, not indexed: {}: {reason}",
                    path.display()
                );
            }
            for pack in &report.packs {
                if pack.pending > 0 {
                    eprintln!(
                        "albumen: {} ends inside a commit: {} entries of it are not indexed. Opening the pack for writing repairs its tail.",
                        pack.path.display(),
                        pack.pending
                    );
                }
                if let Some(damage) = &pack.damage {
                    eprintln!(
                        "albumen: {} is damaged at {damage}. What was committed before that is indexed; run `albumen report` on it.",
                        pack.path.display()
                    );
                }
            }
            if report.removed > 0 {
                eprintln!(
                    "albumen: {} pack{} the index held before were not among those given, and are no longer in it",
                    report.removed,
                    if report.removed == 1 { "" } else { "s" }
                );
            }
            for pack in &report.packs {
                println!(
                    "{}: {} entries, {} bytes",
                    pack.path.display(),
                    pack.entries,
                    pack.file_length
                );
            }
            let entries: usize = report.packs.iter().map(|pack| pack.entries).sum();
            println!(
                "index {}: {} packs, {} entries, {} skipped",
                index.display(),
                report.packs.len(),
                entries,
                report.skipped.len()
            );
            let damaged = report
                .packs
                .iter()
                .filter(|pack| pack.damage.is_some())
                .count();
            Ok(if report.skipped.is_empty() && damaged == 0 {
                ExitCode::SUCCESS
            } else {
                ExitCode::FAILURE
            })
        }
        IndexCommand::Status { sources } => {
            let report = albumen_core::index_status(index, sources)?;
            if !report.existed {
                eprintln!(
                    "albumen: there is no index at {}. Run `albumen index {} rebuild <pack or folder>`.",
                    index.display(),
                    index.display()
                );
            }
            if report.unchecked > 0 {
                eprintln!(
                    "albumen: {} pack{} in the index were not among those given, and were not checked",
                    report.unchecked,
                    if report.unchecked == 1 { "" } else { "s" }
                );
            }
            print!("{}", report.render());
            println!(
                "index {}: {} of {} packs up to date",
                index.display(),
                report.packs.len() - report.problems(),
                report.packs.len()
            );
            Ok(if report.problems() == 0 && report.existed {
                ExitCode::SUCCESS
            } else {
                ExitCode::FAILURE
            })
        }
        IndexCommand::List {
            taken,
            camera,
            from,
            to,
        } => {
            let Some(store) = albumen_core::Index::open_existing(index)? else {
                return Err(problem(format!(
                    "there is no index at {}. Run `albumen index {} rebuild <pack or folder>` first.",
                    index.display(),
                    index.display()
                )));
            };
            // A filter is about the date taken, so any of them sorts by
            // it, not only --taken itself.
            let taken = *taken || camera.is_some() || from.is_some() || to.is_some();
            if taken {
                for date in [from.as_ref(), to.as_ref()].into_iter().flatten() {
                    let bytes = date.as_bytes();
                    let shaped = bytes.len() == 10
                        && bytes[0..4].iter().all(u8::is_ascii_digit)
                        && bytes[4] == b'-'
                        && bytes[5..7].iter().all(u8::is_ascii_digit)
                        && bytes[7] == b'-'
                        && bytes[8..10].iter().all(u8::is_ascii_digit);
                    if !shaped {
                        return Err(problem(format!(
                            "{date} is not a date: YYYY-MM-DD expected, like 2024-12-31"
                        )));
                    }
                }
                let entries = store.dated(albumen_core::DatedFilter {
                    camera: camera.as_deref(),
                    from: from.as_deref(),
                    to: to.as_deref(),
                })?;
                for (entry, taken_at) in &entries {
                    println!(
                        "{}  {}  {} bytes  {}  in {}",
                        taken_at,
                        hex(&entry.hash),
                        entry.original_length,
                        String::from_utf8_lossy(&entry.name),
                        entry.pack.display()
                    );
                }
                println!(
                    "index {}: {} of {} entries have a date taken, oldest first{}",
                    index.display(),
                    entries.len(),
                    store.len()?,
                    if camera.is_some() || from.is_some() || to.is_some() {
                        ", filtered"
                    } else {
                        ""
                    }
                );
            } else {
                let entries = store.entries()?;
                let packs = store.packs()?.len();
                for entry in &entries {
                    println!(
                        "{}  {} bytes  {}  codec {} at offset {} in {}",
                        hex(&entry.hash),
                        entry.original_length,
                        String::from_utf8_lossy(&entry.name),
                        entry.codec_id,
                        entry.frame_offset,
                        entry.pack.display()
                    );
                }
                println!(
                    "index {}: {} entries in {} pack{}",
                    index.display(),
                    entries.len(),
                    packs,
                    if packs == 1 { "" } else { "s" }
                );
            }
            Ok(ExitCode::SUCCESS)
        }
        IndexCommand::Search { text } => {
            let Some(store) = albumen_core::Index::open_existing(index)? else {
                return Err(problem(format!(
                    "there is no index at {}. Run `albumen index {} rebuild <pack or folder>` first.",
                    index.display(),
                    index.display()
                )));
            };
            let entries = store.search_names(text.as_bytes())?;
            for entry in &entries {
                println!(
                    "{}  {} bytes  {}  codec {} at offset {} in {}",
                    hex(&entry.hash),
                    entry.original_length,
                    String::from_utf8_lossy(&entry.name),
                    entry.codec_id,
                    entry.frame_offset,
                    entry.pack.display()
                );
            }
            println!(
                "index {}: {} entr{} with {} in the name",
                index.display(),
                entries.len(),
                if entries.len() == 1 { "y" } else { "ies" },
                text
            );
            Ok(ExitCode::SUCCESS)
        }
        IndexCommand::Find { original } => {
            let Some(store) = albumen_core::Index::open_existing(index)? else {
                return Err(problem(format!(
                    "there is no index at {}. Run `albumen index {} rebuild <pack or folder>` first.",
                    index.display(),
                    index.display()
                )));
            };
            let hash = parse_hash(original)?;
            let Some(entry) = store.lookup(&hash)? else {
                eprintln!(
                    "albumen: {} is in no indexed pack. If it was packed after the last rebuild, run `albumen index {} rebuild`.",
                    hex(&hash),
                    index.display()
                );
                return Ok(ExitCode::FAILURE);
            };
            println!(
                "{}: {} ({} bytes, {} bytes stored, codec {}) in {} at offset {}",
                hex(&hash),
                String::from_utf8_lossy(&entry.name),
                entry.original_length,
                entry.payload_length,
                codec_name(entry.codec_id),
                entry.pack.display(),
                entry.frame_offset
            );
            // The metadata the photos command filled in, when it did.
            if let Some(photo) = store.photo(&hash)? {
                let dimensions = photo
                    .width
                    .zip(photo.height)
                    .map(|(width, height)| format!("{width}x{height}"))
                    .unwrap_or_else(|| "unknown dimensions".into());
                let orientation = photo
                    .orientation
                    .map(|o| format!(", orientation {o}"))
                    .unwrap_or_default();
                let taken = photo
                    .taken_at
                    .as_deref()
                    .map(|t| format!(", taken {t}"))
                    .unwrap_or_else(|| ", no date taken".into());
                let camera = match (&photo.camera_make, &photo.camera_model) {
                    (Some(make), Some(model)) => format!(" {make} {model};"),
                    (Some(make), None) => format!(" {make};"),
                    (None, Some(model)) => format!(" model {model};"),
                    (None, None) => String::new(),
                };
                println!("{dimensions}{orientation}{taken};{camera} no GPS is recorded");
            }
            if entry.copies > 1 {
                eprintln!(
                    "albumen: {} of the packs indexed hold this hash; this is the one with the lowest path",
                    entry.copies
                );
            }
            Ok(ExitCode::SUCCESS)
        }
        IndexCommand::Photos { sources, again } => {
            let report = albumen_core::index_photos(index, sources, *again)?;
            // Warnings first, then the result, as everywhere in this tool.
            for (path, reason) in &report.skipped {
                eprintln!(
                    "albumen: SKIPPED, no metadata read: {}: {reason}",
                    path.display()
                );
            }
            for pack in &report.packs {
                if let Some(damage) = &pack.damage {
                    eprintln!(
                        "albumen: {} is damaged at {damage}. What was committed before that has been handled; run `albumen report` on it.",
                        pack.path.display()
                    );
                }
                for (name, reason) in &pack.failed {
                    eprintln!("albumen: FAILED, no metadata for {name}: {reason}");
                }
            }
            for pack in &report.packs {
                println!(
                    "{}: {} extracted, {} already there, {} entries",
                    pack.path.display(),
                    pack.extracted,
                    pack.present,
                    pack.entries
                );
            }
            for pack in &report.packs {
                for name in &pack.not_images {
                    eprintln!("albumen: no metadata, not an image this tool reads: {name}");
                }
            }
            println!(
                "index {}: metadata for {} originals ({} already there) from {} pack{}",
                index.display(),
                report.extracted(),
                report.present(),
                report.packs.len(),
                if report.packs.len() == 1 { "" } else { "s" }
            );
            let problems = report
                .packs
                .iter()
                .filter(|pack| pack.damage.is_some() || !pack.failed.is_empty())
                .count()
                + report.skipped.len();
            Ok(if problems == 0 {
                ExitCode::SUCCESS
            } else {
                ExitCode::FAILURE
            })
        }
    }
}

/// The name of a codec the index holds, by the registry of SPEC section 7.
fn codec_name(id: u8) -> String {
    match albumen_format::CodecId::from_u8(id) {
        Some(albumen_format::CodecId::Stored) => "Stored".into(),
        Some(albumen_format::CodecId::Zstd) => "Zstd".into(),
        Some(albumen_format::CodecId::Lepton) => "Lepton".into(),
        None => format!("unknown ({id})"),
    }
}

/// Prints the paths the library resolves to, and what decided each. A
/// read-only command: it makes nothing, even when the folder is not
/// there yet.
fn run_where(cli: &Cli) -> Result<ExitCode, albumen_core::CoreError> {
    let (folder, source) = library_folder(cli)?;
    println!("library: {} ({})", folder.display(), source);
    println!(
        "journal: {} (holds your albums, favorites, tags and captions; it cannot be rebuilt: back it up)",
        folder.join("journal.mva").display()
    );
    println!(
        "index:   {} (a cache of the packs; delete it and rebuild)",
        folder.join("index.sqlite").display()
    );
    println!("Packs are wherever you put them; they are always named on the command line.");
    Ok(ExitCode::SUCCESS)
}

fn run_journal(
    journal: &Path,
    command: &JournalCommand,
) -> Result<ExitCode, albumen_core::CoreError> {
    // Every command reads the journal first, so that a damaged one is
    // reported before anything is written, and so that the state is known:
    // an album command needs an album that exists.
    let contents = if journal.exists() {
        Some(albumen_core::read_journal(journal)?)
    } else {
        None
    };
    let state = contents.as_ref().map(|contents| &contents.state);
    let need_album = |album: u64| -> Result<(), albumen_core::CoreError> {
        if state.is_some_and(|state| state.albums.contains_key(&album)) {
            Ok(())
        } else {
            Err(problem(format!(
                "no album has the ID {album}, in {}",
                journal.display()
            )))
        }
    };

    let record = match command {
        JournalCommand::Show => return show_journal(journal, contents),
        JournalCommand::Export { out } => return export_journal(journal, out),
        JournalCommand::ExportText { out } => return export_journal_text(journal, contents, out),
        JournalCommand::Compact => return compact_journal(journal, contents),
        JournalCommand::Tag { original, text } => {
            albumen_format::UserRecord::tag(parse_hash(original)?, non_empty(text, "a tag")?)?
        }
        JournalCommand::Untag { original, text } => {
            albumen_format::UserRecord::untag(parse_hash(original)?, non_empty(text, "a tag")?)?
        }
        JournalCommand::Favorite { original } => {
            albumen_format::UserRecord::favorite(parse_hash(original)?, true)
        }
        JournalCommand::Unfavorite { original } => {
            albumen_format::UserRecord::favorite(parse_hash(original)?, false)
        }
        JournalCommand::Caption { original, text } => albumen_format::UserRecord::caption(
            parse_hash(original)?,
            text.clone().unwrap_or_default(),
        )?,
        JournalCommand::Album { name } => albumen_format::UserRecord::album(
            state.map_or(1, UserState::next_album_id),
            non_empty(name, "an album's name")?,
        )?,
        JournalCommand::AlbumDelete { album } => {
            need_album(*album)?;
            albumen_format::UserRecord::remove_album(*album)?
        }
        JournalCommand::AlbumAdd { album, original } => {
            need_album(*album)?;
            albumen_format::UserRecord::album_member(*album, parse_hash(original)?, true)?
        }
        JournalCommand::AlbumRemove { album, original } => {
            need_album(*album)?;
            albumen_format::UserRecord::album_member(*album, parse_hash(original)?, false)?
        }
    };

    let mut writer = match &contents {
        Some(_) => albumen_core::Journal::open(journal)?,
        None => {
            // The first change makes the library folder too, so that a
            // journal in the default place needs no folder made by hand.
            // Only folders under the one named are made, never elsewhere.
            if let Some(parent) = journal.parent().filter(|p| !p.as_os_str().is_empty()) {
                if !parent.exists() {
                    fs::create_dir_all(parent)?;
                    println!("albumen: made the library folder {}", parent.display());
                }
            }
            albumen_core::Journal::create(journal)?
        }
    };
    let commit = writer.apply(&record)?;
    // Warnings first, then the result, as everywhere in this tool.
    if let Some(tail) = writer.rescued_tail() {
        eprintln!(
            "albumen: NOTE: {} ended in an interrupted change. Its frame was removed and saved to {}, so nothing committed was lost.",
            journal.display(),
            tail.display()
        );
    }
    if let Some(cause) = writer.reduced_durability() {
        eprintln!(
            "albumen: WARNING: reduced durability on this volume, {}. The full flush was refused ({cause}) and a plain fsync was used. Changes in this journal may not survive a power loss.",
            journal.display()
        );
    }
    println!(
        "journal {}: change {} committed ({} {}). Back this file up: it cannot be rebuilt.",
        journal.display(),
        commit.sequence,
        record.kind,
        record.action
    );
    // A new album's ID is the one thing the user could not know.
    if let albumen_format::Subject::Album { album, .. } = record.subject {
        println!("album {album}");
    }
    Ok(ExitCode::SUCCESS)
}

/// Something the user asked for that cannot be done. Nothing was written.
fn problem(message: String) -> albumen_core::CoreError {
    albumen_core::CoreError::Io(std::io::Error::other(message))
}

fn non_empty<'a>(text: &'a str, what: &str) -> Result<&'a str, albumen_core::CoreError> {
    if text.is_empty() {
        Err(problem(format!("{what} cannot be empty")))
    } else {
        Ok(text)
    }
}

/// A BLAKE3 hash as 64 hexadecimal characters.
fn parse_hash(text: &str) -> Result<[u8; 32], albumen_core::CoreError> {
    let bad = || {
        problem(format!(
            "{text:?} is not a BLAKE3 hash: 64 hexadecimal characters expected"
        ))
    };
    let digit = |c: u8| match c {
        b'0'..=b'9' => Some(c - b'0'),
        b'a'..=b'f' => Some(c - b'a' + 10),
        b'A'..=b'F' => Some(c - b'A' + 10),
        _ => None,
    };
    let bytes = text.as_bytes();
    if bytes.len() != 64 {
        return Err(bad());
    }
    let mut out = [0u8; 32];
    for (i, slot) in out.iter_mut().enumerate() {
        match (digit(bytes[2 * i]), digit(bytes[2 * i + 1])) {
            (Some(hi), Some(lo)) => *slot = hi << 4 | lo,
            _ => return Err(bad()),
        }
    }
    Ok(out)
}

/// A BLAKE3 hash as 64 lowercase hexadecimal characters.
fn hex(hash: &[u8; 32]) -> String {
    hash.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn show_journal(
    journal: &Path,
    contents: Option<albumen_core::JournalContents>,
) -> Result<ExitCode, albumen_core::CoreError> {
    let Some(contents) = contents else {
        println!(
            "journal {}: there is none yet. The first change creates it. It cannot be rebuilt: back it up.",
            journal.display()
        );
        return Ok(ExitCode::SUCCESS);
    };
    let state = &contents.state;
    println!(
        "journal {}: {} changes, {} albums, {} favorites, {} originals tagged, {} captions.",
        journal.display(),
        contents.commits,
        state.albums.len(),
        state.favorites.len(),
        state.tags.len(),
        state.captions.len()
    );
    println!(
        "It holds your own work and cannot be rebuilt. Back this file up; `albumen journal {} export <file>` copies it.",
        journal.display()
    );
    if let Some(damage) = &contents.damage {
        eprintln!("albumen: the journal is damaged: {damage}");
    }
    if !contents.pending.is_empty() {
        eprintln!(
            "albumen: {} change(s) were read but not committed, so they are not listed. They belong to a change that was interrupted{}.",
            contents.pending.len(),
            if contents.damage.is_some() {
                " or damaged"
            } else {
                ""
            }
        );
    }
    for (id, name) in &state.albums {
        println!("album {id}: {name}");
        for original in state.members.get(id).into_iter().flatten() {
            println!("  {}", hex(original));
        }
    }
    for original in &state.favorites {
        println!("favorite {}", hex(original));
    }
    for (original, tags) in &state.tags {
        let names: Vec<&str> = tags.iter().map(String::as_str).collect();
        println!("tags {}: {}", hex(original), names.join(", "));
    }
    for (original, text) in &state.captions {
        println!("caption {}: {text}", hex(original));
    }
    Ok(if contents.damage.is_some() {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    })
}

/// Copies the journal to `out` without overwriting, and flushes the copy.
fn export_journal(journal: &Path, out: &Path) -> Result<ExitCode, albumen_core::CoreError> {
    if !journal.exists() {
        return Err(problem(format!(
            "there is no journal at {} to copy",
            journal.display()
        )));
    }
    let copied = albumen_core::copy_journal(journal, out)?;
    println!(
        "journal {}: {} bytes copied to {}",
        journal.display(),
        copied,
        out.display()
    );
    println!("The copy holds your own work. Keep it somewhere safe.");
    Ok(ExitCode::SUCCESS)
}

/// Writes the journal's committed state as readable text, without
/// overwriting, and flushes the file.
/// Rewrites the journal to hold only the current state. The journal must
/// be whole: a damaged one, or one ending in an interrupted change, is
/// refused, because compaction keeps only what was committed and would
/// drop records without saying so.
fn compact_journal(
    journal: &Path,
    contents: Option<albumen_core::JournalContents>,
) -> Result<ExitCode, albumen_core::CoreError> {
    let Some(contents) = contents else {
        return Err(problem(format!(
            "there is no journal at {} to compact",
            journal.display()
        )));
    };
    if let Some(damage) = &contents.damage {
        return Err(problem(format!(
            "the journal is damaged ({damage}); compaction is refused. Export what you need with `albumen journal {} export-text <file>` first.",
            journal.display()
        )));
    }
    if !contents.pending.is_empty() {
        return Err(problem(format!(
            "the journal ends in {} interrupted change(s) that were never committed; compaction is refused. Make any change to the journal to repair its tail first.",
            contents.pending.len()
        )));
    }
    let done = albumen_core::compact_journal(journal)?;
    if let Some(cause) = &done.reduced_durability {
        eprintln!(
            "albumen: WARNING: reduced durability on this volume, {}. The full flush was refused ({cause}) and a plain fsync was used. Changes in this journal may not survive a power loss.",
            journal.display()
        );
    }
    println!(
        "journal {}: compacted, {} bytes to {} ({} records). The history of changes is gone; the state is whole. Back this file up: it cannot be rebuilt.",
        journal.display(),
        done.before,
        done.after,
        done.records
    );
    Ok(ExitCode::SUCCESS)
}

fn export_journal_text(
    journal: &Path,
    contents: Option<albumen_core::JournalContents>,
    out: &Path,
) -> Result<ExitCode, albumen_core::CoreError> {
    let Some(contents) = contents else {
        return Err(problem(format!(
            "there is no journal at {} to export",
            journal.display()
        )));
    };
    let text = albumen_core::export_text(&contents);
    // The user names an exact file, as for a copy of the journal: its
    // folder must exist, and none is made here.
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(out)?;
    file.write_all(text.as_bytes())?;
    // No fallback to a plain flush here, as for a copy of the journal.
    file.sync_all()?;
    albumen_core::sync::sync_parent_dir(out)?;
    println!(
        "journal {}: state written to {} ({} bytes)",
        journal.display(),
        out.display(),
        text.len()
    );
    println!(
        "This file describes your work; the journal itself holds it. Keep the journal backed up."
    );
    // Warnings first, then the result, as everywhere in this tool. A
    // damaged journal exports only what was committed before the damage;
    // that must be visible, not silent.
    if let Some(damage) = &contents.damage {
        eprintln!("albumen: the journal is damaged: {damage}");
        eprintln!(
            "albumen: the export describes only the {} changes committed before it.",
            contents.commits
        );
    }
    if !contents.pending.is_empty() {
        eprintln!(
            "albumen: {} change(s) were read but not committed, so the export does not describe them.",
            contents.pending.len()
        );
    }
    Ok(
        if contents.damage.is_none() && contents.pending.is_empty() {
            ExitCode::SUCCESS
        } else {
            ExitCode::FAILURE
        },
    )
}

fn run_pack(
    pack: &Path,
    inputs: &[PathBuf],
    target_size: Option<u64>,
) -> Result<ExitCode, albumen_core::CoreError> {
    let mut items = Vec::new();
    let mut problems = Vec::new();
    for input in inputs {
        expand(input, pack, &mut items, &mut problems);
    }
    if items.is_empty() && !problems.is_empty() {
        for problem in &problems {
            eprintln!("albumen: {problem}");
        }
        return Ok(ExitCode::FAILURE);
    }
    // A stable order makes two runs over the same input produce the same
    // pack layout, which the tests rely on.
    items.sort_by(|a, b| a.stored_as.cmp(&b.stored_as));

    let options = IngestOptions {
        target_bytes: target_size.unwrap_or(albumen_core::ingest::DEFAULT_TARGET_BYTES),
    };
    let result = ingest(pack, &items, options)?;

    for (at, pack) in result.packs.iter().enumerate() {
        // Warnings first, then the result, as everywhere in this tool.
        if let Some(tail) = &pack.rescued_tail {
            eprintln!(
                "albumen: NOTE: {} ended in an interrupted commit. Its frames were removed and saved to {}, so nothing was deleted.",
                pack.path.display(),
                tail.display()
            );
        }
        if let Some(cause) = &pack.reduced_durability {
            eprintln!(
                "albumen: WARNING: reduced durability on this volume, {}. The full flush was refused ({cause}) and a plain fsync was used. Commits in this pack may not survive a power loss.",
                pack.path.display()
            );
        }
        if pack.closed {
            let next = &result.packs[at + 1].path;
            eprintln!(
                "albumen: {} is full. The remaining files went to {}.",
                pack.path.display(),
                next.display()
            );
        }
        println!(
            "pack {}: {} added ({} bytes stored as {}), {} already present",
            pack.path.display(),
            pack.added,
            pack.original_bytes,
            pack.stored_bytes,
            pack.deduplicated
        );
    }
    for skipped in &result.skipped {
        eprintln!("albumen: skipped {}: {}", skipped.name, skipped.reason);
    }
    for problem in &problems {
        eprintln!("albumen: skipped {problem}");
    }
    Ok(if result.skipped.is_empty() && problems.is_empty() {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    })
}

fn run_unpack(pack: &Path, out: &Path) -> Result<ExitCode, albumen_core::CoreError> {
    let result = unpack(pack, out)?;
    println!(
        "unpack {}: {} files written to {}",
        pack.display(),
        result.written.len(),
        out.display()
    );
    for name in &result.mismatched {
        eprintln!("albumen: NOT written, it does not match its recorded hash: {name}");
    }
    for (name, reason) in &result.failed {
        eprintln!("albumen: NOT written, {name}: {reason}");
    }
    Ok(
        if result.mismatched.is_empty() && result.failed.is_empty() {
            ExitCode::SUCCESS
        } else {
            ExitCode::FAILURE
        },
    )
}

fn run_recover(
    pack: &Path,
    out: &Path,
    ignore_critical: bool,
) -> Result<ExitCode, albumen_core::CoreError> {
    let result =
        albumen_core::recover(pack, out, albumen_core::RecoverOptions { ignore_critical })?;
    println!(
        "recover {}: {} files written to {}",
        pack.display(),
        result.written(),
        out.display()
    );
    if let Some(damage) = &result.damage {
        eprintln!("albumen: the log is damaged: {damage}");
    }
    if result.unverified() > 0 {
        eprintln!(
            "albumen: {} of the files written were found after the damage. Their commit could not be verified, but each matches its recorded BLAKE3 hash.",
            result.unverified()
        );
        for entry in result
            .entries
            .iter()
            .filter(|e| e.written.is_some() && !e.committed)
        {
            eprintln!("albumen:   {}, commit unverified", entry.name);
        }
    }
    if let Some(at) = result.stopped_at_critical {
        eprintln!(
            "albumen: stopped at offset {at}: a frame of a kind this tool does not know. Nothing after it was reached. Run again with --ignore-critical to go past it, knowing that deleted entries may come back."
        );
    }
    if result.skipped_critical > 0 {
        eprintln!(
            "albumen: skipped {} frames of a kind this tool does not know, as asked. Deleted or superseded entries may have come back.",
            result.skipped_critical
        );
    }
    for entry in result.entries.iter().filter(|e| e.written.is_none()) {
        eprintln!(
            "albumen: NOT recovered {}: {}",
            entry.name,
            entry.problem.as_deref().unwrap_or("unknown")
        );
    }
    Ok(
        if result.failed() == 0 && result.stopped_at_critical.is_none() {
            ExitCode::SUCCESS
        } else {
            ExitCode::FAILURE
        },
    )
}

fn run_verify(pack: &Path) -> Result<ExitCode, albumen_core::CoreError> {
    let result = verify(pack)?;
    println!(
        "verify {}: {} of {} entries match their recorded BLAKE3 hash",
        pack.display(),
        result.verified(),
        result.entries.len()
    );
    for entry in result.entries.iter().filter(|e| !e.ok) {
        eprintln!(
            "albumen: FAILED {}: {}",
            entry.original_name,
            entry.problem.as_deref().unwrap_or("unknown")
        );
        eprintln!("albumen:        recorded BLAKE3 {}", entry.expected_blake3);
    }
    if let Some(damage) = &result.damage {
        eprintln!("albumen: the log is damaged: {damage}");
    }
    if result.pending > 0 {
        eprintln!(
            "albumen: {} entries belong to an interrupted commit. They are not committed and were not verified.",
            result.pending
        );
    }
    Ok(if result.is_healthy() {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    })
}

/// Turns files and directories into the list of files to add.
///
/// A directory is added whole, stored under its own name. A symbolic link
/// is never followed into a directory, so that an archive cannot be made to
/// pull in files from outside the directory the user named.
fn expand(input: &Path, pack: &Path, items: &mut Vec<IngestItem>, problems: &mut Vec<String>) {
    let mut problem = |msg: String| problems.push(format!("{}: {msg}", input.display()));
    let metadata = match fs::symlink_metadata(input) {
        Ok(metadata) => metadata,
        Err(err) => {
            problem(format!("cannot read it: {err}"));
            return;
        }
    };
    if metadata.file_type().is_symlink() {
        problem("it is a symbolic link, which is not followed".into());
        return;
    }
    if metadata.is_dir() {
        let root = input.to_path_buf();
        let prefix = input.file_name().map(PathBuf::from).unwrap_or_default();
        let mut queue = vec![root.clone()];
        while let Some(dir) = queue.pop() {
            let entries = match fs::read_dir(&dir) {
                Ok(entries) => entries,
                Err(err) => {
                    problem(format!("cannot read {}: {err}", dir.display()));
                    continue;
                }
            };
            for entry in entries.flatten() {
                let path = entry.path();
                let Ok(meta) = entry.metadata() else {
                    problem(format!("cannot read {}", path.display()));
                    continue;
                };
                if meta.file_type().is_symlink() {
                    problem(format!(
                        "{}: it is a symbolic link, which is not followed",
                        path.display()
                    ));
                } else if meta.is_dir() {
                    queue.push(path);
                } else if meta.is_file() {
                    let Ok(relative) = path.strip_prefix(&root) else {
                        continue;
                    };
                    let stored_as = prefix.join(relative);
                    if same_file(&path, pack) {
                        problem(format!("{}: it is the pack being written", path.display()));
                    } else {
                        items.push(IngestItem {
                            source: path,
                            stored_as,
                        });
                    }
                }
            }
        }
        return;
    }
    if metadata.is_file() {
        if same_file(input, pack) {
            problem("it is the pack being written".into());
            return;
        }
        let stored_as = input.file_name().map(PathBuf::from).unwrap_or_default();
        items.push(IngestItem {
            source: input.to_path_buf(),
            stored_as,
        });
        return;
    }
    problem("it is not a regular file or a directory".into());
}

/// Whether two paths name the same file. Compared by canonical path when
/// both exist, since a pack that does not exist yet cannot be an input.
fn same_file(a: &Path, b: &Path) -> bool {
    match (a.canonicalize(), b.canonicalize()) {
        (Ok(a), Ok(b)) => a == b,
        _ => false,
    }
}
