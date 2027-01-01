//! The library's default location (ADR 0008): `--library` moves it, an
//! explicit path beats it, `albumen where` names it.
//!
//! No test touches the real Documents folder: everything runs with
//! `--library` pointed at a temporary folder, and what an explicit path
//! does is asserted against one.

use std::fs;
use std::path::PathBuf;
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

#[test]
fn where_names_the_paths_and_makes_nothing() {
    let dir = TempDir::new("library-where");

    let output = run(&dir, &["where", "--library", "{dir}"]);
    assert_eq!(code(&output), 0, "{}{}", stdout(&output), stderr(&output));
    let out = stdout(&output);
    assert!(out.contains("library:"), "{out}");
    assert!(out.contains("--library"), "{out}");
    assert!(out.contains("journal.mva"), "{out}");
    assert!(out.contains("index.sqlite"), "{out}");
    assert!(out.contains("cannot be rebuilt"), "{out}");
    assert!(out.contains("Packs are wherever you put them"), "{out}");
    // A read-only command makes nothing, not even the folder.
    assert!(
        fs::read_dir(&dir.0).expect("list").next().is_none(),
        "where makes nothing"
    );
}

#[test]
fn where_prints_the_default_or_refuses_saying_why() {
    // The machine running the test may have a Documents folder (Windows
    // and macOS always do; some Linux CI runners have none). Either
    // answer is correct: the resolved paths, or the refusal with the way
    // out. What must not happen is a third thing.
    let output = albumen(&[std::ffi::OsStr::new("where")]);
    if code(&output) == 0 {
        let out = stdout(&output);
        assert!(out.contains("library:"), "{out}");
        assert!(out.contains("Documents"), "{out}");
        assert!(out.contains("journal.mva"), "{out}");
        assert!(out.contains("index.sqlite"), "{out}");
    } else {
        assert_eq!(code(&output), 1);
        let err = stderr(&output);
        assert!(err.contains("no Documents folder"), "{err}");
        assert!(err.contains("--library DIR"), "{err}");
        assert!(stdout(&output).is_empty(), "nothing on stdout");
    }
}

#[test]
fn the_journal_resolves_to_the_library_folder_and_an_explicit_path_wins() {
    let dir = TempDir::new("library-journal");

    // A read-only command resolves the default and makes nothing.
    let output = run(&dir, &["journal", "show", "--library", "{dir}"]);
    assert_eq!(code(&output), 0, "{}{}", stdout(&output), stderr(&output));
    assert!(
        stdout(&output).contains("there is none yet"),
        "{}",
        stdout(&output)
    );
    assert!(
        stdout(&output).contains("journal.mva"),
        "{}",
        stdout(&output)
    );
    assert!(fs::read_dir(&dir.0).expect("list").next().is_none());

    // The first change creates it, in the library folder.
    const A: &str = "0101010101010101010101010101010101010101010101010101010101010101";
    let output = run(&dir, &["journal", "tag", "--library", "{dir}", A, "Paris"]);
    assert_eq!(code(&output), 0, "{}{}", stdout(&output), stderr(&output));
    assert!(dir.join("journal.mva").is_file(), "{}", stdout(&output));

    // And the next command finds it there.
    let output = run(&dir, &["journal", "show", "--library", "{dir}"]);
    assert_eq!(code(&output), 0, "{}{}", stdout(&output), stderr(&output));
    assert!(stdout(&output).contains("Paris"), "{}", stdout(&output));

    // An explicit path beats --library: the other file is used, and the
    // library folder's journal is untouched.
    let other = dir.join("elsewhere").join("journal.mva");
    assert!(!other.exists());
    let output = run(
        &dir,
        &[
            "journal",
            other.to_str().expect("path"),
            "show",
            "--library",
            "{dir}",
        ],
    );
    // A missing journal is a valid answer for `show`, exit 0 — but the
    // path it names proves the explicit file won over --library.
    assert_eq!(code(&output), 0, "{}", stderr(&output));
    assert!(
        stdout(&output).contains("there is none yet"),
        "{}",
        stdout(&output)
    );
    assert!(stdout(&output).contains("elsewhere"), "{}", stdout(&output));
    assert!(!other.exists(), "a read-only command made nothing");
}

#[test]
fn the_index_resolves_to_the_library_folder_and_an_explicit_path_wins() {
    let dir = TempDir::new("library-index");
    let pack = dir.join("photos.mva");
    // A pack to index, made the usual way.
    let input = dir.join("one.jpg");
    fs::write(
        &input,
        include_bytes!("../../albumen-codecs/tests/fixtures/gradient-baseline.jpg"),
    )
    .expect("write input");
    assert_eq!(
        code(&albumen(&[
            std::ffi::OsStr::new("pack"),
            pack.as_os_str(),
            input.as_os_str(),
        ])),
        0
    );

    // Rebuild without a file: the index lands in the library folder,
    // which the command makes.
    let output = run(
        &dir,
        &["index", "rebuild", "--library", "{dir}", "{dir}/photos.mva"],
    );
    assert_eq!(code(&output), 0, "{}{}", stdout(&output), stderr(&output));
    assert!(dir.join("index.sqlite").is_file(), "{}", stdout(&output));

    // The queries find it there with no file named.
    let output = run(
        &dir,
        &["index", "status", "--library", "{dir}", "{dir}/photos.mva"],
    );
    assert_eq!(code(&output), 0, "{}{}", stdout(&output), stderr(&output));
    assert!(
        stdout(&output).contains("1 of 1 packs up to date"),
        "{}",
        stdout(&output)
    );

    // An explicit path beats --library: the other file is made instead.
    let other = dir.join("elsewhere").join("index.sqlite");
    let output = run(
        &dir,
        &[
            "index",
            other.to_str().expect("path"),
            "rebuild",
            "--library",
            "{dir}",
            "{dir}/photos.mva",
        ],
    );
    assert_eq!(code(&output), 0, "{}{}", stdout(&output), stderr(&output));
    assert!(other.is_file());
    assert!(
        stdout(&output).contains("index.sqlite"),
        "{}",
        stdout(&output)
    );
}

#[test]
fn a_library_outside_documents_is_created_on_the_first_change() {
    let dir = TempDir::new("library-create");
    // The library folder itself does not exist yet; --library names it.
    let library = dir.join("nested").join("library");

    const A: &str = "0101010101010101010101010101010101010101010101010101010101010101";
    let output = run(
        &dir,
        &[
            "journal",
            "tag",
            "--library",
            library.to_str().expect("path"),
            A,
            "Paris",
        ],
    );
    assert_eq!(code(&output), 0, "{}{}", stdout(&output), stderr(&output));
    assert!(library.join("journal.mva").is_file(), "{}", stdout(&output));
    assert!(
        !library.join("index.sqlite").exists(),
        "only the journal was asked for"
    );
}
