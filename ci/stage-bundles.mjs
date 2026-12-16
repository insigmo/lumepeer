#!/usr/bin/env node
// Collects what a build row puts on the release page into `release-upload/`,
// under the names it is published with, for the `publish` job of release.yml.
//
//     node ci/stage-bundles.mjs <target triple> <bundle directory>
//
// Node rather than a shell script because of the windows-arm64 row: Git's bash
// is an emulated x64 program there, and on 2026-12-15 it crashed in this step
// in two attempts out of three (exit code -2147483644, no output), with every
// bundle already built.

import { copyFileSync, mkdirSync, readdirSync, rmSync } from 'node:fs';
import { join } from 'node:path';

// The bundle formats a release carries. The .zip archives sitting next to them
// are updater leftovers: nothing on a release page or in latest.json refers to
// them.
const BUNDLE = /(\.deb|\.rpm|\.AppImage|\.msi|-setup\.exe|\.dmg|\.app\.tar\.gz)(\.sig)?$/;

// The macOS updater bundle is published with its arch in the name
// (Lumepeer_aarch64.app.tar.gz), as tauri-action named it while it uploaded:
// the manifest job, and every client already holding a darwin-* URL, expects
// that name rather than the one the CLI wrote.
const MAC_ARCH = { 'aarch64-apple-darwin': 'aarch64', 'x86_64-apple-darwin': 'x64' };

const STAGE = 'release-upload';

const [target, bundleDir] = process.argv.slice(2);
if (!target || !bundleDir) {
  console.error('usage: node ci/stage-bundles.mjs <target triple> <bundle directory>');
  process.exit(2);
}

// Exactly bundle/<format>/<file>, which is where every bundle lands, and so
// out of the Lumepeer.app directory tree.
const files = readdirSync(bundleDir, { withFileTypes: true })
  .filter((format) => format.isDirectory())
  .flatMap((format) =>
    readdirSync(join(bundleDir, format.name), { withFileTypes: true })
      .filter((file) => file.isFile() && BUNDLE.test(file.name))
      .map((file) => ({ from: join(bundleDir, format.name, file.name), name: file.name })),
  );

if (files.length === 0) {
  console.log(`::error::no bundles under ${bundleDir}`);
  process.exit(1);
}

rmSync(STAGE, { recursive: true, force: true });
mkdirSync(STAGE);
const arch = MAC_ARCH[target];
for (const { from, name } of files) {
  const published = arch ? name.replace('.app.tar.gz', `_${arch}.app.tar.gz`) : name;
  copyFileSync(from, join(STAGE, published));
  console.log(`staged ${published}`);
}
