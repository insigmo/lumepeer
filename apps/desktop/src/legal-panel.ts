// The legal texts in About (ADR 0175): the license agreement, the privacy
// policy and the third-party notices the build ships.
//
// The texts are not compiled in. `ci/render-legal.mjs` writes them into
// `public/legal/` before every build, with the party details of
// `legal/legal.json` filled in, and Vite copies that folder next to the
// pages; this module fetches them from the app's own origin when a reader is
// opened. A build made without the render step (a bare `vite` dev server, a
// test) simply says the document is not part of it.
//
// Markdown is rendered from the small subset the texts use — headings,
// paragraphs, bullet lists and **bold** — straight into lit-html templates,
// never through innerHTML: what reaches the page is text nodes only.

import { html, nothing, type TemplateResult } from 'lit-html';

import type { Locale } from './i18n';
import { t } from './i18n';

/** The documents About links to. */
export type LegalDocument = 'eula' | 'privacy' | 'notices';

interface Meta {
  readonly holder: string;
  readonly first_year: string;
}

type Loaded = { readonly state: 'loading' } | { readonly state: 'ready'; readonly text: string } | { readonly state: 'missing' };

const state: {
  open: LegalDocument | null;
  docs: Map<string, Loaded>;
  meta: Meta | null | undefined;
} = { open: null, docs: new Map(), meta: undefined };

/** Only Russian has its own text; every other locale reads the English one. */
export function legalLanguage(locale: Locale): 'en' | 'ru' {
  return locale === 'ru' ? 'ru' : 'en';
}

/** The file a document is served from, for this locale. */
export function legalPath(doc: LegalDocument, locale: Locale): string {
  return doc === 'notices' ? '/legal/third-party-notices.txt' : `/legal/${doc}.${legalLanguage(locale)}.md`;
}

async function fetchText(path: string): Promise<string | null> {
  try {
    const response = await fetch(path);
    if (!response.ok) {
      return null;
    }
    const text = await response.text();
    // A dev server answers an unknown path with the index page.
    return text.trimStart().startsWith('<') ? null : text;
  } catch {
    return null;
  }
}

function load(path: string, onChange: () => void): Loaded {
  const known = state.docs.get(path);
  if (known) {
    return known;
  }
  const loading: Loaded = { state: 'loading' };
  state.docs.set(path, loading);
  void fetchText(path).then((text) => {
    state.docs.set(path, text == null ? { state: 'missing' } : { state: 'ready', text });
    onChange();
  });
  return loading;
}

function loadMeta(onChange: () => void): void {
  if (state.meta !== undefined) {
    return;
  }
  state.meta = null;
  void fetchText('/legal/meta.json').then((text) => {
    try {
      const parsed = text == null ? null : (JSON.parse(text) as Partial<Meta>);
      if (parsed && typeof parsed.holder === 'string' && typeof parsed.first_year === 'string') {
        state.meta = { holder: parsed.holder, first_year: parsed.first_year };
        onChange();
      }
    } catch {
      // No copyright line, nothing else lost.
    }
  });
}

function inline(text: string): (string | TemplateResult)[] {
  return text.split(/(\*\*.+?\*\*)/g).map((part) =>
    part.startsWith('**') && part.endsWith('**') && part.length > 4 ? html`<strong>${part.slice(2, -2)}</strong>` : part,
  );
}

/** The markdown subset of `legal/*.md`, as templates. */
export function renderLegalMarkdown(markdown: string): TemplateResult[] {
  const blocks: TemplateResult[] = [];
  for (const block of markdown.replace(/\r\n/g, '\n').split(/\n{2,}/)) {
    const text = block.trim();
    if (!text) {
      continue;
    }
    const heading = /^(#{1,3})\s+([\s\S]*)$/.exec(text);
    if (heading) {
      const level = heading[1]?.length ?? 1;
      const body = inline(heading[2] ?? '');
      blocks.push(level === 1 ? html`<h4 class="legal-title">${body}</h4>` : level === 2 ? html`<h5>${body}</h5>` : html`<h6>${body}</h6>`);
      continue;
    }
    const lines = text.split('\n').map((line) => line.trim());
    if (lines.every((line) => line.startsWith('- '))) {
      blocks.push(html`<ul>${lines.map((line) => html`<li>${inline(line.slice(2))}</li>`)}</ul>`);
      continue;
    }
    blocks.push(html`<p>${inline(lines.join(' '))}</p>`);
  }
  return blocks;
}

const TITLES: Record<LegalDocument, 'legal.eula' | 'legal.privacy' | 'legal.notices'> = {
  eula: 'legal.eula',
  privacy: 'legal.privacy',
  notices: 'legal.notices',
};

function reader(doc: LegalDocument, locale: Locale, onChange: () => void): TemplateResult {
  const loaded = load(legalPath(doc, locale), onChange);
  let body: TemplateResult;
  if (loaded.state === 'loading') {
    body = html`<p class="setting-note">${t(locale, 'legal.loading')}</p>`;
  } else if (loaded.state === 'missing') {
    body = html`<p class="setting-note" data-testid="legal-missing">${t(locale, 'legal.unavailable')}</p>`;
  } else if (doc === 'notices') {
    body = html`<pre class="legal-plain">${loaded.text}</pre>`;
  } else {
    body = html`${renderLegalMarkdown(loaded.text)}`;
  }
  return html`
    <div class="legal-reader-head">
      <button
        type="button"
        class="btn"
        data-testid="legal-back"
        @click=${() => {
          state.open = null;
          onChange();
        }}
      >
        ${t(locale, 'legal.back')}
      </button>
      <span class="setting-label">${t(locale, TITLES[doc])}</span>
    </div>
    <div class="legal-reader" data-testid="legal-reader" tabindex="0" lang=${doc === 'notices' ? 'en' : legalLanguage(locale)}>
      ${body}
    </div>
  `;
}

/** The Legal group of About: the copyright line and the three documents. */
export function legalPanel(locale: Locale, onChange: () => void): TemplateResult {
  loadMeta(onChange);
  const open = state.open;
  return html`
    <section class="settings-group legal-panel" data-testid="legal-panel" aria-labelledby="legal-heading">
      <h3 id="legal-heading">${t(locale, 'legal.heading')}</h3>
      ${open
        ? reader(open, locale, onChange)
        : html`
            ${state.meta
              ? html`<p class="setting-note" data-testid="legal-copyright">
                  ${t(locale, 'legal.copyright', `${state.meta.first_year} ${state.meta.holder}`)}
                </p>`
              : nothing}
            ${(['eula', 'privacy', 'notices'] as const).map(
              (doc) => html`
                <div class="setting-row">
                  <span class="setting-label">${t(locale, TITLES[doc])}</span>
                  <button
                    type="button"
                    class="btn"
                    data-testid=${`legal-open-${doc}`}
                    @click=${() => {
                      state.open = doc;
                      onChange();
                    }}
                  >
                    ${t(locale, 'legal.read')}
                  </button>
                </div>
              `,
            )}
          `}
    </section>
  `;
}

/** Forgets what was loaded and which reader was open, for tests. */
export function resetLegalPanel(): void {
  state.open = null;
  state.docs.clear();
  state.meta = undefined;
}
