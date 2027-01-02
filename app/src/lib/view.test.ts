import { describe, expect, it } from "vitest";
import type { AlbumLine, Imported, Overview, PackLine, Photo } from "./bridge";
import {
  backupLabel,
  byName,
  cachesLine,
  groupLabel,
  inGroup,
  favoritesOnly,
  canImport,
  fileName,
  importSummary,
  importTitle,
  packLines,
  savedPct,
  stateLabel,
  summary,
} from "./view";

const pack = (path: string, state: PackLine["state"], entries: number | null): PackLine => ({
  path,
  state,
  entries,
});

const view = (packs: PackLine[], sources = [{ path: "/p", problem: null }]): Overview => ({
  library: "/lib",
  origin: "named for this run",
  journal: "/lib/journal.mva",
  journal_exists: false,
  index: "/lib/index.sqlite",
  index_exists: false,
  sources_file: "/lib/sources.txt",
  sources,
  packs,
  not_current: packs.filter((p) => p.state !== "current").length,
});

describe("fileName", () => {
  it("takes the last component, on either separator", () => {
    expect(fileName("C:\\packs\\a.mva")).toBe("a.mva");
    expect(fileName("/packs/b.mva")).toBe("b.mva");
    expect(fileName("alone.mva")).toBe("alone.mva");
  });
});

describe("stateLabel", () => {
  it("counts entries only when the index has them", () => {
    expect(stateLabel(pack("a", "current", 1))).toBe("indexed, 1 entry");
    expect(stateLabel(pack("a", "current", 12))).toBe("indexed, 12 entries");
    expect(stateLabel(pack("a", "stale", 12))).toBe("changed since it was indexed");
    expect(stateLabel(pack("a", "not indexed", null))).toBe("not indexed");
  });
});

describe("summary", () => {
  it("says so when nothing is shown, and why", () => {
    expect(summary(view([], [])).toString()).toBe("This library shows no pack yet.");
    expect(summary(view([]))).toBe("None of the sources holds a pack.");
  });

  it("counts packs and their entries", () => {
    expect(summary(view([pack("a", "current", 3)]))).toBe(
      "The library shows one pack, 3 indexed entries.",
    );
    expect(
      summary(view([pack("a", "current", 1), pack("b", "current", 4), pack("c", "stale", 2)])),
    ).toBe("The library shows 3 packs; one pack is not indexed as it stands now.");
    expect(summary(view([pack("a", "not indexed", null), pack("b", "not indexed", null)]))).toBe(
      "The library shows 2 packs; 2 packs are not indexed as it stands now.",
    );
  });
});

describe("byName", () => {
  it("sorts by file name without changing the input", () => {
    const input = [pack("/z/c.mva", "current", 1), pack("/a/b.mva", "current", 1)];
    expect(byName(input).map((p) => p.path)).toEqual(["/a/b.mva", "/z/c.mva"]);
    expect(input[0].path).toBe("/z/c.mva");
  });
});

import type { Refreshed, Step } from "./bridge";
import { byMonth, dateLabel, mime, monthTitle, refreshLabel, search, sizeLabel, stepText } from "./view";

const photo = (name: string, takenAt: string | null, pack = "/p/a.mva"): Photo => ({
  hash: name,
  name,
  pack,
  frame_offset: 0,
  size: 0,
  taken_at: takenAt,
  width: null,
  height: null,
  favorite: false,
  tags: [],
  caption: null,
  albums: [],
});

describe("search", () => {
  it("ignores case and outer space, and passes everything through when empty", () => {
    const photos = [photo("Paris 1.jpg", null), photo("london.jpg", null)];
    expect(search(photos, "  paris ").map((p) => p.name)).toEqual(["Paris 1.jpg"]);
    expect(search(photos, "")).toBe(photos);
  });
});

describe("byMonth", () => {
  it("groups neighbours with the same month, undated last under one heading", () => {
    const sections = byMonth([
      photo("a.jpg", "2023-12-31 23:00:00"),
      photo("b.jpg", "2024-05-01 10:00:00"),
      photo("c.jpg", "2024-05-09 10:00:00"),
      photo("d.jpg", null),
      photo("e.jpg", null),
    ]);
    expect(sections.map((s) => s.title)).toEqual(["December 2023", "May 2024", "No date"]);
    expect(sections[1].photos.map((p) => p.name)).toEqual(["b.jpg", "c.jpg"]);
  });
});

