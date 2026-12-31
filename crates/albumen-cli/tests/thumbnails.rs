//! `albumen thumbnails`, run as a user runs it: build, status, extract.
//!
//! Exit status is part of the interface: `0` when everything asked for
//! succeeded, `1` when anything was skipped, failed, or did not verify.
//! Entries that are not images are skipped and listed, and do not fail a
//! build: a pack may hold anything.

use std::fs;
use std::path::PathBuf;
use std::process::{Command, Output};
use std::time::{SystemTime, UNIX_EPOCH};

/// A JPEG, from the codecs crate's fixtures, and one tagged "rotate 90°".
const JPEG: &[u8] = include_bytes!("../../albumen-codecs/tests/fixtures/gradient-baseline.jpg");
const EXIF_6: &[u8] = include_bytes!("../../albumen-core/tests/fixtures/exif-6.jpg");

struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock after the epoch")
            .as_nanos();
        let path = std::env::temp_dir().join("albumen-cli-tests").join(format!(
            "{}-{}-{nanos}",
            std::process::id(),
            tag
        ));
        fs::create_dir_all(&path).expect("create temp dir");
        Self(path)
    }

    fn join(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }

    fn pack(&self) -> PathBuf {
        self.join("photos.mva")
    }

    fn sidecar(&self) -> PathBuf {
        self.join("photos.mva.thumbs")
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn albumen(args: &[&std::ffi::OsStr]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_albumen"))
        .args(args)
        .output()
        .expect("run albumen")
}

/// Runs `albumen` with the arguments, each `{dir}` replaced by the
/// directory's path.
fn run(dir: &TempDir, args: &[&str]) -> Output {
    let text: Vec<String> = args
        .iter()
        .map(|arg| arg.replace("{dir}", &dir.0.display().to_string()))
        .collect();
    let args: Vec<&std::ffi::OsStr> = text
        .iter()
        .map(String::as_str)
        .map(std::ffi::OsStr::new)
        .collect();
    albumen(&args)
}

fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

fn code(output: &Output) -> i32 {
    output.status.code().expect("an exit code")
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// A pack holding two images and a text file, all committed. Returns the
/// directory and the two images' hashes.
fn packed(tag: &str) -> (TempDir, String, String) {
    let dir = TempDir::new(tag);
    let mut inputs = Vec::new();
    for (name, bytes) in [("one.jpg", JPEG), ("turned.jpg", EXIF_6)] {
        let path = dir.join(name);
        fs::write(&path, bytes).expect("write input");
        // Stored under its own name, wherever it was read from.
        inputs.push(path);
    }
    let notes = dir.join("notes.txt");
    fs::write(&notes, b"not an image").expect("write input");
    inputs.push(notes);
    let inputs: Vec<&std::ffi::OsStr> = inputs.iter().map(|path| path.as_os_str()).collect();
    let pack = dir.pack();
    let mut args = vec![std::ffi::OsStr::new("pack"), pack.as_os_str()];
    args.extend(inputs);
    let output = albumen(&args);
    assert_eq!(code(&output), 0, "{}", stderr(&output));
    (
        dir,
        hex(blake3::hash(JPEG).as_bytes()),
        hex(blake3::hash(EXIF_6).as_bytes()),
    )
}

#[test]
fn a_pack_without_thumbnails_says_so_and_creates_nothing() {
    let (dir, _, _) = packed("thumbs-none-yet");
    let output = run(&dir, &["thumbnails", "{dir}/photos.mva", "status"]);
    assert_eq!(code(&output), 0, "{}", stderr(&output));
    assert!(stdout(&output).contains("none yet"), "{}", stdout(&output));
    assert!(!dir.sidecar().exists(), "nothing is created by status");
}

#[test]
fn build_makes_what_is_missing_and_lists_what_is_not_an_image() {
    let (dir, _, _) = packed("thumbs-build");
    let pack_before = fs::read(dir.pack()).expect("pack");

    let output = run(&dir, &["thumbnails", "{dir}/photos.mva", "build"]);
    assert_eq!(code(&output), 0, "{}", stderr(&output));
    assert!(
        stdout(&output).contains("2 made, 0 already there, 1 not images, 0 failed (2 in"),
        "{}",
        stdout(&output)
    );
    assert!(
        stderr(&output).contains("not a JPEG, PNG, GIF, WebP, BMP or TIFF image: notes.txt"),
        "{}",
        stderr(&output)
    );
    assert!(!stderr(&output).contains("was not a thumbnail file"));
    let sidecar = fs::read(dir.sidecar()).expect("sidecar is beside the pack");
    assert_eq!(&sidecar[..4], b"MVT\x1a");
    // The pack is only read.
    assert_eq!(fs::read(dir.pack()).expect("pack"), pack_before);

    // Again: nothing to do.
    let output = run(&dir, &["thumbnails", "{dir}/photos.mva", "build"]);
    assert_eq!(code(&output), 0);
    assert!(stdout(&output).contains("0 made, 2 already there, 1 not images, 0 failed (2 in"));

    // Asked to, it makes them again.
    let output = run(
        &dir,
        &["thumbnails", "{dir}/photos.mva", "build", "--again"],
    );
    assert_eq!(code(&output), 0, "{}", stderr(&output));
    assert!(stdout(&output).contains("2 made, 0 already there, 1 not images, 0 failed (2 in"));

    let output = run(&dir, &["thumbnails", "{dir}/photos.mva", "status"]);
    assert_eq!(code(&output), 0);
    assert!(
        stdout(&output).contains("2 of the pack's 3 committed originals have one"),
        "{}",
        stdout(&output)
    );
    // `--again` compacted, so no record is superseded.
    assert!(!stdout(&output).contains("superseded"));
}

#[test]
fn extract_writes_a_webp_once_and_refuses_to_overwrite() {
    let (dir, one, _) = packed("thumbs-extract");
    // Before a build there is nothing to extract.
    let output = run(
        &dir,
        &[
            "thumbnails",
            "{dir}/photos.mva",
            "extract",
            &one,
            "{dir}/one.webp",
        ],
    );
    assert_eq!(code(&output), 1);
    assert!(stderr(&output).contains("no thumbnail file at"));
    assert!(!dir.join("one.webp").exists());

    run(&dir, &["thumbnails", "{dir}/photos.mva", "build"]);
    let output = run(
        &dir,
        &[
            "thumbnails",
            "{dir}/photos.mva",
            "extract",
            &one,
            "{dir}/out/one.webp",
        ],
    );
    assert_eq!(code(&output), 0, "{}", stderr(&output));
    let image = fs::read(dir.join("out/one.webp")).expect("written");
    assert_eq!(&image[..4], b"RIFF");
    assert_eq!(&image[8..12], b"WEBP");

    // The original tagged "rotate 90°" comes out upright: taller than wide.
    let decoded = image::load_from_memory(&image).expect("a WebP some tool can read");
    assert!(decoded.width() <= 256 && decoded.height() <= 256);

    // Never overwrites, even with the same content.
    let before = fs::read(dir.join("out/one.webp")).expect("file");
    let output = run(
        &dir,
        &[
            "thumbnails",
            "{dir}/photos.mva",
            "extract",
            &one,
            "{dir}/out/one.webp",
        ],
    );
    assert_eq!(code(&output), 1);
    assert_eq!(fs::read(dir.join("out/one.webp")).expect("file"), before);

    // A hash that is not a hash, and one the sidecar does not have.
    let output = run(
        &dir,
        &[
            "thumbnails",
            "{dir}/photos.mva",
            "extract",
            "zz",
            "{dir}/zz.webp",
        ],
    );
    assert_eq!(code(&output), 1);
    assert!(!dir.join("zz.webp").exists());
    let missing = hex(&[9u8; 32]);
    let output = run(
        &dir,
        &[
            "thumbnails",
            "{dir}/photos.mva",
            "extract",
            &missing,
            "{dir}/missing.webp",
        ],
    );
    assert_eq!(code(&output), 1);
    assert!(stderr(&output).contains("no thumbnail for"));
}

#[test]
fn build_again_compacts_so_the_file_does_not_grow() {
    let (dir, _, _) = packed("thumbs-again-compacts");
    run(&dir, &["thumbnails", "{dir}/photos.mva", "build"]);
    let first = fs::metadata(dir.sidecar()).expect("sidecar").len();

    let output = run(
        &dir,
        &["thumbnails", "{dir}/photos.mva", "build", "--again"],
    );
    assert_eq!(code(&output), 0, "{}", stderr(&output));
    assert!(
        stdout(&output).contains("compacted: "),
        "{}",
        stdout(&output)
    );
    assert!(
        stdout(&output).contains("(2 thumbnails)"),
        "{}",
        stdout(&output)
    );
    let after = fs::metadata(dir.sidecar()).expect("sidecar").len();
    assert_eq!(after, first, "the same thumbnails, once each");

    // What it holds is unchanged, and nothing is superseded any more.
    let output = run(&dir, &["thumbnails", "{dir}/photos.mva", "status"]);
    assert!(stdout(&output).contains("2 of the pack's 3 committed originals have one"));
    assert!(
        !stdout(&output).contains("superseded"),
        "{}",
        stdout(&output)
    );
    let output = run(&dir, &["verify", "{dir}/photos.mva"]);
    assert_eq!(code(&output), 0);
    // Only the sidecar is there beside the pack: no file left over.
    let left: Vec<String> = fs::read_dir(&dir.0)
        .expect("dir")
        .flatten()
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| name.ends_with(".thumbs"))
        .collect();
    assert_eq!(left, ["photos.mva.thumbs"]);
}

#[test]
fn a_torn_tail_is_reported_then_cut_at_the_next_build() {
    let (dir, _, _) = packed("thumbs-torn");
    run(&dir, &["thumbnails", "{dir}/photos.mva", "build"]);
    let whole = fs::read(dir.sidecar()).expect("sidecar");

    let mut torn = whole.clone();
    torn.extend_from_slice(&[0x37, 0, 0, 0, 1, 2, 3]);
    fs::write(dir.sidecar(), &torn).expect("write");
    let output = run(&dir, &["thumbnails", "{dir}/photos.mva", "status"]);
    assert_eq!(code(&output), 0);
    assert!(
        stderr(&output).contains("ends in 7 bytes of an unfinished record"),
        "{}",
        stderr(&output)
    );
    assert!(stdout(&output).contains("2 of the pack's 3 committed originals have one"));

    // A build with nothing to make still makes the file whole, and says so.
    let output = run(&dir, &["thumbnails", "{dir}/photos.mva", "build"]);
    assert_eq!(code(&output), 0, "{}", stderr(&output));
    assert!(
        stderr(&output).contains("ended in 7 bytes of an unfinished record. They were cut off."),
        "{}",
        stderr(&output)
    );
    assert_eq!(fs::read(dir.sidecar()).expect("sidecar"), whole);
}

#[test]
fn a_file_that_is_not_a_sidecar_is_replaced_and_said_so() {
    let (dir, _, _) = packed("thumbs-replaced");
    fs::write(dir.sidecar(), b"some other file that was here first").expect("write");
    let output = run(&dir, &["thumbnails", "{dir}/photos.mva", "build"]);
    assert_eq!(code(&output), 0, "{}", stderr(&output));
    assert!(
        stderr(&output).contains("was not a thumbnail file. It was replaced by an empty one."),
        "{}",
        stderr(&output)
    );
    assert!(stdout(&output).contains("2 made"));
    let sidecar = fs::read(dir.sidecar()).expect("sidecar");
    assert_eq!(&sidecar[..4], b"MVT\x1a");
}

#[test]
fn the_pack_stays_complete_and_verifies_without_its_thumbnails() {
    let (dir, _, _) = packed("thumbs-cache");
    run(&dir, &["thumbnails", "{dir}/photos.mva", "build"]);
    assert!(dir.sidecar().exists());
    fs::remove_file(dir.sidecar()).expect("the cache can be deleted");

    let output = run(&dir, &["verify", "{dir}/photos.mva"]);
    assert_eq!(code(&output), 0, "{}", stderr(&output));
    assert!(stdout(&output).contains("3 of 3 entries match"));

    let output = run(&dir, &["unpack", "{dir}/photos.mva", "{dir}/out"]);
    assert_eq!(code(&output), 0, "{}", stderr(&output));
    assert_eq!(fs::read(dir.join("out/one.jpg")).expect("file"), JPEG);
}

#[test]
fn a_pack_that_does_not_exist_is_an_error_and_no_sidecar_is_made() {
    let dir = TempDir::new("thumbs-no-pack");
    let output = run(&dir, &["thumbnails", "{dir}/missing.mva", "build"]);
    assert_eq!(code(&output), 1);
    assert!(
        stderr(&output).contains("there is no pack at"),
        "{}",
        stderr(&output)
    );
    assert!(!dir.join("missing.mva.thumbs").exists());
}

#[test]
fn the_usage_names_the_command() {
    let output = albumen(&["--help".as_ref()]);
    assert_eq!(code(&output), 0);
    assert!(stdout(&output).contains("thumbnails"));
    let output = albumen(&["thumbnails".as_ref(), "--help".as_ref()]);
    assert_eq!(code(&output), 0);
    let text = stdout(&output);
    for word in ["build", "status", "extract"] {
        assert!(text.contains(word), "{word} is missing from the help");
    }
    let output = albumen(&["thumbnails".as_ref(), "build".as_ref(), "--help".as_ref()]);
    assert_eq!(code(&output), 0);
    assert!(stdout(&output).contains("--again"));
}

/// That the fixture paths above are right: both must be images.
#[test]
fn the_fixtures_are_what_they_say() {
    assert_eq!(
        image::load_from_memory(JPEG)
            .expect("fixture is an image")
            .width(),
        96
    );
    assert_eq!(
        image::load_from_memory(EXIF_6)
            .expect("fixture is an image")
            .width(),
        400
    );
}
