#!/usr/bin/env node
// Renders the legal texts a build ships (ADR 0175).
//
//     node ci/render-legal.mjs            # everything, before a build
//     node ci/render-legal.mjs --check    # texts and installer RTF only, into a temp dir
//     node ci/render-legal.mjs --no-notices
//
// `legal/legal.json` is the one place the party details live: the rights
// holder, the contact e-mail, the governing law and where the servers are.
// This substitutes them into `legal/*.md` and writes what the app and the
// installers read:
//
//   apps/desktop/public/legal/{eula,privacy}.{en,ru}.md  the About screen
//   apps/desktop/public/legal/meta.json                  the copyright line
//   apps/desktop/public/legal/third-party-notices.txt    every shipped dependency
//   apps/desktop/src-tauri/legal/EULA.rtf                both installers
//   apps/desktop/src-tauri/legal/tauri.legal.json        the bundle copyright
//
// All of it is generated, so none of it is committed: the owner edits
// legal.json and the next build carries it everywhere.
//
// The RTF is pure ASCII on purpose. Tauri hands `bundle.licenseFile` to the
// MSI as-is when it ends in .rtf, but wraps a .txt in an ANSI-codepage RTF of
// its own, which turns Cyrillic into mojibake; and the NSIS bundler prefixes
// the file with a UTF-8 BOM, which makensis skips before it looks for `{\rtf`.
// An RTF whose every non-ASCII character is a `\uN?` escape reads the same to
// both.
//
// Third-party notices come from `cargo metadata` (the crates the shipped
// binaries link, normal dependencies only) and from the production npm
// dependencies of the UI. Each package's own license, copying, notice and
// patent files are reproduced, the vendored C libraries' (libaom, libopus,
// SQLite and the like) included; identical texts are printed once with the
// list of packages that carry them.

import { execFileSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { existsSync, mkdirSync, mkdtempSync, readdirSync, readFileSync, statSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

const ROOT = resolve(dirname(fileURLToPath(import.meta.url)), '..');
const LEGAL = join(ROOT, 'legal');
const DESKTOP = join(ROOT, 'apps', 'desktop');
/** The documents, by base name, each in both languages. */
export const DOCUMENTS = ['eula', 'privacy'];
export const LANGUAGES = ['en', 'ru'];
/** The binaries an installer carries: the app and its sidecars. */
const SHIPPED = ['lumepeer-desktop', 'lumepeer-decoder-worker', 'lumepeer-service', 'lumepeer-terminal-worker', 'lumepeer-cli'];

/** Reads legal.json, dropping the `_readme` note. */
export function loadValues(path = join(LEGAL, 'legal.json')) {
  const raw = JSON.parse(readFileSync(path, 'utf8'));
  const values = {};
  for (const [key, value] of Object.entries(raw)) {
    if (key.startsWith('_')) continue;
    if (typeof value !== 'string') throw new Error(`legal.json: "${key}" must be a string`);
    values[key] = value;
  }
  return values;
}

/** The keys whose value is still a bracketed placeholder. */
export function placeholders(values) {
  return Object.keys(values).filter((key) => /^\s*\[.*\]\s*$/.test(values[key]));
}

/** Replaces every `{{key}}`; an unknown key is an error, never a blank. */
export function substitute(text, values, name = 'text') {
  return text.replace(/\{\{\s*([a-z0-9_]+)\s*\}\}/gi, (_, key) => {
    if (!(key in values)) throw new Error(`${name}: unknown placeholder {{${key}}}`);
    return values[key];
  });
}

/** The markdown subset the texts use, flattened to RTF paragraphs. */
export function markdownToRtfBody(markdown) {
  const out = [];
  for (const block of markdown.replace(/\r\n/g, '\n').split(/\n{2,}/)) {
    const text = block.trim();
    if (!text) continue;
    const heading = /^(#{1,3})\s+(.*)$/s.exec(text);
    if (heading) {
      const size = heading[1].length === 1 ? 28 : 22;
      out.push(`{\\pard\\sb240\\sa120\\b\\fs${size} ${rtfEscape(stripInline(heading[2]))}\\par}`);
      continue;
    }
    const lines = text.split('\n').map((line) => line.trim());
    if (lines.every((line) => line.startsWith('- '))) {
      for (const line of lines) {
        out.push(`{\\pard\\li360\\fi-240\\sa60\\fs20 \\u8226? ${rtfInline(line.slice(2))}\\par}`);
      }
      continue;
    }
    out.push(`{\\pard\\sa120\\fs20 ${rtfInline(lines.join(' '))}\\par}`);
  }
  return out.join('\n');
}

function stripInline(text) {
  return text.replace(/\*\*(.+?)\*\*/g, '$1');
}

function rtfInline(text) {
  // Bold runs: escape the pieces, then wrap the bold ones.
  return text
    .split(/(\*\*.+?\*\*)/g)
    .map((part) => (part.startsWith('**') && part.endsWith('**') ? `{\\b ${rtfEscape(part.slice(2, -2))}}` : rtfEscape(part)))
    .join('');
}

/** Escapes RTF control characters and writes every non-ASCII code unit as `\uN?`. */
export function rtfEscape(text) {
  let out = '';
  for (let i = 0; i < text.length; i += 1) {
    const code = text.charCodeAt(i);
    const ch = text[i];
    if (ch === '\\' || ch === '{' || ch === '}') out += `\\${ch}`;
    else if (code < 0x80) out += ch;
    else out += `\\u${code > 0x7fff ? code - 0x10000 : code}?`;
  }
  return out;
}

/** The installer's license: English, then Russian, in one ASCII RTF. */
export function eulaRtf(rendered) {
  const parts = LANGUAGES.map((lang) => markdownToRtfBody(rendered[`eula.${lang}`]));
  return [
    '{\\rtf1\\ansi\\ansicpg1252\\deff0\\uc1',
    '{\\fonttbl{\\f0\\fswiss\\fcharset0 Segoe UI;}}',
    '\\viewkind4\\f0\\fs20',
    parts.join('\n{\\pard\\sa240\\qc\\fs20 * * *\\par}\n'),
    '}',
    '',
  ].join('\n');
}

/** Renders every document in both languages. */
export function renderDocuments(values) {
  const rendered = {};
  for (const doc of DOCUMENTS) {
    for (const lang of LANGUAGES) {
      const name = `${doc}.${lang}`;
      const source = readFileSync(join(LEGAL, `${name}.md`), 'utf8');
      rendered[name] = substitute(source, values, `legal/${name}.md`);
    }
  }
  return rendered;
}

const LICENSE_FILE = /^(licen[cs]e|copying|notice|copyright|patents|unlicense)([-._].*)?$/i;
const SKIP_DIRS = new Set(['.git', 'target', 'node_modules', 'test', 'tests', 'testdata', 'examples', 'benches', 'docs', 'doc', 'fuzz', '.github']);

/** License-like files of one package: its own, and those of code it vendors (three levels down). */
export function licenseFiles(dir, depth = 0) {
  const found = [];
  let entries;
  try {
    entries = readdirSync(dir, { withFileTypes: true });
  } catch {
    return found;
  }
  for (const entry of entries.sort((a, b) => a.name.localeCompare(b.name))) {
    const path = join(dir, entry.name);
    if (entry.isFile() && LICENSE_FILE.test(entry.name) && !/\.(rs|c|h|py|sh|toml|json|html|cmake)$/i.test(entry.name)) {
      found.push(path);
    } else if (entry.isDirectory() && depth < 3 && !SKIP_DIRS.has(entry.name.toLowerCase())) {
      found.push(...licenseFiles(path, depth + 1));
    }
  }
  return found;
}

function cargoPackages() {
  const args = ['metadata', '--format-version', '1'];
  const target = process.env.TAURI_ENV_TARGET_TRIPLE || process.env.CARGO_BUILD_TARGET;
  if (target) args.push('--filter-platform', target);
  const meta = JSON.parse(
    execFileSync('cargo', args, { cwd: ROOT, encoding: 'utf8', maxBuffer: 256 * 1024 * 1024, stdio: ['ignore', 'pipe', 'inherit'] }),
  );
  const byId = new Map(meta.packages.map((pkg) => [pkg.id, pkg]));
  const nodes = new Map(meta.resolve.nodes.map((node) => [node.id, node]));
  const roots = meta.packages.filter((pkg) => SHIPPED.includes(pkg.name)).map((pkg) => pkg.id);
  if (roots.length !== SHIPPED.length) throw new Error(`cargo metadata: expected ${SHIPPED.join(', ')}`);
  const seen = new Set();
  const queue = [...roots];
  while (queue.length) {
    const id = queue.pop();
    if (seen.has(id)) continue;
    seen.add(id);
    for (const dep of nodes.get(id)?.deps ?? []) {
      // Normal dependencies only: build scripts and proc macros run on the
      // build machine and are not in the binary.
      if (dep.dep_kinds.some((kind) => kind.kind === null)) queue.push(dep.pkg);
    }
  }
  return [...seen]
    .map((id) => byId.get(id))
    .filter((pkg) => pkg && !(SHIPPED.includes(pkg.name)))
    .map((pkg) => ({
      name: pkg.name,
      version: pkg.version,
      license: pkg.license ?? (pkg.license_file ? `see ${pkg.license_file}` : 'unspecified'),
      url: pkg.repository ?? pkg.homepage ?? '',
      dir: dirname(pkg.manifest_path),
      ours: pkg.source == null,
    }))
    .filter((pkg) => !pkg.ours || licenseFiles(pkg.dir).length > 0);
}

function npmPackages() {
  const modules = join(DESKTOP, 'node_modules');
  const manifest = JSON.parse(readFileSync(join(DESKTOP, 'package.json'), 'utf8'));
  const seen = new Map();
  const queue = Object.keys(manifest.dependencies ?? {});
  while (queue.length) {
    const name = queue.pop();
    if (seen.has(name)) continue;
    const dir = join(modules, ...name.split('/'));
    const pkgPath = join(dir, 'package.json');
    if (!existsSync(pkgPath)) throw new Error(`npm dependency ${name} is not installed (run npm install in apps/desktop)`);
    const pkg = JSON.parse(readFileSync(pkgPath, 'utf8'));
    seen.set(name, {
      name,
      version: pkg.version,
      license: typeof pkg.license === 'string' ? pkg.license : 'unspecified',
      url: typeof pkg.repository === 'string' ? pkg.repository : (pkg.repository?.url ?? pkg.homepage ?? ''),
      dir,
    });
    queue.push(...Object.keys(pkg.dependencies ?? {}));
  }
  return [...seen.values()];
}

function normalize(text) {
  return text.replace(/\r\n/g, '\n').replace(/[ \t]+$/gm, '').trim();
}

/** SPDX ids a file name says it holds the text of, for packages that ship none. */
const NAMED_TEXTS = [
  [/(^|[-._])mit([-._]|$)/i, 'MIT'],
  [/apache/i, 'Apache-2.0'],
  [/zlib/i, 'Zlib'],
  [/(^|[-._])(bsl|boost)/i, 'BSL-1.0'],
];

function spdxIds(expression) {
  return expression.split(/\s+(?:OR|AND|WITH)\s+|\//).map((id) => id.replace(/[()]/g, '').trim()).filter(Boolean);
}

/** The notices file: a package list, then each distinct license text once. */
export function noticesText(groups) {
  const texts = new Map(); // hash -> { text, users: Set }
  const references = new Map(); // SPDX id -> hash of a standard text
  const scanned = groups.map(({ title, packages }) => ({
    title,
    packages: packages
      .sort((a, b) => a.name.localeCompare(b.name) || a.version.localeCompare(b.version))
      .map((pkg) => {
        const files = [];
        for (const file of licenseFiles(pkg.dir).filter((path) => statSync(path).size < 512 * 1024)) {
          const text = normalize(readFileSync(file, 'utf8'));
          if (!text) continue;
          const hash = createHash('sha256').update(text.replace(/\s+/g, ' ')).digest('hex').slice(0, 12);
          if (!texts.has(hash)) texts.set(hash, { text, users: new Set() });
          const name = file.slice(pkg.dir.length + 1).replace(/\\/g, '/');
          files.push({ name, hash });
          for (const [pattern, id] of NAMED_TEXTS) if (pattern.test(name) && !references.has(id)) references.set(id, hash);
        }
        const ids = spdxIds(pkg.license);
        if (ids.length === 1 && files.length === 1 && !references.has(ids[0])) references.set(ids[0], files[0].hash);
        return { ...pkg, files };
      }),
  }));

  const lines = [];
  for (const { title, packages } of scanned) {
    lines.push(`${title} (${packages.length})`, '='.repeat(title.length), '');
    for (const pkg of packages) {
      const label = `${pkg.name} ${pkg.version}`;
      lines.push(`- ${label} — ${pkg.license}${pkg.url ? ` — ${pkg.url}` : ''}`);
      for (const { name, hash } of pkg.files) {
        texts.get(hash).users.add(label);
        lines.push(`  text [${hash}]: ${name}`);
      }
      if (pkg.files.length === 0) {
        const standard = spdxIds(pkg.license)
          .filter((id) => references.has(id))
          .map((id) => `${id} [${references.get(id)}]`);
        lines.push(
          `  (ships no license file; the standard text of its license applies${standard.length ? `: ${standard.join(', ')}` : ''})`,
        );
        for (const id of spdxIds(pkg.license)) if (references.has(id)) texts.get(references.get(id)).users.add(`${label} (standard ${id} text)`);
      }
    }
    lines.push('');
  }
  lines.push('License, copying, notice and patent texts', '==========================================', '');
  for (const [hash, { text, users }] of texts) {
    lines.push(`----- [${hash}] used by: ${[...users].sort().join(', ')}`, '', text, '');
  }
  return lines.join('\n');
}

function header(values) {
  return [
    'Lumepeer — third-party notices',
    '',
    `Lumepeer is proprietary software, copyright (c) ${values.first_year} ${values.holder}.`,
    'It includes the third-party components listed below, each under its own license.',
    'Their copyright notices, license terms, notices and patent grants are reproduced',
    'here as those licenses require. The Rust standard library is used under the',
    'MIT license and the Apache License 2.0.',
    '',
    '',
  ].join('\n');
}

function main() {
  const flags = new Set(process.argv.slice(2));
  const check = flags.has('--check');
  const values = loadValues();
  const left = placeholders(values);
  if (left.length) {
    const message = `legal/legal.json still holds placeholders: ${left.join(', ')} — the shipped legal texts show them as written (docs/release-readiness/OWNER-TODO.md)`;
    console.warn(process.env.GITHUB_ACTIONS ? `::warning::${message}` : `warning: ${message}`);
  }
  const rendered = renderDocuments(values);
  for (const [name, text] of Object.entries(rendered)) {
    if (/\{\{|\}\}/.test(text)) throw new Error(`legal/${name}.md: an unbalanced placeholder survived rendering`);
  }

  const base = check ? mkdtempSync(join(tmpdir(), 'lumepeer-legal-')) : ROOT;
  const publicDir = check ? join(base, 'public') : join(DESKTOP, 'public', 'legal');
  const rtfDir = check ? base : join(DESKTOP, 'src-tauri', 'legal');
  mkdirSync(publicDir, { recursive: true });
  mkdirSync(rtfDir, { recursive: true });
  for (const [name, text] of Object.entries(rendered)) writeFileSync(join(publicDir, `${name}.md`), text);
  writeFileSync(
    join(publicDir, 'meta.json'),
    `${JSON.stringify({ holder: values.holder, first_year: values.first_year, effective_date: values.effective_date })}\n`,
  );
  // Merged into the release build with `tauri build --config` (release.yml):
  // the copyright of the Windows file properties, the macOS bundle and the
  // Linux packages, which tauri.conf.json cannot carry without the holder.
  writeFileSync(
    join(rtfDir, 'tauri.legal.json'),
    `${JSON.stringify({ bundle: { copyright: `Copyright (c) ${values.first_year} ${values.holder}. All rights reserved.` } }, null, 2)}
`,
  );
  const rtf = eulaRtf(rendered);
  if (/[^\x00-\x7f]/.test(rtf)) throw new Error('EULA.rtf must be pure ASCII');
  writeFileSync(join(rtfDir, 'EULA.rtf'), rtf);

  if (!check && !flags.has('--no-notices')) {
    const notices =
      header(values) +
      noticesText([
        { title: 'Rust crates', packages: cargoPackages() },
        { title: 'Interface (npm) packages', packages: npmPackages() },
      ]);
    writeFileSync(join(publicDir, 'third-party-notices.txt'), notices);
    console.log(`third-party notices: ${(notices.length / 1024).toFixed(0)} KiB`);
  }
  console.log(`legal texts rendered${check ? ' (check)' : ''} into ${publicDir}`);
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  try {
    main();
  } catch (error) {
    console.error(`render-legal: ${error.message}`);
    process.exit(1);
  }
}
