import { rename } from 'node:fs/promises';
import { resolve } from 'node:path';

import type { Plugin } from 'vite';

const GATE = `<section id="gate" hidden></section>
    <aside id="files-panel" hidden></aside>
    <p id="notice" role="status" hidden></p>`;

function swap(page: string, from: string, to: string): string {
  if (!page.includes(from)) {
    throw new Error(`view.html no longer has ${from}`);
  }
  return page.replace(from, to);
}

/**
 * `view.html` with a beginning of its own instead of the window's: a form
 * before the picture (`src/web/page.ts`). For a browser (ADR 0203) and for the
 * application on a phone (ADR 0202).
 */
export function guestPage(as: { outDir: string; head: string; script: string }): Plugin {
  const swaps = [
    ['<meta charset="utf-8" />', `<meta charset="utf-8" />\n    ${as.head}`],
    ['<main id="view">', `${GATE}\n    <main id="view" hidden>`],
    ['src="/src/view.ts"', `src="${as.script}"`],
  ] as const;
  const out = resolve(import.meta.dirname, as.outDir);
  return {
    name: 'lumepeer-guest-page',
    transformIndexHtml: {
      order: 'pre',
      handler: (page) => swaps.reduce((text, [from, to]) => swap(text, from, to), page),
    },
    async closeBundle() {
      await rename(resolve(out, 'view.html'), resolve(out, 'index.html'));
    },
  };
}
