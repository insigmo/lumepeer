// Writes a release version into the three manifests that carry it:
// Cargo.toml, apps/desktop/package.json and tauri.conf.json.
//
// release.yml runs this twice on the same commit: in every build row, so the
// bundles carry the new version while `ci` is still running, and in the
// `version` job, whose commit is the one the tag points at. Both runs must
// produce the same tree, so the edit lives here once instead of in two `sed`
// blocks (BSD sed on the macOS rows reads neither `-i` nor `0,/re/` the way
// GNU sed does).
//
// Usage: node ci/bump-version.mjs <version>
import { readFileSync, writeFileSync } from "node:fs";

const version = process.argv[2];
if (!/^\d+\.\d+\.\d+$/.test(version ?? "")) {
  console.error(`usage: node ci/bump-version.mjs <major.minor.patch> (got ${version})`);
  process.exit(1);
}

const edits = [
  // Every line that starts with `version = "` — the workspace version.
  ["Cargo.toml", /^version = ".*"/gm, `version = "${version}"`],
  // Only the first `"version": "…"` of each JSON file: the package's own.
  ["apps/desktop/package.json", /"version": "[^"]*"/, `"version": "${version}"`],
  ["apps/desktop/src-tauri/tauri.conf.json", /"version": "[^"]*"/, `"version": "${version}"`],
];

for (const [path, pattern, replacement] of edits) {
  const before = readFileSync(path, "utf8");
  if (!pattern.test(before)) {
    console.error(`${path}: no version field matched ${pattern}`);
    process.exit(1);
  }
  pattern.lastIndex = 0;
  writeFileSync(path, before.replace(pattern, replacement));
}
console.log(`manifests now at ${version}`);
