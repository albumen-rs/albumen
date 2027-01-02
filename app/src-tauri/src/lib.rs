// The desktop app. Calls albumen-core directly from Rust; no file is read
// or written from JavaScript (ADR 0011).
#![forbid(unsafe_code)]

pub mod gallery;
pub mod import;
pub mod jobs;
pub mod library;
pub mod organise;
pub mod sources;

use std::path::PathBuf;
use std::sync::Arc;

use albumen_core::library::{INDEX_FILE, JOURNAL_FILE};
use gallery::{Gallery, Refreshed, SharedThumbCache, Step, ThumbCache};
use import::Imported;
use library::Overview;
use organise::{Applied, Backup, Changed};
use tauri::ipc::Channel;
use tauri::State;

/// The library folder a call is about: named for the call, or the default
/// (ADR 0008).
fn folder(library: Option<String>) -> Result<PathBuf, String> {
    albumen_core::library::library_folder(library.as_deref().map(PathBuf::from).as_deref())
        .map(|(folder, _)| folder)
        .map_err(|err| err.to_string())
}

/// A hash as the window sends it: 64 hex characters.
fn hash_from_hex(text: &str) -> Result<[u8; 32], String> {
    if text.len() != 64 || !text.is_ascii() {
        return Err("a hash is 64 hex characters".into());
    }
    let mut hash = [0u8; 32];
    for (at, slot) in hash.iter_mut().enumerate() {
        let pair = &text[at * 2..at * 2 + 2];
        *slot =
            u8::from_str_radix(pair, 16).map_err(|_| "a hash is 64 hex characters".to_string())?;
    }
    Ok(hash)
}

/// The window asks what the library holds.
#[tauri::command]
fn library_overview(library: Option<String>) -> Result<Overview, String> {
    library::overview(library.as_deref().map(PathBuf::from).as_deref())
}

/// Adds a pack, or a folder of packs, to the sources list.
#[tauri::command]
fn add_source(path: String, library: Option<String>) -> Result<Overview, String> {
    sources::add_to(&folder(library.clone())?, &PathBuf::from(path))?;
    library::overview(library.as_deref().map(PathBuf::from).as_deref())
}

/// Every photograph the library holds, in the grid's order.
#[tauri::command]
fn photos(library: Option<String>) -> Result<Gallery, String> {
    let folder = folder(library)?;
    gallery::photos(&folder.join(INDEX_FILE), &folder.join(JOURNAL_FILE))
}

/// A thumbnail, as raw WebP bytes (ADR 0011, decision 5): plain bytes
/// returned from a command would cross as a JSON list of numbers, which
/// is many times larger. An empty body means there is no thumbnail yet.
#[tauri::command]
fn thumbnail(
    thumbs: State<'_, SharedThumbCache>,
    pack: String,
    hash: String,
) -> Result<tauri::ipc::Response, String> {
    let hash = hash_from_hex(&hash)?;
    let path = PathBuf::from(&pack);
    let bytes = thumbs
        .get(&path, &hash)
        .map_err(|err| format!("{}: {err}", path.display()))?;
    Ok(tauri::ipc::Response::new(bytes.unwrap_or_default()))
}

/// An original, restored and proved against its recorded hash, as raw
/// bytes for the window to show (ADR 0011, decision 5).
#[tauri::command]
fn original(pack: String, frame_offset: u64) -> Result<tauri::ipc::Response, String> {
    let path = PathBuf::from(&pack);
    let bytes = gallery::original(&path, frame_offset)
        .map_err(|err| format!("{}: {err}", path.display()))?;
    Ok(tauri::ipc::Response::new(bytes))
}

/// Brings the index, the thumbnails and the metadata up to date for the
/// library's packs, sending each step to the window. Runs off the main
/// thread; [`cancel_job`] stops it cleanly between units of work.
#[tauri::command]
async fn refresh_library(
    jobs: State<'_, Arc<jobs::Jobs>>,
    thumbs: State<'_, SharedThumbCache>,
    library: Option<String>,
    on_step: Channel<Step>,
) -> Result<Refreshed, String> {
    let folder = folder(library)?;
    let index_path = folder.join(INDEX_FILE);
    let result = off_main_thread(jobs, move |stop| {
        gallery::refresh(
            &folder,
            &index_path,
            &|step| {
                let _ = on_step.send(step);
            },
            stop,
        )
    })
    .await
    .map_err(|err| format!("the refresh could not finish: {err}"))??;
    thumbs.clear();
    Ok(result)
}

