//! `albumen index`, run as a user runs it: rebuild, status.
//!
//! Exit status is part of the interface: `0` when everything asked for
//! succeeded, `1` when anything was skipped, failed, or is not up to date.
//! The index is only a cache: none of these commands writes to a pack.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::{SystemTime, UNIX_EPOCH};

/// A JPEG, from the codecs crate's fixtures.
const JPEG: &[u8] = include_bytes!("../../albumen-codecs/tests/fixtures/gradient-baseline.jpg");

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

    fn index(&self) -> PathBuf {
        self.join("library").join("index.sqlite")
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

/// A path as the tool prints it when it is given with `/`.
fn slash(path: impl AsRef<std::path::Path>) -> String {
    path.as_ref()
        .display()
        .to_string()
        .replace(std::path::MAIN_SEPARATOR, "/")
}

/// A path as the tool prints a pack's: absolute, without the verbatim
/// `\\?\` prefix `fs::canonicalize` adds on Windows. A pack is printed by
/// the path the index stores, not the way it was given, and one machine's
/// temp folder may be spelled in its 8.3 short form while the tool
/// canonicalizes it to the long one.
fn absolute(path: &std::path::Path) -> String {
    let found = fs::canonicalize(path).expect("the file is there");
    let text = found.display().to_string();
    if let Some(rest) = text.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{rest}")
    } else if let Some(rest) = text.strip_prefix(r"\\?\") {
        rest.to_string()
    } else {
        text
    }
}

fn code(output: &Output) -> i32 {
    output.status.code().expect("an exit code")
}

/// A directory holding one pack of `count` files named `0.jpg` ...,
/// made with `albumen pack`.
fn packed(tag: &str, name: &str, count: usize) -> (TempDir, PathBuf) {
    let dir = TempDir::new(tag);
    let mut inputs = Vec::new();
    for i in 0..count {
        // Distinct bytes, so that no two files are duplicates.
        let path = dir.join(&format!("{name}-{i}.jpg"));
        let mut bytes = JPEG.to_vec();
        bytes.extend_from_slice(&i.to_le_bytes());
        fs::write(&path, &bytes).expect("write input");
        inputs.push(path);
    }
    let pack = dir.join(&format!("{name}.mva"));
    let mut args = vec![std::ffi::OsStr::new("pack"), pack.as_os_str()];
    args.extend(inputs.iter().map(|path| path.as_os_str()));
    let output = albumen(&args);
    assert_eq!(code(&output), 0, "{}", stderr(&output));
    (dir, pack)
}

/// Adds one more file to a pack and commits it, so that the file grows.
fn grow(dir: &TempDir, pack: &Path, name: &str, i: usize) {
    let path = dir.join(&format!("{name}-{i}.jpg"));
    let mut bytes = JPEG.to_vec();
    bytes.extend_from_slice(&i.to_le_bytes());
    fs::write(&path, &bytes).expect("write input");
    let output = albumen(&[
        std::ffi::OsStr::new("pack"),
        pack.as_os_str(),
        path.as_os_str(),
    ]);
    assert_eq!(code(&output), 0, "{}", stderr(&output));
}

#[test]
fn rebuild_makes_the_index_and_its_folder_and_status_agrees() {
    let (dir, pack) = packed("index-build", "photos", 2);
    let index = dir.index();
    assert!(!index.exists());

    let output = run(
        &dir,
        &[
            "index",
            "{dir}/library/index.sqlite",
            "rebuild",
            "{dir}/photos.mva",
        ],
    );
    assert_eq!(code(&output), 0, "{}{}", stdout(&output), stderr(&output));
    assert_eq!(stderr(&output), "", "nothing to warn about");
    let out = stdout(&output);
    assert!(
        out.contains(&format!("{}: 2 entries, ", absolute(&pack))),
        "{out}"
    );
    // Either spelling of the separator may be printed; the path is the same.
    assert!(
        slash(&out).contains(&format!(
            "index {}: 1 packs, 2 entries, 0 skipped",
            slash(&index)
        )),
        "{out}"
    );
    assert!(index.is_file(), "the index and its folder are made");

    let output = run(
        &dir,
        &[
            "index",
            "{dir}/library/index.sqlite",
            "status",
            "{dir}/photos.mva",
        ],
    );
    assert_eq!(code(&output), 0, "{}{}", stdout(&output), stderr(&output));
    let out = stdout(&output);
    assert!(out.contains("indexed, 2 entries"), "{out}");
    assert!(out.contains("1 of 1 packs up to date"), "{out}");
    assert_eq!(stderr(&output), "");

    // Indexed again, it is still up to date.
    let output = run(
        &dir,
        &[
            "index",
            "{dir}/library/index.sqlite",
            "rebuild",
            "{dir}/photos.mva",
        ],
    );
    assert_eq!(code(&output), 0, "{}", stderr(&output));
    assert_eq!(stderr(&output), "");
    let output = run(
        &dir,
        &[
            "index",
            "{dir}/library/index.sqlite",
            "status",
            "{dir}/photos.mva",
        ],
    );
    assert_eq!(code(&output), 0, "{}", stderr(&output));
    assert!(
        stdout(&output).contains("1 of 1 packs up to date"),
        "{}",
        stdout(&output)
    );
}