describe("labels", () => {
  it("names months and dates", () => {
    expect(monthTitle("2024-05-01 10:00:00")).toBe("May 2024");
    expect(dateLabel("2024-05-01 10:00:00")).toBe("1 May 2024, 10:00");
    expect(dateLabel(null)).toBe("No date");
  });

  it("sizes", () => {
    expect(sizeLabel(512)).toBe("512 B");
    expect(sizeLabel(7_000_000)).toBe("6.7 MB");
    expect(sizeLabel(22_000_000)).toBe("21 MB");
    expect(sizeLabel(3_000_000_000)).toBe("2.8 GB");
  });

  it("mime types follow the extension", () => {
    expect(mime("A.JPG")).toBe("image/jpeg");
    expect(mime("a.heic")).toBe("application/octet-stream");
    expect(mime("noext")).toBe("application/octet-stream");
  });
});

describe("a refresh's words", () => {
  const step = (phase: Step["phase"], done: number, total: number | null): Step => ({
    phase,
    done,
    total,
    current: "x".repeat(60),
  });

  it("says where it is", () => {
    expect(stepText(step("thumbnails", 3, 10))).toMatch(/^Thumbnails: 3 of 10 · x+…$/);
    expect(stepText(step("metadata", 4, null))).toMatch(/^Details: 4 · /);
  });

  it("says what it did, and when it was stopped", () => {
    const done: Refreshed = {
      cancelled: false,
      packs: 2,
      entries: 5,
      thumbnails_made: 4,
      metadata_read: 4,
      skipped: [],
      not_images: 1,
      failed: [],
    };
    expect(refreshLabel(done)).toBe(
      "5 entries indexed over 2 packs; 4 thumbnails made; details read for 4 photographs. 1 entry is not an image, so it has no thumbnail.",
    );
    expect(refreshLabel({ ...done, cancelled: true })).toMatch(/^Stopped\. /);
  });
});

const imported = (over: Partial<Imported>): Imported => ({
  cancelled: false,
  files_found: 3,
  stored: 3,
  already_held: [],
  packs: [
    {
      path: "D:/packs/albumen-2027-01-01T14-05-00Z.mva",
      created: true,
      added: 3,
      deduplicated: 0,
      original_bytes: 3_000_000,
      stored_bytes: 2_400_000,
    },
  ],
  skipped: [],
  problems: [],
  warnings: [],
  refreshed: null,
  refresh_problem: null,
  ...over,
});

