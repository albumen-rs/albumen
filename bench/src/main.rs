//! The albumen-bench binary: run the harness over a directory of
//! photographs and print (or save) the markdown report.
//!
//! ```text
//! albumen-bench <photos-dir> [--work DIR] [--out FILE] [--keep]
//! ```
//!
//! The photos are never modified. All packs, indexes, unpacked copies
//! and thumbnail sidecars land in the work directory, which is created
//! fresh under the system temp folder and deleted at the end unless
//! `--keep` names a directory of your own to keep.

use std::fs;
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::{SystemTime, UNIX_EPOCH};

fn main() -> ExitCode {
    let mut args = std::env::args().skip(1);
    let Some(photos) = args.next() else {
        eprintln!("usage: albumen-bench <photos-dir> [--work DIR] [--out FILE] [--keep]");
        return ExitCode::from(2);
    };
    let mut work: Option<PathBuf> = None;
    let mut out: Option<PathBuf> = None;
    let mut keep = false;
    let mut rest = args.peekable();
    while let Some(arg) = rest.next() {
        match arg.as_str() {
            "--work" => match rest.next() {
                Some(value) => work = Some(PathBuf::from(value)),
                None => {
                    eprintln!("error: --work needs a directory");
                    return ExitCode::from(2);
                }
            },
            "--out" => match rest.next() {
                Some(value) => out = Some(PathBuf::from(value)),
                None => {
                    eprintln!("error: --out needs a file");
                    return ExitCode::from(2);
                }
            },
            "--keep" => keep = true,
            other => {
                eprintln!("error: unknown argument {other}");
                return ExitCode::from(2);
            }
        }
    }

    let photos = PathBuf::from(photos);
    if !photos.is_dir() {
        eprintln!("error: {} is not a directory", photos.display());
        return ExitCode::from(2);
    }

    let (work, owns_work) = match work {
        Some(dir) => (dir, false),
        None => {
            let stamp = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .expect("system clock is set")
                .as_secs();
            (
                std::env::temp_dir().join(format!("albumen-bench-{stamp}")),
                true,
            )
        }
    };
    if let Err(err) = fs::create_dir_all(&work) {
        eprintln!("error: cannot create {}: {err}", work.display());
        return ExitCode::from(1);
    }

    let when = format!("run on {}", today());
    eprintln!("inventory and pack {} ...", photos.display());
    let report = match albumen_bench::run(&photos, &work, when) {
        Ok(report) => report,
        Err(err) => {
            eprintln!("error: {err}");
            if owns_work {
                let _ = fs::remove_dir_all(&work);
            }
            return ExitCode::from(1);
        }
    };

    let text = albumen_bench::markdown(&report);
    match out {
        Some(path) => {
            if let Err(err) = fs::write(&path, &text) {
                eprintln!("error: cannot write {}: {err}", path.display());
                return ExitCode::from(1);
            }
            eprintln!("report written to {}", path.display());
        }
        None => print!("{text}"),
    }

    if owns_work && !keep {
        let _ = fs::remove_dir_all(&work);
    }
    ExitCode::SUCCESS
}

/// Today as YYYY-MM-DD, local time, from the calendar fields only: no
/// external crate and no time-zone math beyond what the OS gives.
fn today() -> String {
    // Seconds since the epoch is all std offers; the date is for the
    // report header, so UTC is fine and says so.
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("system clock is set")
        .as_secs();
    let days = secs / 86_400;
    // Civil-from-days (Howard Hinnant's algorithm), small and tested below.
    let (year, month, day) = civil_from_days(days as i64);
    format!("{year:04}-{month:02}-{day:02} UTC")
}

fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (if m <= 2 { y + 1 } else { y }, m as u32, d as u32)
}

#[cfg(test)]
mod tests {
    use super::civil_from_days;

    #[test]
    fn civil_dates_match_known_days() {
        assert_eq!(civil_from_days(0), (1970, 1, 1));
        assert_eq!(civil_from_days(59), (1970, 3, 1));
        assert_eq!(civil_from_days(19_723), (2024, 1, 1));
        // 2027-01-01 is 20,819 days after the epoch.
        assert_eq!(civil_from_days(20_819), (2027, 1, 1));
    }
}