#[test]
fn status_before_any_index_says_so_and_makes_nothing() {
    let (dir, _) = packed("index-none-yet", "photos", 1);

    let output = run(
        &dir,
        &[
            "index",
            "{dir}/library/index.sqlite",
            "status",
            "{dir}/photos.mva",
        ],
    );

    assert_eq!(code(&output), 1);
    assert!(
        stderr(&output).contains("there is no index at"),
        "{}",
        stderr(&output)
    );
    assert!(
        stdout(&output).contains("not indexed"),
        "{}",
        stdout(&output)
    );
    assert!(
        !dir.join("library").exists(),
        "status makes neither the index nor its folder"
    );
}

#[test]
fn a_pack_that_changed_is_stale_until_indexed_again() {
    let (dir, pack) = packed("index-stale", "photos", 2);
    let rebuild = [
        "index",
        "{dir}/library/index.sqlite",
        "rebuild",
        "{dir}/photos.mva",
    ];
    let status = [
        "index",
        "{dir}/library/index.sqlite",
        "status",
        "{dir}/photos.mva",
    ];
    assert_eq!(code(&run(&dir, &rebuild)), 0);

    grow(&dir, &pack, "photos", 2);
    let output = run(&dir, &status);

    assert_eq!(code(&output), 1);
    let out = stdout(&output);
    assert!(out.contains("stale: 2 entries indexed at"), "{out}");
    assert!(out.contains("the file is"), "{out}");
    assert!(out.contains("longer)"), "{out}");
    assert!(out.contains("0 of 1 packs up to date"), "{out}");

    let output = run(&dir, &rebuild);
    assert_eq!(code(&output), 0, "{}", stderr(&output));
    assert!(
        stdout(&output).contains("1 packs, 3 entries, 0 skipped"),
        "{}",
        stdout(&output)
    );
    let output = run(&dir, &status);
    assert_eq!(code(&output), 0, "{}", stderr(&output));
    assert!(
        stdout(&output).contains("indexed, 3 entries"),
        "{}",
        stdout(&output)
    );
}

#[test]
fn a_deleted_pack_cannot_be_named_and_a_new_one_is_not_indexed() {
    let (dir, pack) = packed("index-gone", "photos", 1);
    let rebuild = ["index", "{dir}/library/index.sqlite", "rebuild", "{dir}"];
    let status = ["index", "{dir}/library/index.sqlite", "status", "{dir}"];
    assert_eq!(code(&run(&dir, &rebuild)), 0);

    fs::remove_file(&pack).expect("delete the pack");
    let (other, other_pack) = packed("index-other", "other", 1);
    let new_pack = dir.join("new.mva");
    fs::copy(&other_pack, &new_pack).expect("a pack never indexed");
    drop(other);
    let output = run(&dir, &status);

    assert_eq!(code(&output), 1);
    let out = stdout(&output);
    assert!(
        out.contains("new.mva") && out.contains("not indexed"),
        "{out}"
    );
    assert!(out.contains("0 of 1 packs up to date"), "{out}");
    // The deleted pack is still in the index, and was not among those given.
    assert!(
        stderr(&output).contains("1 pack in the index were not among those given"),
        "{}",
        stderr(&output)
    );

    // Named directly, the deleted pack is an error.
    let output = run(
        &dir,
        &[
            "index",
            "{dir}/library/index.sqlite",
            "status",
            "{dir}/photos.mva",
        ],
    );
    assert_eq!(code(&output), 1);
    assert!(
        stderr(&output).contains("there is no pack or folder at"),
        "{}",
        stderr(&output)
    );
}

