//! Converting between an operating system's file names and an entry's name.
//!
//! An entry's name is a relative path stored as bytes with an encoding flag.
//! See `spec/SPEC.md` section 6. The goal is to give back the same file name
//! the operating system had, not an approximation, and never to write
//! outside the destination when unpacking.

use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};

use albumen_format::{validate_name, Entry, FormatError, NameEncoding};

/// Component names Windows treats as devices, whatever directory they are
/// in. A file with such a name cannot be created, and trying is a way to
/// reach a device.
#[cfg(windows)]
const WINDOWS_DEVICE_NAMES: [&str; 22] = [
    "CON", "PRN", "AUX", "NUL", "CLOCK$", "CONIN$", "CONOUT$", "COM1", "COM2", "COM3", "COM4",
    "COM5", "COM6", "COM7", "COM8", "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6",
];

/// Why a stored name cannot be used on this platform.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum NameError {
    /// The path breaks a rule of the format, such as containing `..`.
    #[error("invalid path: {0}")]
    InvalidPath(&'static str),
    /// The name cannot be written on this platform. A raw-byte name from
    /// Linux has no exact form on Windows.
    #[error("the name cannot be represented on this platform: {0}")]
    NotRepresentable(String),
    /// The name is valid UTF-8 according to its flag but is not.
    #[error("the name is marked UTF-8 but is not valid UTF-8")]
    NotUtf8,
}

impl From<FormatError> for NameError {
    fn from(err: FormatError) -> Self {
        match err {
            FormatError::InvalidPath(reason) => Self::InvalidPath(reason),
            other => Self::NotRepresentable(other.to_string()),
        }
    }
}

/// Whether `name` is one of the bytes that begin a UTF-8 encoding of a
/// surrogate in WTF-8: `0xED`, then `0xA0` to `0xBF`, then `0x80` to `0xBF`.
fn is_surrogate_at(name: &[u8], i: usize) -> bool {
    name.get(i) == Some(&0xED)
        && matches!(name.get(i + 1), Some(b) if (0xA0..=0xBF).contains(b))
        && matches!(name.get(i + 2), Some(b) if (0x80..=0xBF).contains(b))
}

/// Decodes WTF-8 into UTF-16 code units. Unpaired surrogates, which WTF-8
/// allows and UTF-8 does not, become lone surrogate units.
///
/// # Errors
///
/// [`NameError::NotRepresentable`] if the bytes are not valid WTF-8.
pub fn wtf8_to_utf16(name: &[u8]) -> Result<Vec<u16>, NameError> {
    let mut units = Vec::with_capacity(name.len());
    let mut i = 0;
    while i < name.len() {
        if is_surrogate_at(name, i) {
            units.push(
                0xD800 | (u16::from(name[i + 1] & 0x1F) << 6) | u16::from(name[i + 2] & 0x3F),
            );
            i += 3;
            continue;
        }
        let start = i;
        while i < name.len() && !is_surrogate_at(name, i) {
            i += 1;
        }
        let text = std::str::from_utf8(&name[start..i]).map_err(|_| {
            NameError::NotRepresentable(
                "the name is marked WTF-8 but is not valid WTF-8".to_string(),
            )
        })?;
        units.extend(text.encode_utf16());
    }
    Ok(units)
}

/// Encodes UTF-16 code units as WTF-8. A surrogate pair becomes one
/// four-byte character; a lone surrogate becomes its three-byte form.
#[must_use]
pub fn utf16_to_wtf8(units: &[u16]) -> Vec<u8> {
    let mut out = Vec::with_capacity(units.len());
    let mut buf = [0u8; 4];
    let mut i = 0;
    while i < units.len() {
        let unit = units[i];
        match unit {
            0xD800..=0xDBFF => match units.get(i + 1) {
                Some(&low @ 0xDC00..=0xDFFF) => {
                    let c =
                        0x10000 + ((u32::from(unit) - 0xD800) << 10) + (u32::from(low) - 0xDC00);
                    let c = char::from_u32(c).expect("a valid surrogate pair");
                    out.extend_from_slice(c.encode_utf8(&mut buf).as_bytes());
                    i += 2;
                }
                _ => {
                    push_lone_surrogate(&mut out, unit);
                    i += 1;
                }
            },
            0xDC00..=0xDFFF => {
                push_lone_surrogate(&mut out, unit);
                i += 1;
            }
            _ => {
                let c = char::from_u32(u32::from(unit)).expect("not a surrogate");
                out.extend_from_slice(c.encode_utf8(&mut buf).as_bytes());
                i += 1;
            }
        }
    }
    out
}

