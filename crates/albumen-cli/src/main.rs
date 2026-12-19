//! `albumen`: command-line interface for the `.mva` format.
//!
//! Only `version` does anything yet. Every other subcommand prints that it is
//! not implemented and exits with a failure status, so that scripts never
//! mistake a no-op for success.

#![forbid(unsafe_code)]

use std::process::ExitCode;

use albumen_core::CoreError;
use albumen_format::{EXTENSION, FORMAT_VERSION};
use clap::{Parser, Subcommand};

const NOT_IMPLEMENTED_YET: &str = "not implemented yet";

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
    /// Add files to a .mva pack.
    Pack {
        /// Pack to write to.
        pack: std::path::PathBuf,
        /// Files or directories to add.
        #[arg(required = true)]
        inputs: Vec<std::path::PathBuf>,
    },
    /// Extract originals from a .mva pack, bit-for-bit.
    Unpack {
        /// Pack to read from.
        pack: std::path::PathBuf,
        /// Directory to write into.
        out: std::path::PathBuf,
    },
    /// Check that every entry decodes to its recorded BLAKE3 hash.
    Verify {
        /// Pack to check.
        pack: std::path::PathBuf,
    },
    /// Print a health report for a pack.
    Report {
        /// Pack to report on.
        pack: std::path::PathBuf,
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
        Some(command) => {
            if let Err(CoreError::NotImplemented(_)) = run(&command) {
                eprintln!(
                    "`albumen {}`: {NOT_IMPLEMENTED_YET}",
                    subcommand_name(&command)
                );
            }
            ExitCode::FAILURE
        }
    }
}

/// The subcommand as the user typed it.
fn subcommand_name(command: &Command) -> &'static str {
    match command {
        Command::Pack { .. } => "pack",
        Command::Unpack { .. } => "unpack",
        Command::Verify { .. } => "verify",
        Command::Report { .. } => "report",
        Command::Version => "version",
    }
}

fn run(command: &Command) -> Result<(), CoreError> {
    match command {
        Command::Pack { pack, inputs } => albumen_core::ingest(pack, inputs).map(|_| ()),
        Command::Unpack { pack, .. } | Command::Verify { pack } | Command::Report { pack } => {
            // TODO: `unpack` needs its own core function; `verify` and
            // `report` map directly.
            albumen_core::verify(pack).map(|_| ())
        }
        Command::Version => Ok(()),
    }
}
