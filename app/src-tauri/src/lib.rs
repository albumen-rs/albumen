// The desktop app. Calls albumen-core directly from Rust; no file is read
// or written from JavaScript (ADR 0011).
#![forbid(unsafe_code)]

pub mod jobs;
pub mod library;
pub mod sources;

use std::path::PathBuf;

use library::Overview;

/// The window asks what the library holds. `library` is a folder named
/// for this run; `None` is the default library folder (ADR 0008).
#[tauri::command]
fn library_overview(library: Option<String>) -> Result<Overview, String> {
    library::overview(library.as_deref().map(PathBuf::from).as_deref())
}

/// Adds a pack, or a folder of packs, to the sources list.
#[tauri::command]
fn add_source(path: String, library: Option<String>) -> Result<Overview, String> {
    let chosen = library.map(PathBuf::from);
    sources::add_to(
        &albumen_core::library::library_folder(chosen.as_deref())
            .map_err(|err| err.to_string())?
            .0,
        &PathBuf::from(path),
    )?;
    library::overview(chosen.as_deref())
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .manage(jobs::Jobs::default())
        .invoke_handler(tauri::generate_handler![library_overview, add_source])
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}
