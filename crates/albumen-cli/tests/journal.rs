//! `albumen journal`: the user's own work, as a user keeps it.
//!
//! Exit status is part of the interface: `0` only when everything asked for
//! succeeded, `1` when anything was refused, damaged, or did not verify.

use std::path::PathBuf;
use std::process::{Command, Output};
use std::time::{SystemTime, UNIX_EPOCH};

use albumen_format::{encode_frame, ItemType, UserRecord};

struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock after the epoch")
            .as_nanos();
        let path = std::env::temp_dir()
            .join("albumen-cli-journal-tests")
            .join(format!("{}-{}-{nanos}", std::process::id(), tag));
        std::fs::create_dir_all(&path).expect("create temp dir");
        Self(path)
    }

    fn join(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }

    fn journal(&self) -> PathBuf {
        self.join("library/journal.mva")
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Run `albumen journal <JOURNAL> ...`.
fn journal(dir: &TempDir, args: &[&str]) -> Output {
    let journal = dir.journal();
    let journal = journal.to_str().expect("a UTF-8 temp path");
    let mut all = vec!["journal", journal];
    all.extend_from_slice(args);
    run(&all)
}

fn run(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_albumen"))
        .args(args)
        .output()
        .expect("run albumen")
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

const A: &str = "0101010101010101010101010101010101010101010101010101010101010101";
const B: &str = "0202020202020202020202020202020202020202020202020202020202020202";

fn ok(output: &Output, what: &str) {
    assert_eq!(code(output), 0, "{what}: {}", stderr(output));
    assert!(stderr(output).is_empty(), "{what}: {}", stderr(output));
}

#[test]
fn there_is_no_journal_until_the_first_change() {
    let dir = TempDir::new("none");
    let output = journal(&dir, &["show"]);
    assert_eq!(code(&output), 0);
    assert!(
        stdout(&output).contains("there is none yet"),
        "{}",
        stdout(&output)
    );
    assert!(stdout(&output).contains("cannot be rebuilt"));
    assert!(!dir.journal().exists());
}

#[test]
fn every_change_is_kept_and_shown() {
    let dir = TempDir::new("flow");

    let output = journal(&dir, &["tag", A, "Paris"]);
    ok(&output, "tag");
    let text = stdout(&output);
    assert!(text.contains("change 1 committed (tag set)"), "{text}");
    assert!(text.contains("Back this file up"), "{text}");
    // The first change made the folder and the journal.
    assert!(dir.journal().exists());

    ok(
        &journal(&dir, &["tag", A, "paris"]),
        "a second tag, spelled differently",
    );
    ok(&journal(&dir, &["favorite", B]), "favorite");
    ok(
        &journal(&dir, &["caption", A, "the whole family"]),
        "caption",
    );
    let output = journal(&dir, &["album", "Trip 2019"]);
    ok(&output, "album");
    assert!(stdout(&output).contains("album 1"), "{}", stdout(&output));
    ok(&journal(&dir, &["album-add", "1", A]), "member");
    ok(&journal(&dir, &["album-add", "1", B]), "member");
    let output = journal(&dir, &["album", "Later"]);
    ok(&output, "second album");
    assert!(stdout(&output).contains("album 2"), "{}", stdout(&output));

    let output = journal(&dir, &["show"]);
    assert_eq!(code(&output), 0);
    let text = stdout(&output);
    assert!(
        text.contains("8 changes, 2 albums, 1 favorites, 1 originals tagged, 1 captions"),
        "{text}"
    );
    assert!(
        text.contains(&format!("album 1: Trip 2019\n  {A}\n  {B}\n")),
        "{text}"
    );
    assert!(text.contains(&format!("favorite {B}")), "{text}");
    assert!(text.contains(&format!("tags {A}: Paris, paris")), "{text}");
    assert!(
        text.contains(&format!("caption {A}: the whole family")),
        "{text}"
    );
    assert!(text.contains("Back this file up"), "{text}");

    // Every removal, then what is left.
    ok(&journal(&dir, &["untag", A, "paris"]), "untag");
    ok(&journal(&dir, &["unfavorite", B]), "unfavorite");
    ok(
        &journal(&dir, &["caption", A]),
        "a caption with no text removes it",
    );
    ok(&journal(&dir, &["album-remove", "1", B]), "member out");
    ok(&journal(&dir, &["album-delete", "2"]), "album deleted");
    let output = journal(&dir, &["show"]);
    assert_eq!(code(&output), 0);
    let text = stdout(&output);
    assert!(
        text.contains("13 changes, 1 albums, 0 favorites, 1 originals tagged, 0 captions"),
        "{text}"
    );
    assert!(
        text.contains(&format!("album 1: Trip 2019\n  {A}\n")),
        "{text}"
    );
    assert!(!text.contains(B), "{text}");
    assert!(!text.contains("paris\n"), "{text}");
    assert!(text.contains(&format!("tags {A}: Paris\n")), "{text}");
}

#[test]
fn hashes_are_compared_exactly_and_upper_case_hex_is_the_same_hash() {
    let dir = TempDir::new("hex");
    let upper = A.to_uppercase();
    ok(&journal(&dir, &["favorite", &upper]), "upper-case hex");
    let output = journal(&dir, &["unfavorite", A]);
    ok(&output, "the same hash in lower case");
    let output = journal(&dir, &["show"]);
    assert!(
        stdout(&output).contains("0 favorites"),
        "{}",
        stdout(&output)
    );
}

#[test]
fn what_cannot_be_done_is_refused_and_writes_nothing() {
    let dir = TempDir::new("refused");
    let refused = |args: &[&str], what: &str, says: &str| {
        let output = journal(&dir, args);
        assert_eq!(code(&output), 1, "{what}: {}", stdout(&output));
        assert!(
            stderr(&output).contains(says),
            "{what}: {}",
            stderr(&output)
        );
        assert!(!dir.journal().exists(), "{what}: no journal was made");
    };
    refused(
        &["tag", "abc", "Paris"],
        "a hash that is too short",
        "not a BLAKE3 hash",
    );
    refused(
        &["tag", &"zz".repeat(32), "Paris"],
        "a hash that is not hexadecimal",
        "not a BLAKE3 hash",
    );
    refused(&["tag", A, ""], "an empty tag", "a tag cannot be empty");
    refused(
        &["album", ""],
        "an album with no name",
        "an album's name cannot be empty",
    );
    refused(
        &["album-add", "1", A],
        "an album that does not exist",
        "no album has the ID 1",
    );
    refused(
        &["album-remove", "7", A],
        "an album that does not exist",
        "no album has the ID 7",
    );
    refused(
        &["album-delete", "1"],
        "an album that does not exist",
        "no album has the ID 1",
    );
    refused(
        &["caption", A, &"x".repeat(4097)],
        "a caption past the cap",
        "longer than allowed",
    );

    // With a journal there, the same refusals leave it as it was.
    ok(&journal(&dir, &["favorite", A]), "favorite");
    let before = std::fs::read(dir.journal()).expect("read");
    let output = journal(&dir, &["album-add", "1", A]);
    assert_eq!(code(&output), 1);
    assert_eq!(std::fs::read(dir.journal()).expect("read"), before);
    // An ID that existed once and was deleted is not an album any more,
    // and is the next one's ID again: nothing in Albumen can still name it.
    ok(&journal(&dir, &["album", "Soon gone"]), "album");
    ok(&journal(&dir, &["album-delete", "1"]), "album deleted");
    let output = journal(&dir, &["album-add", "1", A]);
    assert_eq!(code(&output), 1, "{}", stdout(&output));
    let output = journal(&dir, &["album", "Back"]);
    ok(&output, "album again");
    assert!(stdout(&output).contains("album 1"), "{}", stdout(&output));
}

#[test]
fn a_pack_and_a_journal_are_not_mistaken_for_each_other() {
    let dir = TempDir::new("not-a-pack");
    ok(&journal(&dir, &["favorite", A]), "favorite");

    // The journal is not a pack to store into.
    let photo = dir.join("photo.jpg");
    std::fs::write(&photo, b"bytes of a photo").expect("write");
    let output = run(&[
        "pack",
        dir.journal().to_str().expect("path"),
        photo.to_str().expect("path"),
    ]);
    assert_eq!(code(&output), 1);
    assert!(
        stderr(&output).contains("user-data journal"),
        "{}",
        stderr(&output)
    );

    // A pack is not a journal.
    let pack = dir.join("photos.mva");
    let output = run(&[
        "pack",
        pack.to_str().expect("path"),
        photo.to_str().expect("path"),
    ]);
    assert_eq!(code(&output), 0, "{}", stderr(&output));
    let output = run(&["journal", pack.to_str().expect("path"), "tag", A, "Paris"]);
    assert_eq!(code(&output), 1);
    assert!(
        stderr(&output).contains("not the user-data journal"),
        "{}",
        stderr(&output)
    );
}

#[test]
fn export_copies_the_journal_and_never_overwrites() {
    let dir = TempDir::new("export");
    let output = journal(&dir, &["export", "backup.mva"]);
    assert_eq!(code(&output), 1);
    assert!(
        stderr(&output).contains("no journal"),
        "{}",
        stderr(&output)
    );

    ok(&journal(&dir, &["tag", A, "Paris"]), "tag");
    // The copy's folder must exist: the user names an exact file.
    std::fs::create_dir_all(dir.join("backup")).expect("make the backup folder");
    let out = dir.join("backup").join("journal-copy.mva");
    let output = journal(&dir, &["export", out.to_str().expect("path")]);
    let text = stdout(&output);
    assert_eq!(code(&output), 0, "{}", stderr(&output));
    assert!(text.contains("bytes copied to"), "{text}");
    assert_eq!(
        std::fs::read(&out).expect("read"),
        std::fs::read(dir.journal()).expect("read"),
        "the copy is the journal, byte for byte"
    );

    // A second export to the same file is refused, and the copy is whole.
    let output = journal(&dir, &["export", out.to_str().expect("path")]);
    assert_eq!(code(&output), 1);
    assert_eq!(
        std::fs::read(&out).expect("read"),
        std::fs::read(dir.journal()).expect("read")
    );
}

#[test]
fn an_interrupted_change_is_reported_and_the_next_one_lands_cleanly() {
    let dir = TempDir::new("torn");
    ok(&journal(&dir, &["favorite", A]), "favorite");
    let committed = std::fs::read(dir.journal()).expect("read");

    // A record frame with no commit record after it: a change a crash
    // interrupted between the two flushes.
    let mut bytes = committed.clone();
    let frame = encode_frame(
        ItemType::UserData.to_u8(),
        0,
        bytes.len() as u64,
        &UserRecord::caption([2; 32], "lost")
            .expect("caption")
            .encode()
            .expect("encode"),
    );
    bytes.extend_from_slice(&frame);
    std::fs::write(dir.journal(), &bytes).expect("write");

    let output = journal(&dir, &["show"]);
    assert_eq!(code(&output), 0, "{}", stderr(&output));
    assert!(
        stderr(&output).contains("1 change(s) were read but not committed"),
        "{}",
        stderr(&output)
    );
    assert!(!stdout(&output).contains("lost"), "{}", stdout(&output));

    let output = journal(&dir, &["favorite", B]);
    assert_eq!(code(&output), 0, "{}", stderr(&output));
    let err = stderr(&output);
    assert!(err.contains("ended in an interrupted change"), "{err}");
    assert!(err.contains("journal.mva.torn-"), "{err}");
    let saved = dir
        .join("library")
        .join(format!("journal.mva.torn-{}", committed.len()));
    assert_eq!(
        std::fs::read(&saved).expect("read"),
        frame,
        "the removed frame was saved first"
    );

    let output = journal(&dir, &["show"]);
    assert_eq!(code(&output), 0);
    assert!(stderr(&output).is_empty(), "{}", stderr(&output));
    let text = stdout(&output);
    assert!(text.contains("2 changes"), "{text}");
    assert!(text.contains(&format!("favorite {A}")), "{text}");
    assert!(text.contains(&format!("favorite {B}")), "{text}");
}

#[test]
fn a_damaged_journal_is_reported_with_exit_status_one() {
    let dir = TempDir::new("damaged");
    ok(&journal(&dir, &["favorite", A]), "favorite");
    ok(&journal(&dir, &["favorite", B]), "favorite");
    let mut bytes = std::fs::read(dir.journal()).expect("read");
    // Inside the first record's payload.
    bytes[32 + 40] ^= 1;
    std::fs::write(dir.journal(), &bytes).expect("write");

    let output = journal(&dir, &["show"]);
    assert_eq!(code(&output), 1);
    assert!(
        stderr(&output).contains("the journal is damaged"),
        "{}",
        stderr(&output)
    );
    assert!(stdout(&output).contains("0 changes"), "{}", stdout(&output));

    // A writer does not append behind damage an intact frame follows.
    let output = journal(&dir, &["favorite", A]);
    assert_eq!(code(&output), 1);
    assert!(
        stderr(&output).contains("It was not modified"),
        "{}",
        stderr(&output)
    );
    assert_eq!(std::fs::read(dir.journal()).expect("read"), bytes);
}

#[test]
fn help_lists_every_journal_command() {
    let output = run(&["journal", "--help"]);
    assert_eq!(code(&output), 0);
    let text = stdout(&output);
    for command in [
        "show",
        "export",
        "tag",
        "untag",
        "favorite",
        "unfavorite",
        "caption",
        "album",
        "album-delete",
        "album-add",
        "album-remove",
    ] {
        assert!(text.contains(command), "{command}: {text}");
    }
    let output = run(&["journal", "x.mva", "nonsense"]);
    assert_eq!(code(&output), 2, "a usage error is 2");
}

#[test]
fn the_first_change_makes_the_library_folder_and_says_so() {
    let dir = TempDir::new("make-folder");
    let output = run(&[
        "journal",
        dir.join("documents/Albumen/journal.mva")
            .to_str()
            .expect("path"),
        "favorite",
        A,
    ]);
    assert_eq!(code(&output), 0, "{}", stderr(&output));
    let text = stdout(&output);
    assert!(text.contains("made the library folder"), "{text}");
    assert!(dir.join("documents/Albumen/journal.mva").exists());
    // And once it exists, nothing is said about it.
    let output = run(&[
        "journal",
        dir.join("documents/Albumen/journal.mva")
            .to_str()
            .expect("path"),
        "favorite",
        B,
    ]);
    assert_eq!(code(&output), 0);
    assert!(!stdout(&output).contains("made the library folder"));
}

#[test]
fn export_text_writes_the_state_and_never_overwrites() {
    let dir = TempDir::new("export-text");

    // Nothing to export yet: the same refusal a copy gives.
    let output = journal(&dir, &["export-text", "state.txt"]);
    assert_eq!(code(&output), 1);
    assert!(
        stderr(&output).contains("no journal"),
        "{}",
        stderr(&output)
    );
    assert!(!dir.join("state.txt").exists());

    ok(&journal(&dir, &["tag", A, "Paris"]), "tag");
    ok(&journal(&dir, &["tag", A, "paris"]), "second tag");
    ok(&journal(&dir, &["favorite", B]), "favorite");
    ok(
        &journal(&dir, &["caption", A, "the whole family"]),
        "caption",
    );
    ok(&journal(&dir, &["album", "Trip 2019"]), "album");
    ok(&journal(&dir, &["album-add", "1", A]), "member");
    ok(&journal(&dir, &["album-add", "1", B]), "member");

    let out = dir.join("state.txt");
    let output = journal(&dir, &["export-text", out.to_str().expect("path")]);
    ok(&output, "export-text");
    let note = stdout(&output);
    assert!(note.contains("state written to"), "{note}");
    let text = std::fs::read_to_string(&out).expect("read the export");
    assert!(
        text.starts_with("Albumen journal, readable export"),
        "{text}"
    );
    assert!(
        text.contains(
            "state: 1 albums, 1 favorites, 1 originals tagged, 1 captions; 7 committed changes"
        ),
        "{text}"
    );
    assert!(
        text.contains(&format!("  1: Trip 2019\n    {A}\n    {B}\n")),
        "{text}"
    );
    assert!(text.contains(&format!("favorites\n  {B}\n")), "{text}");
    assert!(
        text.contains(&format!("tags\n  {A}: Paris, paris\n")),
        "{text}"
    );
    assert!(
        text.contains(&format!("captions\n  {A}: the whole family\n")),
        "{text}"
    );

    // A second export to the same file is refused, and the file is whole.
    let output = journal(&dir, &["export-text", out.to_str().expect("path")]);
    assert_eq!(code(&output), 1, "{}", stderr(&output));
    let again = std::fs::read_to_string(&out).expect("read the export");
    assert_eq!(again, text);
}

#[test]
fn export_text_of_an_empty_journal_says_so() {
    let dir = TempDir::new("export-text-empty");
    ok(&journal(&dir, &["favorite", A]), "the first change");

    // A journal whose only change was undone: an empty state, described.
    ok(&journal(&dir, &["unfavorite", A]), "the undo");
    let out = dir.join("empty.txt");
    let output = journal(&dir, &["export-text", out.to_str().expect("path")]);
    ok(&output, "export-text of an empty state");
    let text = std::fs::read_to_string(&out).expect("read the export");
    assert!(
        text.contains("state: 0 albums, 0 favorites, 0 originals tagged, 0 captions"),
        "{text}"
    );
    assert!(!text.contains("favorites\n"), "{text}");
}

#[test]
fn compact_keeps_the_state_drops_the_history_and_the_work_continues() {
    let dir = TempDir::new("compact");
    ok(&journal(&dir, &["tag", A, "Paris"]), "tag");
    ok(&journal(&dir, &["tag", A, "paris"]), "second tag");
    ok(&journal(&dir, &["favorite", B]), "favorite");
    ok(&journal(&dir, &["album", "Trip 2019"]), "album");
    ok(&journal(&dir, &["album-add", "1", A]), "member");
    ok(
        &journal(&dir, &["caption", A, "the whole family"]),
        "caption",
    );
    // History that compaction is for losing: a favorite made and undone.
    ok(&journal(&dir, &["favorite", A]), "favorite again");
    ok(&journal(&dir, &["unfavorite", A]), "unfavorite");

    let path = dir.journal();
    let size_before = std::fs::read(&path).expect("read").len();

    let output = journal(&dir, &["compact"]);
    ok(&output, "compact");
    let note = stdout(&output);
    assert!(
        note.contains(&format!("compacted, {size_before} bytes to ")),
        "{note}"
    );
    assert!(note.contains("The history of changes is gone"), "{note}");
    assert!(note.contains("Back this file up"), "{note}");
    let size_after = std::fs::read(&path).expect("read").len();
    assert!(size_after < size_before, "{size_before} to {size_after}");

    // The state is exactly what it was, and the next album continues the
    // IDs the state holds.
    let output = journal(&dir, &["show"]);
    ok(&output, "show after compact");
    let text = stdout(&output);
    assert!(
        text.contains("1 albums, 1 favorites, 1 originals tagged, 1 captions"),
        "{text}"
    );
    assert!(text.contains("album 1: Trip 2019"), "{text}");
    assert!(text.contains(&format!("tags {A}: Paris, paris")), "{text}");
    let output = journal(&dir, &["album", "Later"]);
    ok(&output, "album after compact");
    assert!(stdout(&output).contains("album 2"), "{}", stdout(&output));

    // A journal that is already only its state compacts cleanly again.
    let output = journal(&dir, &["compact"]);
    ok(&output, "compact again");
}

#[test]
fn compact_refuses_a_damaged_journal_and_an_interrupted_change() {
    let dir = TempDir::new("compact-refuse");
    ok(&journal(&dir, &["favorite", A]), "favorite");
    ok(&journal(&dir, &["tag", A, "Paris"]), "tag");

    // Damage: one bit inside the first record's frame.
    let path = dir.journal();
    let mut bytes = std::fs::read(&path).expect("read");
    let inside = 32 + 68 + 4;
    bytes[inside] ^= 0x01;
    std::fs::write(&path, &bytes).expect("write");

    let output = journal(&dir, &["compact"]);
    assert_eq!(code(&output), 1);
    let err = stderr(&output);
    assert!(err.contains("compaction is refused"), "{err}");
    assert!(err.contains("damaged"), "{err}");
    assert!(err.contains("export-text"), "{err}");
    assert_eq!(
        std::fs::read(&path).expect("read"),
        bytes,
        "the journal was not touched"
    );

    // An interrupted change: a record frame with no commit record. The
    // flipped bit is undone first, so the journal is whole again apart
    // from the bare frame.
    let mut bytes = std::fs::read(&path).expect("read");
    bytes[inside] ^= 0x01;
    let frame = encode_frame(
        ItemType::UserData.to_u8(),
        0,
        bytes.len() as u64,
        &UserRecord::caption([2; 32], "never committed")
            .expect("caption")
            .encode()
            .expect("encode"),
    );
    bytes.extend_from_slice(&frame);
    std::fs::write(&path, &bytes).expect("write");

    let output = journal(&dir, &["compact"]);
    assert_eq!(code(&output), 1);
    let err = stderr(&output);
    assert!(err.contains("interrupted change"), "{err}");
    assert!(err.contains("repair its tail"), "{err}");
    assert_eq!(
        std::fs::read(&path).expect("read"),
        bytes,
        "the journal was not touched"
    );

    // No journal at all.
    let other = TempDir::new("compact-none");
    let output = journal(&other, &["compact"]);
    assert_eq!(code(&output), 1);
    assert!(
        stderr(&output).contains("no journal"),
        "{}",
        stderr(&output)
    );
}