fn push_lone_surrogate(out: &mut Vec<u8>, unit: u16) {
    out.push(0xED);
    out.push(0xA0 | ((unit >> 6) as u8 & 0x1F));
    out.push(0x80 | (unit as u8 & 0x3F));
}

/// The name and encoding to store for an operating system's path.
///
/// The path is stored as given, relative, with `/` between components.
/// Nothing is normalized beyond what the platform's own path parser does:
/// no case folding, and separators become `/`. An interior `.` component is
/// dropped by the parser, so `a/./b` is stored as `a/b`.
///
/// # Errors
///
/// [`NameError::InvalidPath`] if the path is absolute, has a root or a
/// prefix, or contains `..` or is only `.`.
///
/// On macOS the file system refuses a name that is not valid UTF-8, so the
/// raw encoding never arises there. It arises on Linux.
pub fn path_to_name(path: &Path) -> Result<(Vec<u8>, NameEncoding), NameError> {
    use std::path::Component;

    if path
        .components()
        .any(|c| !matches!(c, Component::Normal(_)))
    {
        return Err(NameError::InvalidPath(
            "the path is absolute, or has a root, prefix, `..`, or `.`",
        ));
    }
    let mut name: Vec<u8> = Vec::new();
    for component in path.components() {
        if !name.is_empty() {
            name.push(b'/');
        }
        name.extend_from_slice(&component_bytes(component));
    }
    validate_name(&name)?;
    if std::str::from_utf8(&name).is_ok() {
        Ok((name, NameEncoding::Utf8))
    } else {
        #[cfg(windows)]
        return Ok((name, NameEncoding::Wtf8));
        #[cfg(not(windows))]
        return Ok((name, NameEncoding::Raw));
    }
}

/// One path component as the operating system gave it.
fn component_bytes(component: std::path::Component<'_>) -> Vec<u8> {
    let part = match component {
        std::path::Component::Normal(part) => part,
        _ => unreachable!("other components were rejected"),
    };
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        part.as_bytes().to_vec()
    }
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        utf16_to_wtf8(&part.encode_wide().collect::<Vec<_>>())
    }
    #[cfg(not(any(unix, windows)))]
    {
        part.to_string_lossy().into_owned().into_bytes()
    }
}

/// The separator this platform uses in paths, if it is not `/`.
fn platform_separator() -> Option<char> {
    if std::path::MAIN_SEPARATOR == '/' {
        None
    } else {
        Some(std::path::MAIN_SEPARATOR)
    }
}

/// Whether a component may be written as a file name on this platform.
/// Applied on unpack, in addition to the format's own path rules.
fn platform_allows(component: &OsStr) -> Result<(), NameError> {
    let text = component.to_string_lossy();
    #[cfg(windows)]
    {
        let upper = text.to_ascii_uppercase();
        let stem = upper.split('.').next().unwrap_or("");
        if WINDOWS_DEVICE_NAMES.contains(&stem) {
            return Err(NameError::NotRepresentable(format!(
                "`{text}` is a device name on Windows"
            )));
        }
        if text.ends_with([' ', '.']) {
            return Err(NameError::NotRepresentable(format!(
                "`{text}` ends in a space or a dot, which Windows drops from a name"
            )));
        }
        if text.contains(':') {
            return Err(NameError::NotRepresentable(format!(
                "`{text}` contains a colon, which Windows reads as a drive or a stream"
            )));
        }
    }
    if text.chars().any(|c| c.is_control()) {
        return Err(NameError::NotRepresentable(format!(
            "`{text}` contains a control character"
        )));
    }
    if platform_separator().is_some_and(|sep| text.contains(sep)) {
        return Err(NameError::NotRepresentable(format!(
            "`{text}` contains the platform's path separator"
        )));
    }
    Ok(())
}

/// The destination path for an entry, checked against every rule before a
/// single byte is written.
///
/// # Errors
///
/// [`NameError`] if the stored path is not acceptable or cannot be written
/// here. The caller must then skip the entry and say so.
pub fn destination_for(entry: &Entry, root: &Path) -> Result<PathBuf, NameError> {
    let name = &entry.name;
    validate_name(name)?;
    let mut path = root.to_path_buf();
    for component in name.split(|b| *b == b'/') {
        let part = match entry.name_encoding {
            NameEncoding::Utf8 => {
                let text = std::str::from_utf8(component).map_err(|_| NameError::NotUtf8)?;
                OsString::from(text)
            }
            NameEncoding::Wtf8 => os_string_from_wide(&wtf8_to_utf16(component)?)?,
            NameEncoding::Raw => os_string_from_raw(component)?,
        };
        platform_allows(&part)?;
        path.push(&part);
    }
    debug_assert!(path.starts_with(root));
    Ok(path)
}