#[test]
fn a_folder_means_its_packs_and_what_is_left_out_is_reported() {
    let (dir, _) = packed("index-folder", "photos", 2);
    // A journal beside the packs is skipped if the folder is given.
    let output = run(&dir, &["journal", "{dir}/journal.mva", "album", "Trip"]);
    assert_eq!(code(&output), 0, "{}", stderr(&output));
    fs::write(dir.join("notes.mva"), b"not a pack").expect("not a pack");

    let output = run(
        &dir,
        &["index", "{dir}/library/index.sqlite", "rebuild", "{dir}"],
    );

    assert_eq!(code(&output), 1, "a file that is not a pack fails the run");
    let err = stderr(&output);
    assert!(err.contains("SKIPPED, not indexed"), "{err}");
    assert!(err.contains("notes.mva"), "{err}");
    assert!(
        err.contains("journal.mva") && err.contains("journal"),
        "{err}"
    );
    let out = stdout(&output);
    assert!(out.contains("index "), "{out}");
    assert!(out.contains("1 packs, 2 entries, 2 skipped"), "{out}");
}

#[test]
fn rebuild_leaves_out_what_is_not_given_and_says_so() {
    let (dir, a) = packed("index-replace", "a", 1);
    let b = dir.join("b.mva");
    let input = dir.join("b-0.jpg");
    let mut bytes = JPEG.to_vec();
    bytes.push(9);
    fs::write(&input, &bytes).expect("write input");
    assert_eq!(
        code(&albumen(&[
            std::ffi::OsStr::new("pack"),
            b.as_os_str(),
            input.as_os_str()
        ])),
        0
    );
    assert_eq!(
        code(&run(
            &dir,
            &["index", "{dir}/library/index.sqlite", "rebuild", "{dir}"]
        )),
        0
    );

    let output = run(
        &dir,
        &[
            "index",
            "{dir}/library/index.sqlite",
            "rebuild",
            &format!("{}", a.display()),
        ],
    );

    assert_eq!(code(&output), 0, "{}", stderr(&output));
    assert!(
        stderr(&output).contains("1 pack the index held before were not among those given"),
        "{}",
        stderr(&output)
    );
    let out = stdout(&output);
    assert!(
        out.contains("index ") && out.contains("1 packs, 1 entries, 0 skipped"),
        "{out}"
    );
    let output = run(
        &dir,
        &[
            "index",
            "{dir}/library/index.sqlite",
            "status",
            &format!("{}", b.display()),
        ],
    );
    assert_eq!(code(&output), 1);
    assert!(
        stdout(&output).contains("not indexed"),
        "{}",
        stdout(&output)
    );
}

#[test]
fn a_path_that_is_not_there_is_an_error_and_the_index_is_untouched() {
    let (dir, _) = packed("index-no-path", "photos", 1);
    let index = dir.index();
    let rebuild = ["index", "{dir}/library/index.sqlite", "rebuild", "{dir}"];
    assert_eq!(code(&run(&dir, &rebuild)), 0);
    let before = fs::read(&index).expect("read the index");

    let output = run(
        &dir,
        &[
            "index",
            "{dir}/library/index.sqlite",
            "rebuild",
            "{dir}/no-such-folder",
        ],
    );

    assert_eq!(code(&output), 1);
    assert!(
        stderr(&output).contains("there is no pack or folder at"),
        "{}",
        stderr(&output)
    );
    assert_eq!(
        fs::read(&index).expect("read the index"),
        before,
        "the index is as it was"
    );

    let output = run(
        &dir,
        &[
            "index",
            "{dir}/library/index.sqlite",
            "status",
            "{dir}/no-such-folder",
        ],
    );
    assert_eq!(code(&output), 1);
}

#[test]
fn a_file_that_is_not_an_index_is_refused_and_left_alone() {
    let (dir, _) = packed("index-foreign", "photos", 1);
    let index = dir.join("not-an-index.sqlite");
    fs::write(&index, b"someone's file").expect("a file");

    let output = run(
        &dir,
        &[
            "index",
            "{dir}/not-an-index.sqlite",
            "rebuild",
            "{dir}/photos.mva",
        ],
    );

    assert_eq!(code(&output), 1);
    assert!(
        stderr(&output).contains("is not an Albumen index"),
        "{}",
        stderr(&output)
    );
    assert_eq!(fs::read(&index).expect("unchanged"), b"someone's file");
}

