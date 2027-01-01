// Pure functions over what Rust answered. Nothing here touches the window,
// so everything here is tested without one.
import type { Overview, PackLine } from "./bridge";

/** The file name of a path, for a table row. */
export function fileName(path: string): string {
  const cut = Math.max(path.lastIndexOf("/"), path.lastIndexOf("\\"));
  return cut === -1 ? path : path.slice(cut + 1);
}

/** What to say about a pack in one word or two. */
export function stateLabel(pack: PackLine): string {
  switch (pack.state) {
    case "current":
      return pack.entries === 1 ? "indexed, 1 entry" : `indexed, ${pack.entries} entries`;
    case "stale":
      return "changed since it was indexed";
    default:
      return "not indexed";
  }
}

/** The one-line health of the library, shown above the packs. */
export function summary(view: Overview): string {
  const total = view.packs.length;
  if (total === 0) {
    return view.sources.length === 0
      ? "This library shows no pack yet."
      : "None of the sources holds a pack.";
  }
  const entries = view.packs.reduce((sum, pack) => sum + (pack.entries ?? 0), 0);
  const what = total === 1 ? "one pack" : `${total} packs`;
  if (view.not_current === 0) {
    return `The library shows ${what}, ${entries} indexed ${entries === 1 ? "entry" : "entries"}.`;
  }
  const missing =
    view.not_current === 1 ? "one pack is" : `${view.not_current} packs are`;
  return `The library shows ${what}; ${missing} not indexed as it stands now.`;
}

/** Sorts packs by file name, so the same library reads the same on every run. */
export function byName(packs: PackLine[]): PackLine[] {
  return [...packs].sort((a, b) => fileName(a.path).localeCompare(fileName(b.path)));
}
