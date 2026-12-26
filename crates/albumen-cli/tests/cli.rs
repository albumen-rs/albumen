//! The `albumen` binary, run as a user runs it.
//!
//! Exit status is part of the interface: `0` only when everything asked for
//! succeeded, `1` when anything was skipped, failed, or did not verify.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::{SystemTime, UNIX_EPOCH};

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

fn run(_dir: &TempDir, args: &[&str]) -> Output {
    let args: Vec<&std::ffi::OsStr> = args.iter().map(std::ffi::OsStr::new).collect();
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

/// Everything under `root`, as (relative path with `/`, bytes).
fn tree(root: &Path) -> Vec<(String, Vec<u8>)> {
    let mut out = Vec::new();
    let mut queue = vec![root.to_path_buf()];
    while let Some(dir) = queue.pop() {
        for entry in fs::read_dir(&dir).expect("read dir").flatten() {
            let path = entry.path();
            if path.is_dir() {
                queue.push(path);
            } else {
                let relative = path.strip_prefix(root).expect("under root");
                let name = relative
                    .components()
                    .map(|c| c.as_os_str().to_string_lossy().into_owned())
                    .collect::<Vec<_>>()
                    .join("/");
                out.push((name, fs::read(&path).expect("read file")));
            }
        }
    }
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out
}

fn make_library(dir: &TempDir) {
    let base = dir.join("photos/2024/Trip");
    fs::create_dir_all(&base).expect("create dirs");
    fs::create_dir_all(dir.join("photos/2024/Paris")).expect("create dirs");
    fs::write(
        base.join("a.jpg"),
        b"fake jpeg bytes, repetitive repetitive repetitive",
    )
    .expect("write");
    fs::write(base.join("b.jpg"), b"another fake jpeg").expect("write");
    fs::write(
        dir.join("photos/2024/Paris/eiffel.jpg"),
        b"a third photo, different from the others",
    )
    .expect("write");
    // A duplicate of a.jpg under another directory.
    fs::write(
        dir.join("photos/2024/Paris/copy.jpg"),
        b"fake jpeg bytes, repetitive repetitive repetitive",
    )
    .expect("write");
}

#[test]
fn version() {
    let output = run(&TempDir::new("version"), &["version"]);
    assert_eq!(code(&output), 0);
    assert!(
        stdout(&output).starts_with("albumen "),
        "{}",
        stdout(&output)
    );
}

#[test]
fn pack_then_verify_then_unpack_gives_the_same_files_back() {
    let dir = TempDir::new("round-trip");
    make_library(&dir);
    let photos = dir.join("photos");
    let photos = photos.to_str().expect("utf-8 path");
    let pack = dir.join("library.mva");
    let pack = pack.to_str().expect("utf-8 path");
    let out = dir.join("out");
    let out = out.to_str().expect("utf-8 path");
    let before = tree(&dir.join("photos"));

    let packed = run(&dir, &["pack", pack, photos]);
    assert_eq!(code(&packed), 0, "{}", stderr(&packed));
    assert!(stdout(&packed).contains("3 added"), "{}", stdout(&packed));
    assert!(
        stdout(&packed).contains("1 already present"),
        "{}",
        stdout(&packed)
    );

    let verified = run(&dir, &["verify", pack]);
    assert_eq!(code(&verified), 0, "{}", stderr(&verified));
    assert!(
        stdout(&verified).contains("4 of 4 entries match"),
        "{}",
        stdout(&verified)
    );

    let reported = run(&dir, &["report", pack]);
    assert_eq!(code(&reported), 0);
    assert!(
        stdout(&reported).contains("result:  healthy"),
        "{}",
        stdout(&reported)
    );

    let unpacked = run(&dir, &["unpack", pack, out]);
    assert_eq!(code(&unpacked), 0, "{}", stderr(&unpacked));
    assert!(
        stdout(&unpacked).contains("4 files written"),
        "{}",
        stdout(&unpacked)
    );
    assert_eq!(
        tree(&dir.join("out/photos")),
        before,
        "every file comes back exactly"
    );

    // The originals were never touched.
    assert_eq!(tree(&dir.join("photos")), before);
}

#[test]
fn packing_again_adds_nothing_and_says_so() {
    let dir = TempDir::new("pack-twice");
    make_library(&dir);
    let photos = dir.join("photos");
    let photos = photos.to_str().expect("utf-8 path");
    let pack = dir.join("library.mva");
    let pack = pack.to_str().expect("utf-8 path");
    assert_eq!(code(&run(&dir, &["pack", pack, photos])), 0);
    let again = run(&dir, &["pack", pack, photos]);
    assert_eq!(code(&again), 0, "{}", stderr(&again));
    assert!(stdout(&again).contains("0 added"), "{}", stdout(&again));
    assert!(
        stdout(&again).contains("4 already present"),
        "{}",
        stdout(&again)
    );
    assert_eq!(code(&run(&dir, &["verify", pack])), 0);
}

#[test]
fn a_file_that_cannot_be_read_is_skipped_with_exit_status_one() {
    let dir = TempDir::new("skipped");
    make_library(&dir);
    let good = dir.join("photos/2024/Trip/a.jpg");
    let good = good.to_str().expect("utf-8 path");
    let missing = dir.join("photos/does-not-exist.jpg");
    let missing = missing.to_str().expect("utf-8 path");
    let pack = dir.join("library.mva");
    let pack = pack.to_str().expect("utf-8 path");
    let output = run(&dir, &["pack", pack, good, missing]);
    assert_eq!(
        code(&output),
        1,
        "a skipped file is reported in the exit status"
    );
    assert!(stdout(&output).contains("1 added"), "{}", stdout(&output));
    assert!(stderr(&output).contains("skipped"), "{}", stderr(&output));
    assert!(
        stderr(&output).contains("cannot read"),
        "{}",
        stderr(&output)
    );
    // The good file was still committed.
    assert_eq!(code(&run(&dir, &["verify", pack])), 0);
}

#[test]
fn a_damaged_pack_fails_verification_with_exit_status_one() {
    let dir = TempDir::new("damaged");
    make_library(&dir);
    let photos = dir.join("photos");
    let photos = photos.to_str().expect("utf-8 path");
    let pack = dir.join("library.mva");
    let pack = pack.to_str().expect("utf-8 path");
    assert_eq!(code(&run(&dir, &["pack", pack, photos])), 0);

    let mut bytes = fs::read(pack).expect("read");
    // Somewhere inside the first block's data.
    bytes[80] ^= 0x01;
    fs::write(pack, &bytes).expect("write");

    let output = run(&dir, &["verify", pack]);
    assert_eq!(code(&output), 1);
    assert!(stderr(&output).contains("damaged"), "{}", stderr(&output));
    assert!(!stdout(&output).contains("4 of 4"), "{}", stdout(&output));
}

#[test]
fn unpack_never_overwrites_and_says_which_files_it_left_alone() {
    let dir = TempDir::new("no-overwrite");
    make_library(&dir);
    let photos = dir.join("photos");
    let photos = photos.to_str().expect("utf-8 path");
    let pack = dir.join("library.mva");
    let pack = pack.to_str().expect("utf-8 path");
    let out = dir.join("out");
    let out = out.to_str().expect("utf-8 path");
    assert_eq!(code(&run(&dir, &["pack", pack, photos])), 0);
    assert_eq!(code(&run(&dir, &["unpack", pack, out])), 0);
    fs::write(
        dir.join("out/photos/2024/Trip/a.jpg"),
        b"changed on purpose",
    )
    .expect("write");

    let output = run(&dir, &["unpack", pack, out]);
    assert_eq!(code(&output), 1);
    assert!(
        stderr(&output).contains("NOT written"),
        "{}",
        stderr(&output)
    );
    assert_eq!(
        fs::read(dir.join("out/photos/2024/Trip/a.jpg")).expect("read"),
        b"changed on purpose",
        "an existing file is never replaced"
    );
}

#[test]
fn a_missing_pack_is_an_error_not_a_crash() {
    let dir = TempDir::new("missing");
    let output = run(&dir, &["verify", "nowhere.mva"]);
    assert_eq!(code(&output), 1);
    assert!(
        stderr(&output).starts_with("albumen: "),
        "{}",
        stderr(&output)
    );
}

/// How many originals were added, over every pack the command wrote to.
fn added_in(stdout: &str) -> u64 {
    stdout
        .lines()
        .filter(|line| line.starts_with("pack "))
        .map(|line| {
            let words: Vec<&str> = line.split_whitespace().collect();
            let at = words.iter().position(|w| *w == "added").expect("added");
            words[at - 1].parse::<u64>().expect("a number")
        })
        .sum()
}

#[test]
fn a_full_pack_does_not_stop_the_import() {
    let dir = TempDir::new("target");
    make_library(&dir);
    let photos = dir.join("photos");
    let photos = photos.to_str().expect("utf-8 path");
    let pack = dir.join("library.mva");
    let pack = pack.to_str().expect("utf-8 path");
    let next = dir.join("library-1.mva");
    let next = next.to_str().expect("utf-8 path");
    let out = dir.join("out");
    let out = out.to_str().expect("utf-8 path");
    let before = tree(&dir.join("photos"));

    // Small enough for two originals and the duplicate, not for the third.
    let packed = run(&dir, &["pack", pack, photos, "--target-size", "500"]);
    assert_eq!(code(&packed), 0, "{}", stderr(&packed));
    assert_eq!(added_in(&stdout(&packed)), 3, "{}", stdout(&packed));
    assert!(
        stdout(&packed).contains("1 already present"),
        "{}",
        stdout(&packed)
    );
    assert!(stdout(&packed).contains(next), "{}", stdout(&packed));
    assert!(
        stderr(&packed).contains(&format!("{pack} is full")),
        "{}",
        stderr(&packed)
    );

    // Every file is in a pack, and comes back under its name.
    assert_eq!(code(&run(&dir, &["verify", pack])), 0);
    assert_eq!(code(&run(&dir, &["verify", next])), 0);
    assert_eq!(code(&run(&dir, &["unpack", pack, out])), 0);
    assert_eq!(code(&run(&dir, &["unpack", next, out])), 0);
    assert_eq!(tree(&dir.join("out/photos")), before);
}

#[test]
fn recover_gives_back_what_follows_the_damage_and_says_what_it_could_not() {
    let dir = TempDir::new("recover");
    fs::create_dir_all(dir.join("photos")).expect("create dirs");
    let noise = |seed: u64| -> Vec<u8> {
        let mut state = seed | 1;
        (0..9_000)
            .map(|_| {
                state ^= state << 13;
                state ^= state >> 7;
                state ^= state << 17;
                (state >> 24) as u8
            })
            .collect()
    };
    let first = noise(3);
    let second = noise(77);
    fs::write(dir.join("photos/a.jpg"), &first).expect("write");
    fs::write(dir.join("photos/b.jpg"), &second).expect("write");
    let text = |name: &str| dir.join(name).to_str().expect("utf-8 path").to_string();
    let (pack, a, b, out) = (
        text("library.mva"),
        text("photos/a.jpg"),
        text("photos/b.jpg"),
        text("out"),
    );

    // Two commits, so the second survives damage to the first.
    for file in [&a, &b] {
        let output = run(&dir, &["pack", &pack, file]);
        assert_eq!(code(&output), 0, "{}", stderr(&output));
    }
    // One flipped byte inside the first block's payload, wherever the data starts. The block frame starts
    // right after the file header; its payload begins with codec and params.
    let mut bytes = fs::read(&pack).expect("read");
    bytes[32 + 36] ^= 0x01;
    fs::write(&pack, &bytes).expect("write");

    let output = run(&dir, &["report", &pack]);
    assert_eq!(code(&output), 1);
    assert!(
        stdout(&output).contains("albumen recover"),
        "{}",
        stdout(&output)
    );

    let output = run(&dir, &["recover", &pack, &out]);
    let err = stderr(&output);
    assert_eq!(code(&output), 1, "{err}");
    assert!(
        stdout(&output).contains("1 files written"),
        "{}",
        stdout(&output)
    );
    assert!(err.contains("b.jpg, commit unverified"), "{err}");
    assert!(err.contains("NOT recovered a.jpg"), "{err}");
    assert!(!dir.join("out/a.jpg").exists());
    assert_eq!(fs::read(dir.join("out/b.jpg")).expect("b.jpg"), second);

    // Running it again over the same folder changes nothing.
    let again = run(&dir, &["recover", &pack, &out]);
    assert_eq!(code(&again), 1);
    assert_eq!(fs::read(dir.join("out/b.jpg")).expect("b.jpg"), second);
}

#[test]
fn recover_on_a_healthy_pack_is_quiet_and_succeeds() {
    let dir = TempDir::new("recover-healthy");
    make_library(&dir);
    let text = |name: &str| dir.join(name).to_str().expect("utf-8 path").to_string();
    let (pack, out) = (text("library.mva"), text("out"));
    let output = run(&dir, &["pack", &pack, &text("photos")]);
    assert_eq!(code(&output), 0, "{}", stderr(&output));
    let output = run(&dir, &["recover", &pack, &out]);
    assert_eq!(code(&output), 0, "{}", stderr(&output));
    assert!(
        stdout(&output).contains("4 files written"),
        "{}",
        stdout(&output)
    );
    assert!(
        !stderr(&output).contains("commit unverified"),
        "{}",
        stderr(&output)
    );
}

#[test]
fn packing_a_folder_twice_does_not_add_the_packs_it_made() {
    let dir = TempDir::new("pack-own-folder");
    make_library(&dir);
    let folder = dir.0.to_str().expect("utf-8 path");
    let pack = dir.join("library.mva");
    let pack = pack.to_str().expect("utf-8 path");
    // The first import leaves four packs in the folder. Each file is alone
    // in its own, the target being smaller than any two.
    let first = run(&dir, &["pack", pack, folder, "--target-size", "200"]);
    assert_eq!(code(&first), 0, "{}", stderr(&first));
    assert_eq!(added_in(&stdout(&first)), 4, "{}", stdout(&first));
    assert!(dir.join("library-3.mva").is_file(), "{}", stdout(&first));

    // The second finds the packs beside the photos, and adds none of them.
    // Every photo goes to library.mva, which knows only its own: the two
    // that are not duplicates of it are originals again.
    let again = run(&dir, &["pack", pack, folder]);
    for name in ["library-1.mva", "library-2.mva", "library-3.mva"] {
        // Each is reported under its path inside the folder.
        assert!(
            stderr(&again).contains(&format!(
                "{name}: it is a pack in the sequence being written"
            )),
            "{}",
            stderr(&again)
        );
    }
    assert_eq!(added_in(&stdout(&again)), 2, "{}", stdout(&again));
    assert!(
        !dir.join("library-4.mva").exists(),
        "no pack was made for them"
    );
    for name in [
        "library.mva",
        "library-1.mva",
        "library-2.mva",
        "library-3.mva",
    ] {
        let verified = run(
            &dir,
            &["verify", dir.join(name).to_str().expect("utf-8 path")],
        );
        assert_eq!(code(&verified), 0, "{}", stderr(&verified));
    }
}
