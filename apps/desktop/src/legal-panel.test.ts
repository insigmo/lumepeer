// The legal texts in About (ADR 0175).
//
// What these tests pin down: About lists the agreement, the privacy policy and
// the third-party notices; each opens in a reader fetched from the build's
// own /legal/ folder in the reader's language (Russian for ru, English for
// everything else); the markdown is rendered as text, never as markup; a
// build without the rendered texts says so instead of showing an empty box;
// and the copyright line comes from the build's meta.json.
import { render } from 'lit-html';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

import { SUPPORTED_LOCALES, t, type Locale } from './i18n';
import { legalPanel, legalPath, renderLegalMarkdown, resetLegalPanel } from './legal-panel';

const fetchMock = vi.fn<(input: string) => Promise<Response>>();
let container: HTMLElement;

function respond(files: Record<string, string>): void {
  fetchMock.mockImplementation(async (path: string) =>
    path in files ? new Response(files[path], { status: 200 }) : new Response('not found', { status: 404 }),
  );
}

async function draw(locale: Locale): Promise<void> {
  const redraw = (): void => {
    render(legalPanel(locale, redraw), container);
  };
  redraw();
  // Let every fetch and its redraw land.
  for (let i = 0; i < 5; i += 1) {
    await Promise.resolve();
    await new Promise((resolve) => setTimeout(resolve, 0));
  }
}

function click(testId: string): void {
  const button = container.querySelector<HTMLButtonElement>(`[data-testid="${testId}"]`);
  expect(button, testId).not.toBeNull();
  button?.click();
}

beforeEach(() => {
  resetLegalPanel();
  fetchMock.mockReset();
  vi.stubGlobal('fetch', fetchMock);
  container = document.createElement('div');
  document.body.appendChild(container);
});

afterEach(() => {
  container.remove();
  vi.unstubAllGlobals();
});

describe('legal panel', () => {
  it('lists the three documents and the copyright line', async () => {
    respond({ '/legal/meta.json': JSON.stringify({ holder: 'Example Holder', first_year: '2026' }) });
    await draw('en');
    for (const doc of ['eula', 'privacy', 'notices']) {
      expect(container.querySelector(`[data-testid="legal-open-${doc}"]`)).not.toBeNull();
    }
    expect(container.querySelector('[data-testid="legal-copyright"]')?.textContent?.trim()).toBe(
      '© 2026 Example Holder. All rights reserved.',
    );
  });

  it('reads the Russian text in Russian and the English one everywhere else', () => {
    expect(legalPath('eula', 'ru')).toBe('/legal/eula.ru.md');
    expect(legalPath('privacy', 'de')).toBe('/legal/privacy.en.md');
    expect(legalPath('notices', 'ru')).toBe('/legal/third-party-notices.txt');
  });

  it('opens a document, renders it and goes back', async () => {
    respond({ '/legal/eula.ru.md': '# Соглашение\n\nТекст **важный**.\n\n- один\n- два' });
    await draw('ru');
    click('legal-open-eula');
    await draw('ru');
    const reader = container.querySelector('[data-testid="legal-reader"]');
    expect(reader?.querySelector('h4')?.textContent).toBe('Соглашение');
    expect(reader?.querySelector('strong')?.textContent).toBe('важный');
    expect(reader?.querySelectorAll('li')).toHaveLength(2);
    expect(reader?.getAttribute('lang')).toBe('ru');
    expect(fetchMock).toHaveBeenCalledWith('/legal/eula.ru.md');
    click('legal-back');
    await draw('ru');
    expect(container.querySelector('[data-testid="legal-reader"]')).toBeNull();
  });

  it('says a document is missing from a build that did not render it', async () => {
    respond({});
    await draw('en');
    click('legal-open-privacy');
    await draw('en');
    expect(container.querySelector('[data-testid="legal-missing"]')?.textContent?.trim()).toBe(
      t('en', 'legal.unavailable'),
    );
  });

  it('treats a dev server answering with its index page as missing', async () => {
    fetchMock.mockResolvedValue(new Response('<!doctype html><html></html>', { status: 200 }));
    await draw('en');
    click('legal-open-notices');
    await draw('en');
    expect(container.querySelector('[data-testid="legal-missing"]')).not.toBeNull();
  });

  it('never turns the text into markup', () => {
    const target = document.createElement('div');
    render(renderLegalMarkdown('<img src=x onerror=alert(1)> **<b>x</b>**'), target);
    expect(target.querySelector('img')).toBeNull();
    expect(target.querySelector('b')).toBeNull();
    expect(target.textContent).toContain('<img src=x onerror=alert(1)>');
  });

  it('has every label in every locale', () => {
    for (const locale of SUPPORTED_LOCALES) {
      for (const key of ['legal.heading', 'legal.eula', 'legal.privacy', 'legal.notices', 'legal.read', 'legal.back'] as const) {
        expect(t(locale, key).length, `${locale} ${key}`).toBeGreaterThan(0);
      }
      expect(t(locale, 'legal.copyright', '2026 X')).toContain('2026 X');
    }
  });
});
