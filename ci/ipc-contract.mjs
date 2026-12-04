#!/usr/bin/env node
// Keeps the webview's `invoke` calls and the Rust `#[tauri::command]`
// signatures describing the same arguments.
//
// The two sides of the IPC boundary agree by convention and nothing else.
// TypeScript type-checks the *webview's* view of a command — the
// `ToolbarCommands` interface and friends — which is a description of what the
// webview believes, not of what Rust declares, so a call can be wrong in every
// way that matters and still compile, still pass the unit tests (which inject
// fakes shaped like the TypeScript interface), and still fail at runtime with
// a rejected promise the caller swallows.
//
// That is not hypothetical. Three commands shipped broken at once:
//
//   monitors_list   sent `{ args: { peer } }`; the command takes `peer`
//   monitor_select  sent `monitorId`;          the struct field is `monitor_id`
//   file_abort      sent `transferId`;         the struct field is `transfer_id`
//
// Tauri snake_cases the *parameter* names of a command, but the fields of a
// struct it hands to serde are matched verbatim. So the picker never listed a
// monitor, choosing one never did anything, and cancelling a file transfer was
// a button that returned an error into an empty `.catch`.
//
// This walks both sides and compares them. It is deliberately a text scan
// rather than a type generator: generating the bindings would solve the
// problem outright but is a change to how the whole frontend calls Rust
// (docs/bugs/09-monitors-and-ipc.md, task 3, option B), and this catches the
// one class of defect that actually occurred, in a file that has no
// dependencies and needs no build step.
//
// What it cannot see: a call whose command name is built at runtime. Every
// call site that names its command with a string literal is checked, including
// the ones that reach `invoke` through a helper, because the literal is what
// is matched rather than the callee.

