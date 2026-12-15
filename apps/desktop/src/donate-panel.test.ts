// The donate buttons in About (ADR 0186).
//
// What these tests pin down: About offers the two pages and nothing else; a
// click asks the core for that page by its fixed name, never by address; and
// when no browser opens, the address is shown so it can be typed by hand.
import { render } from 'lit-html';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

import { donatePanel, resetDonatePanel, type OpenDonatePage } from './donate-panel';
import { SUPPORTED_LOCALES, t } from './i18n';

const openPage = vi.fn<OpenDonatePage>();
let container: HTMLElement;

function draw(): void {
  render(donatePanel('en', draw, openPage), container);
}

function button(page: string): HTMLButtonElement {
  const found = container.querySelector<HTMLButtonElement>(`[data-testid="donate-open-${page}"]`);
  if (!found) throw new Error(`no button for ${page}`);
  return found;
}

beforeEach(() => {
  resetDonatePanel();
  openPage.mockReset();
  container = document.createElement('div');
  document.body.appendChild(container);
  draw();
});

afterEach(() => {
  container.remove();
});

describe('donate panel', () => {
  it('opens each page by its fixed name', async () => {
    openPage.mockResolvedValue();
    expect(container.querySelectorAll('button')).toHaveLength(2);
    button('github_sponsors').click();
    button('buy_me_a_coffee').click();
    await vi.waitFor(() => expect(openPage).toHaveBeenCalledTimes(2));
    expect(openPage.mock.calls).toEqual([['github_sponsors'], ['buy_me_a_coffee']]);
    expect(container.querySelector('[data-testid="donate-failed"]')).toBeNull();
  });

  it('shows the address when no browser opens, and drops it once one does', async () => {
    const logged = vi.spyOn(console, 'error').mockImplementation(() => {});
    openPage.mockRejectedValueOnce({ code: 'BROWSER_FAILED' });
    button('buy_me_a_coffee').click();
    await vi.waitFor(() =>
      expect(container.querySelector('[data-testid="donate-failed"]')?.textContent).toContain(
        'https://buymeacoffee.com/insigmo',
      ),
    );
    openPage.mockResolvedValueOnce();
    button('buy_me_a_coffee').click();
    await vi.waitFor(() => expect(container.querySelector('[data-testid="donate-failed"]')).toBeNull());
    logged.mockRestore();
  });

  it('has every label in every locale', () => {
    for (const locale of SUPPORTED_LOCALES) {
      for (const key of ['donate.heading', 'donate.note', 'donate.action'] as const) {
        expect(t(locale, key).length, `${locale} ${key}`).toBeGreaterThan(0);
      }
      expect(t(locale, 'donate.openFailed', 'https://x.test')).toContain('https://x.test');
    }
  });
});