#[test]
fn the_index_is_never_the_only_copy_the_pack_is_never_written_to() {
    let (dir, _) = packed("index-untouched", "photos", 2);
    let index = dir.index();
    let rebuild = ["index", "{dir}/library/index.sqlite", "rebuild", "{dir}"];
    let status = ["index", "{dir}/library/index.sqlite", "status", "{dir}"];
    let files = |dir: &TempDir| -> Vec<(PathBuf, Vec<u8>)> {
        let mut all: Vec<(PathBuf, Vec<u8>)> = Vec::new();
        for entry in fs::read_dir(&dir.0).expect("list") {
            let path = entry.expect("entry").path();
            if path.is_file() && path.extension().is_some_and(|e| e == "mva") {
                all.push((path.clone(), fs::read(path).expect("read")));
            }
        }
        all.sort();
        all
    };
    let before = files(&dir);

    assert_eq!(code(&run(&dir, &rebuild)), 0);
    assert_eq!(code(&run(&dir, &status)), 0);

    assert_eq!(files(&dir), before, "no pack was written to");
    // Delete the index: everything is made again from the packs.
    fs::remove_file(&index).expect("delete the index");
    assert_eq!(code(&run(&dir, &rebuild)), 0);
    assert_eq!(code(&run(&dir, &status)), 0);
    assert!(stdout(&run(&dir, &status)).contains("1 of 1 packs up to date"));
}

/// The hash of the `i`th file `packed` writes: the JPEG with the counter
/// as `usize`, 8 bytes, exactly as `packed` appends it.
fn packed_hash(i: usize) -> String {
    let mut bytes = JPEG.to_vec();
    bytes.extend_from_slice(&i.to_le_bytes());
    hex(blake3::hash(&bytes).as_bytes())
}

/// 64 lowercase hexadecimal characters, as a hash is given and printed.
fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

#[test]
fn list_prints_every_entry_and_find_resolves_a_hash() {
    let (dir, _) = packed("index-list", "photos", 2);
    assert_eq!(
        code(&run(
            &dir,
            &[
                "index",
                "{dir}/library/index.sqlite",
                "rebuild",
                "{dir}/photos.mva"
            ]
        )),
        0
    );

    let output = run(&dir, &["index", "{dir}/library/index.sqlite", "list"]);
    assert_eq!(code(&output), 0, "{}{}", stdout(&output), stderr(&output));
    assert_eq!(stderr(&output), "");
    let out = stdout(&output);
    for i in 0..2 {
        assert!(
            out.contains(&packed_hash(i))
                && out.contains("codec 2 at offset")
                && out.contains("photos.mva"),
            "missing file {i}: {out}"
        );
    }
    assert!(out.contains("2 entries in 1 pack"), "{out}");

    let hash = packed_hash(1);
    let output = run(
        &dir,
        &["index", "{dir}/library/index.sqlite", "find", &hash],
    );
    assert_eq!(code(&output), 0, "{}{}", stdout(&output), stderr(&output));
    assert_eq!(stderr(&output), "", "no duplicate note for one pack");
    let out = stdout(&output);
    assert!(out.contains(&hash), "{out}");
    assert!(
        out.contains("bytes, ") && out.contains("codec Lepton)"),
        "{out}"
    );
    assert!(out.contains("in ") && out.contains("photos.mva"), "{out}");
}

#[test]
fn find_notes_when_several_indexed_packs_hold_the_hash() {
    let (dir, _) = packed("index-dup", "a", 1);
    // The same bytes packed again, in a pack of a higher path.
    let same = dir.join("a-0.jpg");
    assert_eq!(
        code(&albumen(&[
            std::ffi::OsStr::new("pack"),
            dir.join("b.mva").as_os_str(),
            same.as_os_str(),
        ])),
        0
    );
    assert_eq!(
        code(&run(
            &dir,
            &["index", "{dir}/library/index.sqlite", "rebuild", "{dir}"]
        )),
        0
    );

    let output = run(
        &dir,
        &[
            "index",
            "{dir}/library/index.sqlite",
            "find",
            &packed_hash(0),
        ],
    );

    assert_eq!(code(&output), 0, "{}{}", stdout(&output), stderr(&output));
    let err = stderr(&output);
    assert!(
        err.contains("2 of the packs indexed hold this hash"),
        "{err}"
    );
    let out = stdout(&output);
    assert!(out.contains("a.mva"), "{out}");
    assert!(
        !out.contains("b.mva"),
        "the lowest path is printed, not the other: {out}"
    );
}

