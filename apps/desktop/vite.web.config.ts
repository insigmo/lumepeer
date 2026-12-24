import { rename } from 'node:fs/promises';
import { resolve } from 'node:path';

import { defineConfig, type Plugin } from 'vite';

// The browser build (ADR 0203): the view window's own page with the guest core
// under it as WebAssembly instead of a Tauri application. Published beside the
// page an invite link opens, by `.github/workflows/pages.yml`.
//
//   npm run build:web      after `crates/webguest` is built, see that ADR
//
// `LUMEPEER_WEB_GUEST` names the directory `wasm-bindgen` wrote to.
const root = import.meta.dirname;
const guest = resolve(root, process.env['LUMEPEER_WEB_GUEST'] ?? 'web-guest');
const adapter = resolve(root, 'src/web/tauri.ts');

// The page reaches the host's own relay, which any host may name, so `https:`
// and `wss:` stay open; nothing else does. `unsafe-inline` is for styles only:
// `lit` and the page's own sheet use them.
const POLICY = [
  "default-src 'none'",
  "script-src 'self' 'wasm-unsafe-eval'",
  "style-src 'self' 'unsafe-inline'",
  "img-src 'self' data: blob:",
  "font-src 'self' data:",
  "connect-src 'self' https: wss:",
  "base-uri 'none'",
  "form-action 'none'",
].join('; ');

const HEAD = `<meta http-equiv="Content-Security-Policy" content="${POLICY}" />
    <meta name="referrer" content="no-referrer" />
    <meta name="robots" content="noindex" />`;

const GATE = `<section id="gate" hidden></section>
    <aside id="files-panel" hidden></aside>
    <p id="notice" role="status" hidden></p>`;

function swap(page: string, from: string, to: string): string {
  if (!page.includes(from)) {
    throw new Error(`view.html no longer has ${from}`);
  }
  return page.replace(from, to);
}

/** `view.html` with the browser's own beginning instead of the window's. */
const webPage: Plugin = {
  name: 'lumepeer-web-page',
  transformIndexHtml: {
    order: 'pre',
    handler: (page) =>
      [
        ['<meta charset="utf-8" />', `<meta charset="utf-8" />\n    ${HEAD}`],
        ['<main id="view">', `${GATE}\n    <main id="view" hidden>`],
        ['src="/src/view.ts"', 'src="/src/web/main.ts"'],
      ].reduce((text, [from, to]) => swap(text, from!, to!), page),
  },
  async closeBundle() {
    await rename(resolve(root, 'dist-web/view.html'), resolve(root, 'dist-web/index.html'));
  },
};

export default defineConfig({
  root,
  base: './',
  clearScreen: false,
  plugins: [webPage],
  resolve: {
    alias: {
      '@tauri-apps/api/core': adapter,
      '@tauri-apps/api/window': adapter,
      '#guest-core': resolve(guest, 'lumepeer_web_guest.js'),
    },
  },
  build: {
    outDir: 'dist-web',
    emptyOutDir: true,
    target: 'es2022',
    // The audio worklet is a file of its own, which the policy above allows;
    // inlined it would be a `data:` script, which it does not.
    assetsInlineLimit: 0,
    rollupOptions: { input: resolve(root, 'view.html') },
  },
});