describe("import result text", () => {
  it("names the pack, counts the files and the saving", () => {
    expect(importTitle(imported({}))).toBe("Import finished");
    expect(importSummary(imported({}))).toBe("3 files stored in one pack.");
    expect(packLines(imported({}))).toEqual([
      "albumen-2027-01-01T14-05-00Z.mva: new pack · 3 files stored, 2.9 MB → 2.3 MB (20% saved)",
    ]);
  });

  it("counts what was found, what was left, and says how to go on", () => {
    const stopped = imported({ cancelled: true, stored: 1, files_found: 12, skipped: [["a/b.jpg", "too large"]] });
    expect(importTitle(stopped)).toBe("Import stopped");
    expect(importSummary(stopped)).toBe(
      "1 file stored in one pack, of 12 found. The rest were not taken. Run Update to show what was stored.",
    );
    expect(importTitle(imported({ files_found: 0, stored: 0, packs: [] }))).toBe("Nothing to import");
    expect(importSummary(imported({ files_found: 0, stored: 0, packs: [] }))).toBe(
      "That folder holds no files, so no pack was made.",
    );
  });

  it("says when the caches did not get made, and stays quiet when they did", () => {
    expect(cachesLine(imported({}))).toBeNull();
    expect(
      cachesLine(imported({ refresh_problem: "the disk is full", packs: [] })),
    ).toBe("The photographs were stored, but the index and thumbnails were not made: the disk is full");
  });

  it("says which files were already in the library", () => {
    const held = imported({
      stored: 1,
      files_found: 3,
      already_held: [
        ["holiday/a.jpg", "D:/p/old.mva"],
        ["b.jpg", "D:/p/old.mva"],
      ],
    });
    expect(importTitle(held)).toBe("Import finished");
    expect(importSummary(held)).toBe(
      "1 file stored in one pack, of 3 found. 2 files were already in the library and not stored again.",
    );
    const all = imported({
      stored: 0,
      already_held: [
        ["a.jpg", "D:/p/old.mva"],
        ["b.jpg", "D:/p/old.mva"],
        ["c.jpg", "D:/p/old.mva"],
      ],
    });
    expect(importTitle(all)).toBe("Already in the library");
    expect(importSummary(all)).toBe(
      "0 files stored in one pack, of 3 found. 3 files were already in the library and not stored again.",
    );
  });

  it("does not divide by nothing", () => {
    expect(savedPct(0, 0)).toBeNull();
    expect(savedPct(1000, 1000)).toBe(0);
    expect(savedPct(2000, 500)).toBe(75);
  });

  it("starts only with two different folders", () => {
    expect(canImport(null, null)).toBe(false);
    expect(canImport("D:/photos", null)).toBe(false);
    expect(canImport("D:/photos", "d:/PHOTOS")).toBe(false);
    expect(canImport("D:/photos", "D:/packs")).toBe(true);
  });

  it("labels the storing step like the others", () => {
    expect(
      stepText({ phase: "import", done: 4, total: 10, current: "holiday/a.jpg" }),
    ).toBe("Storing: 4 of 10 · holiday/a.jpg");
  });
});

describe("favorites and backup text", () => {
  const photo = (name: string, favorite: boolean): Photo => ({
    hash: name,
    name,
    pack: "p",
    frame_offset: 0,
    size: 0,
    taken_at: null,
    width: null,
    height: null,
    favorite,
    tags: [],
    caption: null,
    albums: [],
  });

  it("keeps only the favorites, in order", () => {
    const kept = favoritesOnly([photo("a.jpg", true), photo("b.jpg", false), photo("c.jpg", true)]);
    expect(kept.map((p) => p.name)).toEqual(["a.jpg", "c.jpg"]);
    expect(favoritesOnly([])).toEqual([]);
  });

  it("names the copy and says to keep it elsewhere", () => {
    expect(backupLabel({ path: "D:/safe/journal-2000-02-29T00-00-00Z.mva", bytes: 2048 })).toBe(
      "A copy of the journal was saved to D:/safe/journal-2000-02-29T00-00-00Z.mva (2.0 KB). Keep it somewhere other than the library folder.",
    );
  });
});

describe("tag and album groups", () => {
  const tagged = (name: string, tags: string[], albums: number[]): Photo => ({
    ...photo(name, null),
    tags,
    albums,
  });

  it("narrows to a tag, an album, or nothing at all", () => {
    const photos = [tagged("a.jpg", ["sea"], [1]), tagged("b.jpg", [], [2]), tagged("c.jpg", ["sea"], [])];
    expect(inGroup(photos, { type: "all" }).map((p) => p.name)).toEqual(["a.jpg", "b.jpg", "c.jpg"]);
    expect(inGroup(photos, { type: "tag", tag: "sea" }).map((p) => p.name)).toEqual(["a.jpg", "c.jpg"]);
    expect(inGroup(photos, { type: "tag", tag: "none" })).toEqual([]);
    expect(inGroup(photos, { type: "album", id: 2 }).map((p) => p.name)).toEqual(["b.jpg"]);
    expect(inGroup(photos, { type: "album", id: 9 })).toEqual([]);
  });

  it("names the group, and says when an album is gone", () => {
    const albums: AlbumLine[] = [
      { id: 1, name: "Trips" },
      { id: 2, name: "Two" },
    ];
    expect(groupLabel({ type: "all" }, albums)).toBeNull();
    expect(groupLabel({ type: "tag", tag: "sea" }, albums)).toBe("tagged “sea”");
    expect(groupLabel({ type: "album", id: 2 }, albums)).toBe("in “Two”");
    expect(groupLabel({ type: "album", id: 7 }, albums)).toBe("in “a deleted album”");
  });
});