#[test]
fn find_says_when_the_hash_is_in_no_indexed_pack() {
    let (dir, _) = packed("index-find-miss", "photos", 1);
    assert_eq!(
        code(&run(
            &dir,
            &[
                "index",
                "{dir}/library/index.sqlite",
                "rebuild",
                "{dir}/photos.mva"
            ]
        )),
        0
    );

    let nowhere = hex(blake3::hash(b"never packed").as_bytes());
    let output = run(
        &dir,
        &["index", "{dir}/library/index.sqlite", "find", &nowhere],
    );

    assert_eq!(code(&output), 1);
    let err = stderr(&output);
    assert!(err.contains("is in no indexed pack"), "{err}");
    assert!(err.contains("rebuild"), "{err}");
    assert_eq!(stdout(&output), "");
}

#[test]
fn list_and_find_without_an_index_fail_and_make_nothing() {
    let (dir, _) = packed("index-list-none", "photos", 1);

    let output = run(&dir, &["index", "{dir}/library/index.sqlite", "list"]);

    assert_eq!(code(&output), 1);
    assert!(
        stderr(&output).contains("there is no index at"),
        "{}",
        stderr(&output)
    );
    assert!(!dir.join("library").exists());

    let output = run(
        &dir,
        &[
            "index",
            "{dir}/library/index.sqlite",
            "find",
            &packed_hash(0),
        ],
    );
    assert_eq!(code(&output), 1);
    assert!(
        stderr(&output).contains("there is no index at"),
        "{}",
        stderr(&output)
    );
}

/// A JPEG whose EXIF says orientation 6, made by "Albumen Cameras AC-1",
/// taken 2024-07-01 12:34:56, 640x480.
const CAMERA: &[u8] = include_bytes!("../../albumen-core/tests/fixtures/exif-camera.jpg");

#[test]
fn photos_fills_the_metadata_and_find_says_it() {
    let (dir, pack) = packed("index-photos", "photos", 1);
    // The camera fixture is packed as a second input, so the pack holds
    // a Lepton-compressed JPEG with EXIF.
    let camera = dir.join("camera.jpg");
    fs::write(&camera, CAMERA).expect("write camera");
    assert_eq!(
        code(&albumen(&[
            std::ffi::OsStr::new("pack"),
            pack.as_os_str(),
            camera.as_os_str(),
        ])),
        0
    );
    assert_eq!(
        code(&run(
            &dir,
            &[
                "index",
                "{dir}/library/index.sqlite",
                "rebuild",
                "{dir}/photos.mva"
            ]
        )),
        0
    );

    let output = run(
        &dir,
        &[
            "index",
            "{dir}/library/index.sqlite",
            "photos",
            "{dir}/photos.mva",
        ],
    );
    assert_eq!(code(&output), 0, "{}{}", stdout(&output), stderr(&output));
    let out = stdout(&output);
    assert!(out.contains("2 extracted, 0 already there"), "{out}");
    assert!(out.contains("metadata for 2 originals"), "{out}");

    // `find` says what the original is, and what its camera wrote.
    let hash = hex(blake3::hash(CAMERA).as_bytes());
    let output = run(
        &dir,
        &["index", "{dir}/library/index.sqlite", "find", &hash],
    );
    assert_eq!(code(&output), 0, "{}{}", stdout(&output), stderr(&output));
    let out = stdout(&output);
    assert!(
        out.contains("640x480") && out.contains("orientation 6"),
        "{out}"
    );
    assert!(out.contains("taken 2024-07-01 12:34:56"), "{out}");
    assert!(out.contains("Albumen Cameras AC-1"), "{out}");
    assert!(out.contains("no GPS is recorded"), "{out}");

    // A second run skips; --again reads again.
    let output = run(
        &dir,
        &[
            "index",
            "{dir}/library/index.sqlite",
            "photos",
            "{dir}/photos.mva",
        ],
    );
    assert_eq!(code(&output), 0, "{}{}", stdout(&output), stderr(&output));
    assert!(
        stdout(&output).contains("0 extracted, 2 already there"),
        "{}",
        stdout(&output)
    );
    let output = run(
        &dir,
        &[
            "index",
            "{dir}/library/index.sqlite",
            "photos",
            "--again",
            "{dir}/photos.mva",
        ],
    );
    assert_eq!(code(&output), 0, "{}{}", stdout(&output), stderr(&output));
    assert!(
        stdout(&output).contains("2 extracted, 0 already there"),
        "{}",
        stdout(&output)
    );
}