/// An entry's name as this platform's string, for display. May be lossy.
#[must_use]
pub fn display_name(entry: &Entry) -> String {
    String::from_utf8_lossy(&entry.name).into_owned()
}

#[cfg(unix)]
fn os_string_from_raw(bytes: &[u8]) -> Result<OsString, NameError> {
    use std::os::unix::ffi::OsStringExt;
    Ok(OsString::from_vec(bytes.to_vec()))
}

#[cfg(windows)]
fn os_string_from_raw(bytes: &[u8]) -> Result<OsString, NameError> {
    // A raw-byte name from another platform has no exact form here. Writing
    // an approximation would break the promise to give the original back.
    Err(NameError::NotRepresentable(format!(
        "the raw name {} has no exact form on Windows",
        String::from_utf8_lossy(bytes)
    )))
}

#[cfg(unix)]
fn os_string_from_wide(units: &[u16]) -> Result<OsString, NameError> {
    // A WTF-8 name came from Windows. Its bytes are kept as they are, which
    // preserves the name exactly, as bytes, on this platform.
    use std::os::unix::ffi::OsStringExt;
    Ok(OsString::from_vec(utf16_to_wtf8(units)))
}

#[cfg(windows)]
fn os_string_from_wide(units: &[u16]) -> Result<OsString, NameError> {
    use std::os::windows::ffi::OsStringExt;
    Ok(OsString::from_wide(units))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry_with(name: &[u8]) -> Entry {
        Entry {
            block_offset: 0,
            original_size: 0,
            modified_secs: 0,
            modified_nanos: 0,
            name_encoding: NameEncoding::Utf8,
            name: name.to_vec(),
            original_blake3: [0; 32],
            codec: albumen_format::CodecId::Stored,
            optional: vec![],
        }
    }

    #[test]
    fn wtf8_round_trips_lone_surrogates() {
        let units: Vec<u16> = vec![0x0061, 0xD800, 0x0062, 0xDFFF, 0xD83D, 0xDE00];
        let bytes = utf16_to_wtf8(&units);
        assert_eq!(
            bytes,
            b"a\xed\xa0\x80b\xed\xbf\xbf\xf0\x9f\x98\x80".to_vec()
        );
        assert_eq!(wtf8_to_utf16(&bytes).expect("decode"), units);
    }

    #[test]
    fn wtf8_holds_its_own_surrogates_apart_from_pairs() {
        // A high surrogate followed by a low one is one character.
        assert_eq!(utf16_to_wtf8(&[0xD83D, 0xDE00]), "😀".as_bytes().to_vec());
        // A high surrogate followed by an ordinary unit is a lone surrogate.
        assert_eq!(utf16_to_wtf8(&[0xD800, 0x0061]), b"\xed\xa0\x80a".to_vec());
        // A low surrogate first is lone.
        assert_eq!(utf16_to_wtf8(&[0xDC00, 0x0061]), b"\xed\xb0\x80a".to_vec());
    }

    #[test]
    fn wtf8_rejects_bytes_that_are_not_utf8() {
        assert!(wtf8_to_utf16(b"\xff\xfe").is_err());
        assert!(wtf8_to_utf16(b"a\xed\xa0").is_err());
    }

    #[test]
    fn paths_become_names_and_back() {
        let path = Path::new("2019").join("Trip").join("IMG 1.jpg");
        let (name, encoding) = path_to_name(&path).expect("name");
        assert_eq!(name, b"2019/Trip/IMG 1.jpg");
        assert_eq!(encoding, NameEncoding::Utf8);

        let mut entry = entry_with(b"");
        entry.name = name;
        let dest = destination_for(&entry, Path::new("out")).expect("destination");
        assert_eq!(dest, Path::new("out").join(&path));
    }

    #[test]
    fn unsafe_paths_are_refused() {
        assert!(path_to_name(Path::new("/etc/passwd")).is_err());
        assert!(path_to_name(Path::new("../escape")).is_err());
        assert!(path_to_name(Path::new("a/../../b")).is_err());
        assert!(path_to_name(Path::new(".")).is_err());
    }

    #[test]
    fn an_interior_dot_component_is_normalized_away() {
        // The platform's own path parser drops `a/./b`'s dot, so the stored
        // name is `a/b`: valid, and with no dot component in it.
        let (name, _) = path_to_name(Path::new("a/./b")).expect("a safe name");
        assert_eq!(name, b"a/b");
    }

    #[test]
    fn a_dotted_trick_path_is_refused_on_unpack() {
        for name in [
            &b"../escape.jpg"[..],
            b"/absolute.jpg",
            b"a//b.jpg",
            b"C:/drive.jpg",
        ] {
            assert!(
                destination_for(&entry_with(name), Path::new("out")).is_err(),
                "{name:?}"
            );
        }
    }
}