/// Imports the photographs under `photographs` into new packs in
/// `destination` (ADR 0011, decisions 7 and 8), then brings the caches up
/// to date, sending each step to the window. Runs off the main thread;
/// [`cancel_job`] stops it cleanly between files.
#[tauri::command]
async fn import_photographs(
    jobs: State<'_, Arc<jobs::Jobs>>,
    thumbs: State<'_, SharedThumbCache>,
    library: Option<String>,
    photographs: String,
    destination: String,
    on_step: Channel<Step>,
) -> Result<Imported, String> {
    let folder = folder(library)?;
    let index_path = folder.join(INDEX_FILE);
    let photographs = PathBuf::from(photographs);
    let destination = PathBuf::from(destination);
    let result = off_main_thread(jobs, move |stop| {
        import::import(
            &folder,
            &index_path,
            &photographs,
            &destination,
            &|step| {
                let _ = on_step.send(step);
            },
            stop,
        )
    })
    .await
    .map_err(|err| format!("the import could not finish: {err}"))??;
    thumbs.clear();
    Ok(result)
}

/// Runs one job on the blocking pool with a stop flag, and forgets it when
/// it ends.
async fn off_main_thread<T: Send + 'static>(
    jobs: State<'_, Arc<jobs::Jobs>>,
    work: impl FnOnce(&mut jobs::StopFlag) -> T + Send + 'static,
) -> Result<T, String> {
    let (id, flag) = jobs.start();
    let jobs = Arc::clone(jobs.inner());
    tauri::async_runtime::spawn_blocking(move || {
        let outcome = work(&mut jobs::StopFlag(flag));
        jobs.finish(id);
        outcome
    })
    .await
    .map_err(|err| format!("the job could not finish: {err}"))
}

/// Marks, or unmarks, an original as a favorite, in the journal. The
/// journal is made when there is none yet.
#[tauri::command]
fn set_favorite(library: Option<String>, hash: String, set: bool) -> Result<Changed, String> {
    organise::set_favorite(&folder(library)?, hash_from_hex(&hash)?, set)
}

/// One change to the user's work over the journal: a tag, a caption,
/// an album (SPEC 13). The change is one commit; text is trimmed in Rust.
#[tauri::command]
fn journal_change(library: Option<String>, change: ChangeArgs) -> Result<Applied, String> {
    use organise::Change as C;
    let folder = folder(library)?;
    let original = || hash_from_hex(change.hash.as_deref().unwrap_or_default());
    let text = || change.text.as_deref().unwrap_or("");
    let name = || change.name.as_deref().unwrap_or("");
    let album = change.album.unwrap_or(0);
    let record = match change.kind.as_str() {
        "tag" => C::Tag {
            original: original()?,
            text: text(),
            set: change.set,
        },
        "caption" => C::Caption {
            original: original()?,
            text: text(),
        },
        "albumNew" => C::AlbumNew { name: name() },
        "albumRename" => C::AlbumRename {
            album,
            name: name(),
        },
        "albumDelete" => C::AlbumDelete { album },
        "member" => C::Member {
            album,
            original: original()?,
            set: change.set,
        },
        other => return Err(format!("there is no change named {other}")),
    };
    organise::change(&folder, record)
}

/// What [`journal_change`] is given: the kind by name, and what that kind
/// takes. What a kind does not use is absent.
#[derive(serde::Deserialize)]
struct ChangeArgs {
    #[serde(rename = "kind")]
    kind: String,
    #[serde(default)]
    hash: Option<String>,
    #[serde(default)]
    text: Option<String>,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    album: Option<u64>,
    #[serde(default)]
    set: bool,
}

/// Copies the journal into a folder the user chose, as a backup (ADR 0011,
/// decision 9).
#[tauri::command]
fn backup_journal(library: Option<String>, to: String) -> Result<Backup, String> {
    organise::backup(&folder(library)?, &PathBuf::from(to), import::now())
}

/// Asks the running refresh to stop at its next unit of work. Whether
/// there was one.
#[tauri::command]
fn cancel_running(jobs: State<'_, Arc<jobs::Jobs>>) -> bool {
    jobs.cancel_all()
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .manage(Arc::new(jobs::Jobs::default()))
        .manage(Arc::new(ThumbCache::default()) as SharedThumbCache)
        .invoke_handler(tauri::generate_handler![
            library_overview,
            add_source,
            photos,
            thumbnail,
            original,
            refresh_library,
            import_photographs,
            set_favorite,
            backup_journal,
            journal_change,
            cancel_running
        ])
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}

#[cfg(test)]
mod tests {
    use super::hash_from_hex;

    #[test]
    fn a_hash_must_be_64_hex_characters() {
        assert_eq!(hash_from_hex(&"ab".repeat(32)).expect("good"), [0xab; 32]);
        assert!(hash_from_hex("00").is_err());
        assert!(hash_from_hex(&"zz".repeat(32)).is_err());
        assert!(hash_from_hex(&"é".repeat(64)).is_err());
    }
}