#[test]
fn an_entry_that_is_no_image_is_listed_and_the_run_still_succeeds() {
    let (dir, pack) = packed("index-photos-not-image", "photos", 1);
    let notes = dir.join("notes.txt");
    fs::write(&notes, b"not an image").expect("write notes");
    assert_eq!(
        code(&albumen(&[
            std::ffi::OsStr::new("pack"),
            pack.as_os_str(),
            notes.as_os_str(),
        ])),
        0
    );
    assert_eq!(
        code(&run(
            &dir,
            &[
                "index",
                "{dir}/library/index.sqlite",
                "rebuild",
                "{dir}/photos.mva"
            ]
        )),
        0
    );

    let output = run(
        &dir,
        &[
            "index",
            "{dir}/library/index.sqlite",
            "photos",
            "{dir}/photos.mva",
        ],
    );

    assert_eq!(code(&output), 0, "{}{}", stdout(&output), stderr(&output));
    let err = stderr(&output);
    assert!(
        err.contains("no metadata, not an image this tool reads: notes.txt"),
        "{err}"
    );
}

#[test]
fn photos_without_an_index_says_rebuild_first() {
    let (dir, _) = packed("index-photos-none", "photos", 1);

    let output = run(
        &dir,
        &[
            "index",
            "{dir}/library/index.sqlite",
            "photos",
            "{dir}/photos.mva",
        ],
    );

    assert_eq!(code(&output), 1);
    let err = stderr(&output);
    assert!(err.contains("there is no index at"), "{err}");
    assert!(err.contains("rebuild"), "{err}");
    assert!(!dir.join("library").exists(), "photos makes nothing");
}

const DATED_2020: &[u8] = include_bytes!("../../albumen-core/tests/fixtures/exif-date-2020.jpg");
const DATED_2023: &[u8] = include_bytes!("../../albumen-core/tests/fixtures/exif-date-2023.jpg");

#[test]
fn list_taken_sorts_by_the_date_the_camera_wrote() {
    let (dir, pack) = packed("index-list-taken", "photos", 1);
    let older = dir.join("older.jpg");
    let newer = dir.join("newer.jpg");
    fs::write(&older, DATED_2020).expect("write older");
    fs::write(&newer, DATED_2023).expect("write newer");
    for input in [&older, &newer] {
        assert_eq!(
            code(&albumen(&[
                std::ffi::OsStr::new("pack"),
                pack.as_os_str(),
                input.as_os_str(),
            ])),
            0
        );
    }
    assert_eq!(
        code(&run(
            &dir,
            &[
                "index",
                "{dir}/library/index.sqlite",
                "rebuild",
                "{dir}/photos.mva"
            ]
        )),
        0
    );
    assert_eq!(
        code(&run(
            &dir,
            &[
                "index",
                "{dir}/library/index.sqlite",
                "photos",
                "{dir}/photos.mva"
            ]
        )),
        0
    );

    let output = run(
        &dir,
        &["index", "{dir}/library/index.sqlite", "list", "--taken"],
    );
    assert_eq!(code(&output), 0, "{}{}", stdout(&output), stderr(&output));
    let out = stdout(&output);
    assert!(
        out.contains("taken 2020-01-01") || out.contains("2020-01-01 08:00:00"),
        "{out}"
    );
    let older_at = out.find("2020-01-01").expect("the older date");
    let newer_at = out.find("2023-12-24").expect("the newer date");
    assert!(older_at < newer_at, "oldest first: {out}");
    assert!(out.contains("2 of 3 entries have a date taken"), "{out}");
    assert!(
        !out.contains("photos-0.jpg"),
        "the undated entry is not in the date list: {out}"
    );
}

