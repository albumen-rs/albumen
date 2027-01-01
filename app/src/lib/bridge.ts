// Everything the window says to Rust goes through this one file. The rest
// of the front end never imports Tauri's API directly, so the types here
// are the whole contract (ADR 0011).

import { invoke } from "@tauri-apps/api/core";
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

/** What the library holds: the first screen's answer. */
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

/** Asks Rust what the library holds. No library named means the default. */
export function overview(library: string | null): Promise<Overview> {
  return invoke<Overview>("library_overview", { library });
}

/** Adds a pack or a folder of packs to the sources list. */
export function addSource(path: string, library: string | null): Promise<Overview> {
  return invoke<Overview>("add_source", { path, library });
}

/** Lets the user pick a folder or a file; null if they cancel. */
export function pickPackOrFolder(): Promise<string | null> {
  return open({ multiple: false, directory: false, title: "Choose a pack or a folder of packs" });
}
