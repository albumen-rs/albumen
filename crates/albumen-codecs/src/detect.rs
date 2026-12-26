//! File type detection by magic bytes, for choosing a codec.
//!
//! Some formats are already compressed, so compressing them again gains
//! almost nothing. [`is_precompressed`] names those by the first bytes of the
//! file, never by its name or extension, so a mislabeled file is not misjudged.

/// Tells whether a file's leading bytes belong to a format that is already
/// compressed, where zstd would not make it meaningfully smaller.
///
/// The formats are PNG, GIF, WebP, ISO base media files (HEIC, HEIF, AVIF,
/// MP4, MOV), and JPEG XL. JPEG is not among them: until a JPEG-specific codec
/// exists, zstd still shaves a few percent off most JPEG files.
#[must_use]
pub fn is_precompressed(input: &[u8]) -> bool {
    input.starts_with(b"\x89PNG\r\n\x1a\n")
        || input.starts_with(b"GIF87a")
        || input.starts_with(b"GIF89a")
        || input.starts_with(b"RIFF") && input.get(8..12) == Some(b"WEBP")
        || is_iso_media(input)
        || input.starts_with(&[0xff, 0x0a])
}

/// ISO base media file format: a box of type `ftyp`, at any of the offsets a
/// `Free` or `Skip` box may push it to. A file of another type whose 5th to
/// 8th bytes happen to read `ftyp` is rare enough to accept: the only cost is
/// one file stored unchanged.
fn is_iso_media(input: &[u8]) -> bool {
    [4, 8, 12, 16]
        .iter()
        .any(|&at| input.get(at..at + 4) == Some(b"ftyp"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn prefix(rest: &[u8]) -> Vec<u8> {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(rest);
        bytes.resize(64, 0);
        bytes
    }

    #[test]
    fn compressed_image_and_video_formats_are_detected() {
        let png = b"\x89PNG\r\n\x1a\n";
        let heic = b"\x00\x00\x00\x18ftypheic";
        let avif = b"\x00\x00\x00\x1cftypavif";
        let mp4 = b"\x00\x00\x00\x20ftypisom";
        let webp = b"RIFF\x00\x00\x00\x00WEBPVP8 ";
        let cases: [&[u8]; 8] = [
            png,
            b"GIF87a",
            b"GIF89a",
            webp,
            heic,
            avif,
            mp4,
            &[0xff, 0x0a],
        ];
        for case in cases {
            assert!(is_precompressed(&prefix(case)), "{case:02x?}");
        }
    }

    #[test]
    fn a_leading_free_box_keeps_an_iso_media_file_detected() {
        let free = b"\x00\x00\x00\x08free\x00\x00\x00\x18ftypmif1";
        assert!(is_precompressed(&prefix(free)));
    }

    #[test]
    fn other_files_are_left_to_the_size_comparison() {
        let jpeg = b"\xff\xd8\xff\xe0\x00\x10JFIF";
        let tiff_ii = b"II\x2a\x00\x08\x00\x00\x00";
        let tiff_mm = b"MM\x00\x2a\x00\x00\x00\x08";
        let ftyp_off_a_box_offset = b"\xff\xd8\xff\xe1\x00\x10ftypheic";
        let cases: [&[u8]; 5] = [jpeg, tiff_ii, tiff_mm, ftyp_off_a_box_offset, b"hello"];
        for case in cases {
            assert!(!is_precompressed(&prefix(case)), "{case:02x?}");
        }
    }

    #[test]
    fn short_and_truncated_files_are_not_detected() {
        assert!(!is_precompressed(b""));
        assert!(!is_precompressed(b"\x89PNG"));
        assert!(!is_precompressed(b"RIFF"));
        assert!(!is_precompressed(b"\x00\x00\x00\x18fty"));
        assert!(!is_precompressed(
            b"\x00\x00\x00\x08free\x00\x00\x00\x18fty"
        ));
        assert!(!is_precompressed(&[0xff]));
    }
}
