//! `albumen`: command-line interface for the `.mva` format.
//!
//! `pack` adds originals to a pack, `unpack` gives them back, `verify`
//! checks that every entry still decodes to its recorded hash, `recover`
//! extracts what it can from a damaged pack, and `report` describes a pack's
//! health.
//!
//! Exit status: `0` when everything asked for succeeded, `1` when anything
//! was skipped, failed, or did not verify, `2` for a command-line error.
//! Warnings go to standard error, results to standard output.

#![forbid(unsafe_code)]

use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use albumen_core::{ingest, report, unpack, verify, IngestItem, IngestOptions, NotWritable};
use albumen_format::{EXTENSION, FORMAT_VERSION};
use clap::{Parser, Subcommand};

#[derive(Debug, Parser)]
#[command(
    name = "albumen",
    version,
    about = "Lossless photo archive (.mva) tool. Pre-alpha: experimental format, always keep your original files."
)]
struct Cli {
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
    /// Print version information.
    Version,
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    match cli.command {
        None | Some(Command::Version) => {
            println!("albumen {}", env!("CARGO_PKG_VERSION"));
            println!(
                "format  .{FORMAT_VERSION} ({EXTENSION}), experimental: no stability guarantee"
            );
            ExitCode::SUCCESS
        }
        Some(command) => match run(&command) {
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

fn run(command: &Command) -> Result<ExitCode, albumen_core::CoreError> {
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
        Command::Version => Ok(ExitCode::SUCCESS),
    }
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
