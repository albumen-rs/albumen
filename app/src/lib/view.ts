// Pure functions over what Rust answered. Nothing here touches the window,
// so everything here is tested without one.
import type {
  AlbumLine,
  Backup,
  Imported,
  Overview,
  PackLine,
  Photo,
  Refreshed,
  Step,
} from "./bridge";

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
  const missing = view.not_current === 1 ? "one pack is" : `${view.not_current} packs are`;
  return `The library shows ${what}; ${missing} not indexed as it stands now.`;
}

/** Sorts packs by file name, so the same library reads the same on every run. */
export function byName(packs: PackLine[]): PackLine[] {
  return [...packs].sort((a, b) => fileName(a.path).localeCompare(fileName(b.path)));
}

/** The photographs whose file name holds the search text, ignoring case.
 *  A search the user can see the result of beats the index's exact-byte
 *  match here; the list is already in memory. */
export function search(photos: Photo[], text: string): Photo[] {
  const needle = text.trim().toLowerCase();
  if (needle === "") return photos;
  return photos.filter((photo) => photo.name.toLowerCase().includes(needle));
}

/** One section of the grid: a month, or the photographs with no date. */
export interface Section {
  title: string;
  photos: Photo[];
}

/** Groups photographs into months in the order they come (dated first,
 *  oldest first, undated last, as Rust sorts them). */
export function byMonth(photos: Photo[]): Section[] {
  const sections: Section[] = [];
  for (const photo of photos) {
    const title = photo.taken_at === null ? "No date" : monthTitle(photo.taken_at);
    const last = sections[sections.length - 1];
    if (last !== undefined && last.title === title) {
      last.photos.push(photo);
    } else {
      sections.push({ title, photos: [photo] });
    }
  }
  return sections;
}

const MONTHS = [
  "January",
  "February",
  "March",
  "April",
  "May",
  "June",
  "July",
  "August",
  "September",
  "October",
  "November",
  "December",
];

/** `2024-05-01 10:00:00` becomes `May 2024`. */
export function monthTitle(takenAt: string): string {
  const year = takenAt.slice(0, 4);
  const month = Number(takenAt.slice(5, 7));
  return MONTHS[month - 1] === undefined ? takenAt : `${MONTHS[month - 1]} ${year}`;
}

/** A date for the photo view: `1 May 2024, 10:00`. */
export function dateLabel(takenAt: string | null): string {
  if (takenAt === null) return "No date";
  return `${Number(takenAt.slice(8, 10))} ${monthTitle(takenAt)}, ${takenAt.slice(11, 16)}`;
}

/** A size in bytes, readably: `7.0 MB`. */
export function sizeLabel(bytes: number): string {
  if (bytes < 1024) return `${bytes} B`;
  const units = ["KB", "MB", "GB"];
  let value = bytes / 1024;
  let at = 0;
  while (value >= 1024 && at < units.length - 1) {
    value /= 1024;
    at += 1;
  }
  return `${value < 10 ? value.toFixed(1) : Math.round(value)} ${units[at]}`;
}

/** What to say when a refresh ends. */
export function refreshLabel(done: Refreshed): string {
  if (done.cancelled) {
    return `Stopped. ${done.thumbnails_made} thumbnails and the details of ${done.metadata_read} photographs were made before that; run it again to go on.`;
  }
  let text = `${done.entries} entries indexed over ${done.packs} packs; ${done.thumbnails_made} thumbnails made; details read for ${done.metadata_read} photographs.`;
  if (done.not_images > 0) {
    text += ` ${done.not_images} ${done.not_images === 1 ? "entry is not an image, so it has" : "entries are not images, so they have"} no thumbnail.`;
  }
  return text;
}

/** One line for the toolbar while an import or a refresh runs. */
export function stepText(step: Step): string {
  const phase =
    step.phase === "import"
      ? "Storing"
      : step.phase === "index"
        ? "Index"
        : step.phase === "thumbnails"
          ? "Thumbnails"
          : "Details";
  const count = step.total === null ? `${step.done}` : `${step.done} of ${step.total}`;
  const current = step.current.length > 40 ? `${step.current.slice(0, 39)}…` : step.current;
  return `${phase}: ${count} · ${current}`;
}

/** How much smaller a pack holds a set of files, in whole percent; null
 *  when there is nothing to compare. */
export function savedPct(original: number, stored: number): number | null {
  if (original <= 0) return null;
  return Math.round((100 * (original - stored)) / original);
}