import { readFileSync, readdirSync, statSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const root = resolve(dirname(fileURLToPath(import.meta.url)), "..");
const COMMANDS_RS = join(root, "apps", "desktop", "src-tauri", "src", "commands.rs");
const WEBVIEW_SRC = join(root, "apps", "desktop", "src");

/** Parameters every command may declare and the webview never supplies. */
const INJECTED_PARAM_TYPES = [/^Window$/, /^tauri::AppHandle$/, /^tauri::State</];

const problems = [];

function fail(where, message) {
  problems.push(`${where}: ${message}`);
}

/** Splits `text` on `,` at bracket depth zero. */
function splitTopLevel(text) {
  const parts = [];
  let depth = 0;
  let start = 0;
  for (let i = 0; i < text.length; i += 1) {
    const c = text[i];
    if (c === "(" || c === "[" || c === "{" || c === "<") depth += 1;
    else if (c === ")" || c === "]" || c === "}" || c === ">") depth -= 1;
    else if (c === "," && depth === 0) {
      parts.push(text.slice(start, i));
      start = i + 1;
    }
  }
  parts.push(text.slice(start));
  return parts.map((part) => part.trim()).filter((part) => part.length > 0);
}

/** The balanced span starting at the opening bracket `open` at `from`. */
function balancedSpan(text, from, open, close) {
  let depth = 0;
  for (let i = from; i < text.length; i += 1) {
    if (text[i] === open) depth += 1;
    else if (text[i] === close) {
      depth -= 1;
      if (depth === 0) return text.slice(from + 1, i);
    }
  }
  return null;
}

/** Rust argument structs: name -> [{ field, optional }]. */
function parseArgStructs(rust) {
  const structs = new Map();
  const re = /pub struct (\w+) \{/g;
  for (let m = re.exec(rust); m !== null; m = re.exec(rust)) {
    const name = m[1];
    const braceAt = rust.indexOf("{", m.index);
    const body = balancedSpan(rust, braceAt, "{", "}");
    if (body === null) continue;
    // `rename_all` would change every field name on the wire. This boundary is
    // snake_case on purpose, so its appearance is the defect rather than
    // something to model.
    const derives = rust.slice(Math.max(0, m.index - 300), m.index);
    if (/#\[serde\(rename_all[\s\S]*$/.test(derives.slice(derives.lastIndexOf("#[derive")))) {
      fail(`commands.rs ${name}`, "carries serde(rename_all); this boundary is snake_case");
    }
    const fields = [];
    for (const line of body.split("\n")) {
      const f = /^\s*pub (\w+): (.+?),?\s*$/.exec(line);
      if (!f) continue;
      fields.push({ field: f[1], optional: f[2].startsWith("Option<") });
    }
    structs.set(name, fields);
  }
  return structs;
}

/**
 * Rust commands: name -> the shape the webview has to send.
 *
 * `{ kind: "none" }`                  takes nothing from the webview
 * `{ kind: "params", keys }`          top-level keys, each a command parameter
 * `{ kind: "struct", param, fields }` one struct parameter, usually `args`
 */
function parseCommands(rust, structs) {
  const commands = new Map();
  const re = /#\[tauri::command\]\s*pub (?:async )?fn (\w+)\s*\(/g;
  for (let m = re.exec(rust); m !== null; m = re.exec(rust)) {
    const name = m[1];
    const params = balancedSpan(rust, m.index + m[0].length - 1, "(", ")");
    if (params === null) continue;
    const supplied = splitTopLevel(params)
      .map((param) => {
        const p = /^(\w+)\s*:\s*([\s\S]+)$/.exec(param);
        return p ? { name: p[1], type: p[2].trim() } : null;
      })
      .filter((param) => param !== null)
      .filter((param) => !INJECTED_PARAM_TYPES.some((pattern) => pattern.test(param.type)));

    if (supplied.length === 0) {
      commands.set(name, { kind: "none" });
      continue;
    }
    if (supplied.length === 1 && structs.has(supplied[0].type)) {
      commands.set(name, {
        kind: "struct",
        param: supplied[0].name,
        fields: structs.get(supplied[0].type),
      });
      continue;
    }
    commands.set(name, {
      kind: "params",
      keys: supplied.map((param) => ({
        field: param.name,
        optional: param.type.startsWith("Option<"),
      })),
    });
  }
  return commands;
}

/** Keys of one object literal, or null when it is not one this can read. */
function objectKeys(text) {
  const keys = [];
  for (const part of splitTopLevel(text)) {
    const withValue = /^(['"]?)([A-Za-z_$][\w$]*)\1\s*:/.exec(part);
    if (withValue) {
      keys.push(withValue[2]);
      continue;
    }
    const shorthand = /^([A-Za-z_$][\w$]*)$/.exec(part);
    if (shorthand) {
      keys.push(shorthand[1]);
      continue;
    }
    return null; // a spread, a computed key: the keys are not written here
  }
  return keys;
}

function tsFiles(dir) {
  const out = [];
  for (const entry of readdirSync(dir)) {
    const path = join(dir, entry);
    if (statSync(path).isDirectory()) {
      out.push(...tsFiles(path));
    } else if (entry.endsWith(".ts") && !entry.endsWith(".test.ts") && !entry.endsWith(".d.ts")) {
      out.push(path);
    }
  }
  return out;
}

function checkKeys(where, sent, expected, what) {
  const wanted = new Set(expected.map((entry) => entry.field));
  for (const key of sent) {
    if (!wanted.has(key)) {
      fail(where, `sends ${what} \`${key}\`, which the Rust side does not take`);
    }
  }
  for (const entry of expected) {
    if (!entry.optional && !sent.includes(entry.field)) {
      fail(where, `never sends ${what} \`${entry.field}\`, which the Rust side requires`);
    }
  }
}

const rust = readFileSync(COMMANDS_RS, "utf8");
const commands = parseCommands(rust, parseArgStructs(rust));
if (commands.size === 0) {
  console.error("ipc-contract: found no #[tauri::command] in commands.rs — the parser is stale");
  process.exit(2);
}

let checked = 0;
for (const file of tsFiles(WEBVIEW_SRC)) {
  const source = readFileSync(file, "utf8");
  const rel = file.slice(root.length + 1).replaceAll("\\", "/");
  // Every string literal that names a command, wherever it is written: some
  // call sites hand the name to a helper that invokes it (`invite-view.ts`),
  // and those are exactly as able to get the shape wrong.
  const re = /['"]([a-z][a-z0-9_]*)['"]/g;
  for (let m = re.exec(source); m !== null; m = re.exec(source)) {
    const shape = commands.get(m[1]);
    if (shape === undefined) continue;
    const line = source.slice(0, m.index).split("\n").length;
    const where = `${rel}:${line} ${m[1]}`;
    const rest = source.slice(m.index + m[0].length);
    const withObject = /^\s*,\s*\{/.exec(rest);

    if (/^\s*\)/.test(rest)) {
      checked += 1;
      if (shape.kind !== "none") {
        fail(where, "is called with no arguments, but the Rust side takes some");
      }
      continue;
    }
    if (!withObject) continue; // not a call site, or one built at runtime

    const braceAt = m.index + m[0].length + withObject[0].length - 1;
    const body = balancedSpan(source, braceAt, "{", "}");
    if (body === null) continue;
    const top = objectKeys(body);
    if (top === null) continue;
    checked += 1;

    if (shape.kind === "none") {
      fail(where, `is called with { ${top.join(", ")} }, but the Rust side takes nothing`);
      continue;
    }
    if (shape.kind === "params") {
      checkKeys(where, top, shape.keys, "parameter");
      continue;
    }
    // One struct parameter: the object has exactly that key, and its own
    // object carries the struct's fields verbatim — Tauri renames parameters,
    // never struct fields.
    if (top.length !== 1 || top[0] !== shape.param) {
      fail(
        where,
        `sends { ${top.join(", ")} }, but the Rust side takes one \`${shape.param}\` struct`,
      );
      continue;
    }
    const nestedAt = new RegExp(`\\b${shape.param}\\s*:\\s*\\{`).exec(body);
    if (!nestedAt) {
      fail(where, `passes \`${shape.param}\` as something other than an object literal`);
      continue;
    }
    const nested = balancedSpan(body, nestedAt.index + nestedAt[0].length - 1, "{", "}");
    const fields = nested === null ? null : objectKeys(nested);
    if (fields === null) continue;
    checkKeys(where, fields, shape.fields, "field");
  }
}

// ---------------------------------------------------------------------------
// Per window: every command a window's own code invokes is allowed by that
// window's capability.
//
// Tauri checks a call against the capabilities of the window it comes from,
// so a command allowed for `main` and invoked from a `view-*` window is
// refused at run time — and the webview swallows the refusal wherever the call
// is best-effort. The Rust test `every_command_the_webview_names_is_allowed_by_
// a_capability` only asks whether *some* capability allows the command; this
// follows each page's module graph and asks the capability of the windows that
// load it. It also catches an `invoke` of a command that does not exist at
// all, which the shape check above skips because it only knows real names.

/**
 * Each page, and the capabilities of the windows that load it: a command it
 * invokes must be allowed by at least one of them (none: it invokes nothing).
 */
const PAGES = {
  "index.html": ["main.json"],
  // The access-settings process loads its page into the window labelled
  // `main` (access_settings.rs), so main.json is what governs it.
  "access.html": ["main.json"],
  "view.html": ["view.json"],
  "hostbar.html": ["hostbar.json"],
  "terminal.html": ["terminal.json"],
  // Beside a view it is a `files-*` window; as a session of its own it takes
  // the view's label, `view-*`, and with it view.json (view_windows.rs, ADR
  // 0124) — which is how its close may end the session.
  "files.html": ["files.json", "view.json"],
  // The session indicator has no capability at all: it must invoke nothing.
  "agentbar.html": [],
};

const DESKTOP = join(root, "apps", "desktop");
const CAPABILITIES = join(DESKTOP, "src-tauri", "capabilities");

/** The application commands a capability file allows. */
function allowedCommands(file) {
  const capability = JSON.parse(readFileSync(join(CAPABILITIES, file), "utf8"));
  const allowed = new Set();
  for (const permission of capability.permissions) {
    const id = typeof permission === "string" ? permission : permission.identifier;
    if (id.startsWith("allow-")) allowed.add(id.slice("allow-".length).replaceAll("-", "_"));
  }
  return allowed;
}

/** The local modules `file` imports, statically or with `import()`. */
function localImports(file, source) {
  const out = [];
  const re = /(?:\bfrom\s*|\bimport\s*\(\s*|\bimport\s+)['"](\.{1,2}\/[^'"]+)['"]/g;
  for (let m = re.exec(source); m !== null; m = re.exec(source)) {
    const target = resolve(dirname(file), m[1]).replace(/\.js$/, "");
    out.push(target.endsWith(".ts") ? target : `${target}.ts`);
  }
  return out;
}

/** Every local module reachable from `entry`. */
function moduleGraph(entry) {
  const seen = new Set();
  const queue = [entry];
  while (queue.length > 0) {
    const file = queue.pop();
    if (seen.has(file)) continue;
    let source;
    try {
      source = readFileSync(file, "utf8");
    } catch {
      continue; // a stylesheet or another import that is not a module here
    }
    seen.add(file);
    // `import type` is erased at compile time: it loads nothing.
    queue.push(...localImports(file, source.replace(/import\s+type[^;]*;/g, "")));
  }
  return seen;
}

const htmlPages = readdirSync(DESKTOP).filter((entry) => entry.endsWith(".html"));
for (const page of htmlPages) {
  if (!(page in PAGES)) {
    fail(`apps/desktop/${page}`, "is a page with no entry in ipc-contract.mjs's PAGES table");
  }
}
// Which pages load each module. A module several pages share is checked
// against all of their capabilities together: its graph is module-level, so a
// shared module's history call is "reached" from the view window just
// because the toolbar imports one of its constants. A module only one page
// loads — its entry module above all — is checked against that page alone.
const pagesOf = new Map();
for (const [page, capabilities] of Object.entries(PAGES)) {
  if (!htmlPages.includes(page)) {
    fail(`apps/desktop/${page}`, "is in ipc-contract.mjs's PAGES table but does not exist");
    continue;
  }
  const html = readFileSync(join(DESKTOP, page), "utf8");
  const script = /<script[^>]*type="module"[^>]*src="\/?([^"]+)"/.exec(html);
  if (!script) {
    fail(`apps/desktop/${page}`, "loads no module script");
    continue;
  }
  for (const file of moduleGraph(join(DESKTOP, script[1]))) {
    if (!pagesOf.has(file)) pagesOf.set(file, []);
    pagesOf.get(file).push({ page, capabilities });
  }
}
let invokesChecked = 0;
for (const [file, pages] of pagesOf) {
  const capabilities = [...new Set(pages.flatMap((entry) => entry.capabilities))];
  const allowed = new Set(capabilities.flatMap((capability) => [...allowedCommands(capability)]));
  const source = readFileSync(file, "utf8");
  const rel = file.slice(root.length + 1).replaceAll("\\", "/");
  const re = /\binvoke\s*(?:<[^()]*?>)?\s*\(\s*['"]([a-z][a-z0-9_]*)['"]/g;
  for (let m = re.exec(source); m !== null; m = re.exec(source)) {
    const where = `${rel}:${source.slice(0, m.index).split("\n").length} ${m[1]}`;
    invokesChecked += 1;
    if (!commands.has(m[1])) {
      fail(where, "invokes a command that commands.rs does not define");
    } else if (!allowed.has(m[1])) {
      const loaders = pages.map((entry) => entry.page).join(", ");
      fail(
        where,
        `is loaded by ${loaders}, and none of their windows' capabilities (${capabilities.join(", ") || "none"}) allows it`,
      );
    }
  }
}

if (problems.length > 0) {
  console.error("ipc-contract: the webview and the Rust commands disagree\n");
  for (const problem of problems) console.error(`  ${problem}`);
  console.error(
    "\nThe fix is on the TypeScript side: Tauri snake_cases command parameters," +
      "\nbut struct fields are matched verbatim, and this boundary is snake_case.",
  );
  process.exit(1);
}

console.log(
  `ipc-contract: ${checked} call sites agree with ${commands.size} commands;` +
    ` ${invokesChecked} invokes are allowed by their own window's capability`,
);
