//! The sources list: the packs and pack folders the app shows.
//!
//! `sources.txt` in the library folder, one absolute path per line (ADR
//! 0011). A `#` starts a comment; blank lines are nothing. The
//! command-line tools ignore the file. It is plain text so that a user
//! can read, back up and edit it.

use std::fs;
use std::path::{Path, PathBuf};

use albumen_core::library;

/// The file's name in the library folder.
pub const SOURCES_FILE: &str = "sources.txt";

/// One line as it is stored.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Line {
    /// A path.
    Source(PathBuf),
    /// A comment, kept as written so an edit survives a rewrite.
    Comment(String),
    /// Nothing, or whitespace.
    Blank,
}

/// The file's lines, in order.
pub fn parse(text: &str) -> Vec<Line> {
    text.lines()
        .map(|raw| {
            let line = raw.trim_end_matches(['\r']);
            // A path is taken with no space at either end: one at the end
            // is an editor's slip, and no pack is named with one.
            let trimmed = line.trim();
            if trimmed.starts_with('#') {
                Line::Comment(line.to_owned())
            } else if trimmed.is_empty() {
                Line::Blank
            } else {
                Line::Source(PathBuf::from(trimmed))
            }
        })
        .collect()
}

/// The lines as a file: one per line, a newline after each.
pub fn render(lines: &[Line]) -> String {
    let mut out = String::new();
    for line in lines {
        match line {
            Line::Source(path) => {
                out.push_str(&path.to_string_lossy());
            }
            Line::Comment(text) => out.push_str(text),
            Line::Blank => {}
        }
        out.push('\n');
    }
    out
}

/// The sources in the file, in order, each once.
pub fn read(folder: &Path) -> Vec<PathBuf> {
    let text = fs::read_to_string(folder.join(SOURCES_FILE)).unwrap_or_default();
    let mut seen = std::collections::HashSet::new();
    parse(&text)
        .into_iter()
        .filter_map(|line| match line {
            Line::Source(path) => Some(path),
            _ => None,
        })
        .filter(|path| seen.insert(path.clone()))
        .collect()
}

/// Reads the file whole, to rewrite it keeping what the user wrote.
fn read_lines(folder: &Path) -> Vec<Line> {
    let text = fs::read_to_string(folder.join(SOURCES_FILE)).unwrap_or_default();
    parse(&text)
}

/// Writes the file, after the folder is made. Nothing else is touched.
pub fn write(folder: &Path, lines: &[Line]) -> Result<(), String> {
    fs::create_dir_all(folder)
        .map_err(|err| format!("cannot make the library folder {}: {err}", folder.display()))?;
    let path = folder.join(SOURCES_FILE);
    fs::write(&path, render(lines)).map_err(|err| format!("cannot write {}: {err}", path.display()))
}

/// Adds `path` to the sources of the default library folder, unless it
/// is there already. Returns whether the file changed.
pub fn add(path: &Path) -> Result<bool, String> {
    add_to(
        &library::library_folder(None)
            .map_err(|err| err.to_string())?
            .0,
        path,
    )
}

/// [`add`] for a library folder that is named.
pub fn add_to(folder: &Path, path: &Path) -> Result<bool, String> {
    let path = absolute(path);
    let mut lines = read_lines(folder);
    if lines.contains(&Line::Source(path.clone())) {
        return Ok(false);
    }
    lines.push(Line::Source(path));
    write(folder, &lines)?;
    Ok(true)
}

/// The path as it is written: absolute, so the app finds it from anywhere.
fn absolute(path: &Path) -> PathBuf {
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .map(|cwd| cwd.join(path))
            .unwrap_or_else(|_| path.to_path_buf())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_kind_of_line_round_trips_and_comments_survive() {
        let text = "# where the photographs are\n\n /photos/a.mva \nD:\\packs\r\n# end\n";
        let lines = parse(text);
        assert_eq!(
            lines,
            vec![
                Line::Comment("# where the photographs are".into()),
                Line::Blank,
                Line::Source(PathBuf::from("/photos/a.mva")),
                Line::Source(PathBuf::from("D:\\packs")),
                Line::Comment("# end".into()),
            ]
        );
        // Comments and blank lines are kept as the user wrote them.
        assert_eq!(
            render(&lines),
            "# where the photographs are\n\n/photos/a.mva\nD:\\packs\n# end\n"
        );
    }

    #[test]
    fn a_missing_file_is_no_sources_and_no_error() {
        let folder = std::env::temp_dir().join("albumen-sources-missing-never-there");
        let _ = std::fs::remove_dir_all(&folder);
        assert!(read(&folder).is_empty());
        assert!(!folder.exists(), "reading made nothing");
    }
}
