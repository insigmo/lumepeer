// The Support group of About (ADR 0186): Lumepeer is free and donations are
// voluntary. Two buttons, each opening one fixed page in the person's own
// browser — the core holds the addresses and opens them, so this window can
// never be talked into opening anything else.

import { html, nothing, type TemplateResult } from 'lit-html';

import type { Locale } from './i18n';
import { t } from './i18n';

/** The pages the core knows how to open. */
export type DonatePage = 'github_sponsors' | 'buy_me_a_coffee';

/** Names are brands, the same in every language; the address is the fallback. */
const PAGES: readonly { readonly id: DonatePage; readonly name: string; readonly address: string }[] = [
  { id: 'github_sponsors', name: 'GitHub Sponsors', address: 'https://github.com/sponsors/insigmo' },
  { id: 'buy_me_a_coffee', name: 'Buy Me a Coffee', address: 'https://buymeacoffee.com/insigmo' },
];

/** How a page is opened; injectable so tests need no Tauri. */
export type OpenDonatePage = (page: DonatePage) => Promise<void>;

export const tauriOpenDonatePage: OpenDonatePage = async (page) => {
  const { invoke } = await import('@tauri-apps/api/core');
  await invoke('donate_open', { args: { page } });
};

/** The page whose browser would not open: its address is shown instead. */
let failed: DonatePage | null = null;

/** Test seam: drops the panel's state between cases. */
export function resetDonatePanel(): void {
  failed = null;
}

async function open(page: DonatePage, openPage: OpenDonatePage, onChange: () => void): Promise<void> {
  try {
    await openPage(page);
    failed = null;
  } catch (error: unknown) {
    console.error('donate_open failed:', error);
    failed = page;
  }
  onChange();
}

/** The Support group of About. */
export function donatePanel(
  locale: Locale,
  onChange: () => void,
  openPage: OpenDonatePage = tauriOpenDonatePage,
): TemplateResult {
  return html`
    <section class="settings-group" data-testid="donate-panel" aria-labelledby="donate-heading">
      <h3 id="donate-heading">${t(locale, 'donate.heading')}</h3>
      <p class="setting-note">${t(locale, 'donate.note')}</p>
      ${PAGES.map(
        (page) => html`
          <div class="setting-row">
            <span class="setting-text">
              <span class="setting-label" id=${`donate-${page.id}`}>${page.name}</span>
              ${failed === page.id
                ? html`<span class="setting-note" role="alert" data-testid="donate-failed"
                    >${t(locale, 'donate.openFailed', page.address)}</span
                  >`
                : nothing}
            </span>
            <button
              type="button"
              class="btn"
              id=${`donate-open-${page.id}`}
              aria-labelledby=${`donate-open-${page.id} donate-${page.id}`}
              data-testid=${`donate-open-${page.id}`}
              @click=${() => void open(page.id, openPage, onChange)}
            >
              ${t(locale, 'donate.action')}
            </button>
          </div>
        `,
      )}
    </section>
  `;
}
