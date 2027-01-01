import { describe, expect, it } from "vitest";
import type { Overview, PackLine } from "./bridge";
import { byName, fileName, stateLabel, summary } from "./view";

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
