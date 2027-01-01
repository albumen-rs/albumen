// Checks the licence of every package installed under app/node_modules,
// against the list ADR 0011 allows for npm. `cargo deny` cannot see this
// tree, so CI runs this instead. Exits 1 naming every package that is not
// allowed, or whose licence is missing or not understood.
//
// Usage: node scripts/check-licences.mjs   (from app/)
//
// A package passes when its `license` field, split on " OR " and "/", has
// at least one SPDX id on the list (the rule cargo-deny applies to Rust).

import { readdirSync, readFileSync, statSync } from "node:fs";
import { join } from "node:path";

const ALLOWED = new Set([
  "MIT",
  "Apache-2.0",
  "BSD-2-Clause",
  "BSD-3-Clause",
  "ISC",
  "0BSD",
  // Vite 8 depends on lightningcss (MPL-2.0). Accepted for dependency use
  // only, as `option-ext` is on the Rust side: weak, file-level copyleft,
  // and none of its files is modified.
  "MPL-2.0",
]);

const root = new URL("..", import.meta.url).pathname.replace(/^\/([A-Za-z]:)/, "$1");
const modules = join(root, "node_modules");

function* packages(dir) {
  let entries;
  try {
    entries = readdirSync(dir, { withFileTypes: true });
  } catch {
    return;
  }
  for (const entry of entries) {
    if (!entry.isDirectory()) continue;
    if (entry.name.startsWith(".")) continue;
    const at = join(dir, entry.name);
    if (entry.name.startsWith("@")) {
      yield* packages(at);
      continue;
    }
    const manifest = join(at, "package.json");
    try {
      if (statSync(manifest).isFile()) yield { name: entry.name, dir: at, manifest };
    } catch {
      // Not a package (no package.json): nothing to check.
    }
    // Nested installs have their own node_modules.
    yield* packages(join(at, "node_modules"));
  }
}

const bad = [];
let checked = 0;
const seen = new Set();
for (const pkg of packages(modules)) {
  const key = pkg.dir.slice(modules.length);
  if (seen.has(key)) continue;
  seen.add(key);
  const manifest = JSON.parse(readFileSync(pkg.manifest, "utf8"));
  const version = manifest.version ?? "?";
  const licence = typeof manifest.license === "string" ? manifest.license : "";
  const ids = licence
    .split(/\s+OR\s+|\//)
    .map((id) => id.trim().replace(/^\(|\)$/g, ""))
    .filter(Boolean);
  checked += 1;
  if (ids.length === 0 || !ids.some((id) => ALLOWED.has(id))) {
    bad.push(`${manifest.name ?? pkg.name}@${version}: ${licence || "no licence field"}`);
  }
}

if (bad.length > 0) {
  console.error(`app: ${bad.length} of ${checked} npm packages are not on the allowed list (ADR 0011):`);
  for (const line of bad.sort()) console.error(`  ${line}`);
  process.exit(1);
}
console.log(`app: ${checked} npm packages checked; every licence is on the allowed list (ADR 0011).`);