#[test]
fn search_finds_names_exactly_and_says_so() {
    let (dir, _) = packed("index-search", "trip", 2);
    assert_eq!(
        code(&run(
            &dir,
            &[
                "index",
                "{dir}/library/index.sqlite",
                "rebuild",
                "{dir}/trip.mva"
            ]
        )),
        0
    );

    let output = run(
        &dir,
        &["index", "{dir}/library/index.sqlite", "search", "trip-0"],
    );
    assert_eq!(code(&output), 0, "{}{}", stdout(&output), stderr(&output));
    let out = stdout(&output);
    assert!(out.contains("trip-0.jpg"), "{out}");
    assert!(!out.contains("trip-1.jpg"), "{out}");
    assert!(out.contains("1 entry with trip-0 in the name"), "{out}");

    let output = run(
        &dir,
        &["index", "{dir}/library/index.sqlite", "search", "trip"],
    );
    assert_eq!(code(&output), 0, "{}{}", stdout(&output), stderr(&output));
    assert!(
        stdout(&output).contains("2 entries with trip in the name"),
        "{}",
        stdout(&output)
    );

    // Exact bytes: upper case finds nothing in a lower-case name.
    let output = run(
        &dir,
        &["index", "{dir}/library/index.sqlite", "search", "TRIP"],
    );
    assert_eq!(code(&output), 0);
    assert!(
        stdout(&output).contains("0 entries with TRIP"),
        "{}",
        stdout(&output)
    );

    // And with no index, the same refusal the other queries give.
    let output = run(
        &dir,
        &["index", "{dir}/library/index.sqlite2", "search", "trip"],
    );
    assert_eq!(code(&output), 1);
    assert!(
        stderr(&output).contains("there is no index at"),
        "{}",
        stderr(&output)
    );
}

#[test]
fn list_filters_by_camera_and_date_range_and_validates_the_dates() {
    let (dir, pack) = packed("index-filter", "photos", 1);
    let camera = dir.join("camera.jpg");
    fs::write(&camera, CAMERA).expect("write camera");
    let older = dir.join("older.jpg");
    fs::write(&older, DATED_2020).expect("write older");
    for input in [&camera, &older] {
        assert_eq!(
            code(&albumen(&[
                std::ffi::OsStr::new("pack"),
                pack.as_os_str(),
                input.as_os_str(),
            ])),
            0
        );
    }
    assert_eq!(
        code(&run(
            &dir,
            &[
                "index",
                "{dir}/library/index.sqlite",
                "rebuild",
                "{dir}/photos.mva"
            ]
        )),
        0
    );
    assert_eq!(
        code(&run(
            &dir,
            &[
                "index",
                "{dir}/library/index.sqlite",
                "photos",
                "{dir}/photos.mva"
            ]
        )),
        0
    );

    // A camera filter implies --taken and matches make or model.
    let output = run(
        &dir,
        &[
            "index",
            "{dir}/library/index.sqlite",
            "list",
            "--camera",
            "AC-1",
        ],
    );
    assert_eq!(code(&output), 0, "{}{}", stdout(&output), stderr(&output));
    let out = stdout(&output);
    assert!(
        out.contains("camera.jpg") && out.contains("2024-07-01"),
        "{out}"
    );
    assert!(!out.contains("older.jpg"), "{out}");
    assert!(out.contains(", filtered"), "{out}");

    // A date range, both bounds inclusive.
    let output = run(
        &dir,
        &[
            "index",
            "{dir}/library/index.sqlite",
            "list",
            "--from",
            "2020-01-01",
            "--to",
            "2020-01-01",
        ],
    );
    assert_eq!(code(&output), 0, "{}{}", stdout(&output), stderr(&output));
    let out = stdout(&output);
    assert!(
        out.contains("older.jpg") && out.contains("2020-01-01"),
        "{out}"
    );
    assert!(!out.contains("camera.jpg"), "{out}");

    // A date that is not a date is refused before anything is printed.
    let output = run(
        &dir,
        &[
            "index",
            "{dir}/library/index.sqlite",
            "list",
            "--from",
            "yesterday",
        ],
    );
    assert_eq!(code(&output), 1);
    let err = stderr(&output);
    assert!(err.contains("is not a date"), "{err}");
    assert!(err.contains("2024-12-31"), "{err}");
    assert_eq!(stdout(&output), "", "{out}");

    // A camera with no matches is a valid answer, not an error.
    let output = run(
        &dir,
        &[
            "index",
            "{dir}/library/index.sqlite",
            "list",
            "--camera",
            "Nikon",
        ],
    );
    assert_eq!(code(&output), 0);
    assert!(
        stdout(&output).contains("0 of 3 entries"),
        "{}",
        stdout(&output)
    );
}