/** One line for each pack an import wrote. */
export function packLines(done: Imported): string[] {
  const count = (n: number) => (n === 1 ? "1 file" : `${n} files`);
  return done.packs.map((pack) => {
    const saved = savedPct(pack.original_bytes, pack.stored_bytes);
    const what =
      pack.added === 0 && pack.deduplicated === 0
        ? "nothing new"
        : `${count(pack.added)} stored, ${sizeLabel(pack.original_bytes)} → ${sizeLabel(pack.stored_bytes)}${
            saved === null ? "" : ` (${saved}% saved)`
          }`;
    const again = pack.deduplicated === 0 ? "" : `, ${count(pack.deduplicated)} already in it`;
    return `${fileName(pack.path)}: ${pack.created ? "new pack" : "added to"} · ${what}${again}`;
  });
}

/** The title of an import's result. */
export function importTitle(done: Imported): string {
  if (done.files_found === 0) return "Nothing to import";
  if (done.stored === 0 && done.already_held.length === done.files_found) {
    return "Already in the library";
  }
  if (done.stored === 0) return "Nothing was stored";
  if (done.cancelled) return "Import stopped";
  return "Import finished";
}

/** The first line of an import's result. */
export function importSummary(done: Imported): string {
  if (done.files_found === 0) {
    return "That folder holds no files, so no pack was made.";
  }
  const of = done.stored === done.files_found ? "" : `, of ${done.files_found} found`;
  const where = done.packs.length === 1 ? "one pack" : `${done.packs.length} packs`;
  let text = `${done.stored} ${done.stored === 1 ? "file" : "files"} stored in ${where}${of}.`;
  if (done.already_held.length > 0) {
    const ones = done.already_held.length === 1 ? " file was" : " files were";
    text += ` ${done.already_held.length}${ones} already in the library and not stored again.`;
  }
  if (done.cancelled) {
    text += " The rest were not taken. Run Update to show what was stored.";
  }
  return text;
}

/** What to say about the caches after an import. */
export function cachesLine(done: Imported): string | null {
  if (done.refresh_problem !== null) {
    return `The photographs were stored, but the index and thumbnails were not made: ${done.refresh_problem}`;
  }
  if (done.refreshed === null) return null;
  const line = refreshLabel(done.refreshed);
  return done.refreshed.cancelled ? line : `The library is up to date: ${line}`;
}

/** Whether an import can start: both folders are chosen, and different. */
export function canImport(photographs: string | null, destination: string | null): boolean {
  return (
    photographs !== null &&
    destination !== null &&
    photographs.toLowerCase() !== destination.toLowerCase()
  );
}

/** Only the favorites. */
export function favoritesOnly(photos: Photo[]): Photo[] {
  return photos.filter((photo) => photo.favorite);
}

/** What the grid is narrowed to, besides a search and favorites. */
export type Group = { type: "all" } | { type: "tag"; tag: string } | { type: "album"; id: number };

/** The photographs in a group. */
export function inGroup(photos: Photo[], group: Group): Photo[] {
  if (group.type === "tag") return photos.filter((photo) => photo.tags.includes(group.tag));
  if (group.type === "album") return photos.filter((photo) => photo.albums.includes(group.id));
  return photos;
}

/** The group's name in the count above the grid. */
export function groupLabel(group: Group, albums: AlbumLine[]): string | null {
  if (group.type === "tag") return `tagged “${group.tag}”`;
  if (group.type === "album") {
    return `in “${albums.find((album) => album.id === group.id)?.name ?? "a deleted album"}”`;
  }
  return null;
}

/** What to say after the journal was copied. */
export function backupLabel(backup: Backup): string {
  return `A copy of the journal was saved to ${backup.path} (${sizeLabel(backup.bytes)}). Keep it somewhere other than the library folder.`;
}

/** The type to show an original as, from its file name. */
export function mime(name: string): string {
  const extension = name.split(".").pop()?.toLowerCase() ?? "";
  const known: Record<string, string> = {
    jpg: "image/jpeg",
    jpeg: "image/jpeg",
    png: "image/png",
    gif: "image/gif",
    webp: "image/webp",
    bmp: "image/bmp",
  };
  return known[extension] ?? "application/octet-stream";
}

/** The line that must never be missing from the status bar (SPEC 13). */
export function journalReminder(): string {
  return "holds your albums, favorites, tags and captions; it cannot be rebuilt: back it up";
}
