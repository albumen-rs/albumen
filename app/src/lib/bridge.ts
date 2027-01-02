// Everything the window says to Rust goes through this one file. The rest
// of the front end never imports Tauri's API directly, so the types here
// are the whole contract (ADR 0011).

import { invoke } from "@tauri-apps/api/core";
import { Channel } from "@tauri-apps/api/core";
import { open } from "@tauri-apps/plugin-dialog";

/** One line of the sources list. */
export interface SourceLine {
  path: string;
  problem: string | null;
}

/** One pack and how it stands against the index. */
export interface PackLine {
  path: string;
  state: "current" | "stale" | "not indexed";
  entries: number | null;
}

/** What the library holds. */
export interface Overview {
  library: string;
  origin: string;
  journal: string;
  journal_exists: boolean;
  index: string;
  index_exists: boolean;
  sources_file: string;
  sources: SourceLine[];
  packs: PackLine[];
  not_current: number;
}

/** One photograph as the grid shows it. */
export interface Photo {
  hash: string;
  name: string;
  pack: string;
  frame_offset: number;
  size: number;
  taken_at: string | null;
  width: number | null;
  height: number | null;
  favorite: boolean;
  tags: string[];
  caption: string | null;
  albums: number[];
}

/** An album, as the journal holds it. */
export interface AlbumLine {
  id: number;
  name: string;
}

/** One step of an import or a refresh, as Rust reports it. */
export interface Step {
  phase: "import" | "index" | "thumbnails" | "metadata";
  done: number;
  total: number | null;
  current: string;
}

/** What a refresh did. */
export interface Refreshed {
  cancelled: boolean;
  packs: number;
  entries: number;
  thumbnails_made: number;
  metadata_read: number;
  skipped: [string, string][];
  not_images: number;
  failed: [string, string][];
}

/** Asks Rust what the library holds. No library named means the default. */
export function overview(library: string | null): Promise<Overview> {
  return invoke<Overview>("library_overview", { library });
}

/** Adds a pack or a folder of packs to the sources list. */
export function addSource(path: string, library: string | null): Promise<Overview> {
  return invoke<Overview>("add_source", { path, library });
}

/** The gallery: the photographs in the grid's order, and a warning when
 *  the journal could not be read. */
export interface Gallery {
  photos: Photo[];
  albums: AlbumLine[];
  tags: string[];
  warning: string | null;
}

/** Every photograph the library holds, in the grid's order. */
export function photos(): Promise<Gallery> {
  return invoke<Gallery>("photos", { library: null });
}

/** A thumbnail's WebP bytes, or null when there is no thumbnail yet. */
export async function thumbnail(pack: string, hash: string): Promise<ArrayBuffer | null> {
  const bytes = await invoke<ArrayBuffer>("thumbnail", { pack, hash });
  return bytes.byteLength === 0 ? null : bytes;
}

/** An original's bytes, restored and proved. */
export function original(pack: string, frameOffset: number): Promise<ArrayBuffer> {
  return invoke<ArrayBuffer>("original", { pack, frameOffset });
}

/** Runs a refresh now; `onStep` hears about each unit of work. */
export function refresh(onStep: (step: Step) => void): Promise<Refreshed> {
  const channel = new Channel<Step>();
  channel.onmessage = onStep;
  return invoke<Refreshed>("refresh_library", { library: null, onStep: channel });
}

/** Asks the running refresh to stop at its next unit of work. */
export function cancelRunning(): Promise<boolean> {
  return invoke<boolean>("cancel_running");
}

/** Copies the journal into a folder, as a backup: the one file Albumen
 *  cannot rebuild, in a second place. */
export function backupJournal(to: string): Promise<Backup> {
  return invoke<Backup>("backup_journal", { library: null, to });
}

/** What one change to the journal did, and what must be shown for it. */
export interface Changed {
  favorite: boolean;
  warnings: string[];
}

/** Marks, or unmarks, an original as a favorite, in the journal. The
 *  journal is made when there is none yet. */
export function setFavorite(hash: string, set: boolean): Promise<Changed> {
  return invoke<Changed>("set_favorite", { library: null, hash, set });
}

/** Lets the user pick a folder; null if they cancel. */
export function pickFolder(title: string): Promise<string | null> {
  return open({ multiple: false, directory: true, title });
}

/** One change to the journal. The kind is `tag`, `caption`,
 *  `albumNew`, `albumRename`, `albumDelete` or `member`; each takes what
 *  its name says, and nothing else. */
export interface ChangeArgs {
  kind: "tag" | "caption" | "albumNew" | "albumRename" | "albumDelete" | "member";
  hash?: string;
  text?: string;
  name?: string;
  album?: number;
  set?: boolean;
}

/** What a change did. */
export interface Applied {
  album: number | null;
  warnings: string[];
}

/** Applies one change to the journal, in one commit. */
export function journalChange(change: ChangeArgs): Promise<Applied> {
  return invoke<Applied>("journal_change", { library: null, change });
}

/** A copy of the journal that was made. */
export interface Backup {
  path: string;
  bytes: number;
}

/** A pack an import wrote to. */
export interface WrittenPack {
  path: string;
  created: boolean;
  added: number;
  deduplicated: number;
  original_bytes: number;
  stored_bytes: number;
}

/** What an import did. */
export interface Imported {
  cancelled: boolean;
  files_found: number;
  stored: number;
  packs: WrittenPack[];
  /** Files the library already held, with the pack that holds each. */
  already_held: [string, string][];
  skipped: [string, string][];
  problems: string[];
  warnings: string[];
  refreshed: Refreshed | null;
  refresh_problem: string | null;
}

/** Imports the photographs in one folder into new packs in another, then
 *  brings the caches up to date; `onStep` hears about each unit of work. */
export function importPhotographs(
  photographs: string,
  destination: string,
  onStep: (step: Step) => void,
): Promise<Imported> {
  const channel = new Channel<Step>();
  channel.onmessage = onStep;
  return invoke<Imported>("import_photographs", { library: null, photographs, destination, onStep: channel });
}

/** Lets the user pick a folder or a file; null if they cancel. */
export function pickPackOrFolder(): Promise<string | null> {
  return open({ multiple: false, directory: false, title: "Choose a pack or a folder of packs" });
}
