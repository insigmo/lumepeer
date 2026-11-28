// apps/desktop/src/consent-dialog.test.ts
//
// What the host is asked when a guest came for a shell alone (ADR 0131):
// the dialog says so, and its one "yes" is the role that carries a shell —
// the host then grants that session the shell and nothing else.
import { render } from 'lit-html';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

import { consentDialog, FULL_CONTROL_GRANTS } from './consent-dialog';
import { SUPPORTED_LOCALES, t } from './i18n';
import type { SessionStatus } from './session-status';

const { invoke } = vi.hoisted(() => ({ invoke: vi.fn().mockResolvedValue(undefined) }));
vi.mock('@tauri-apps/api/core', () => ({ invoke }));

const REQUEST: SessionStatus = {
  peer_label: 'guest-ab12',
  state: 'pending',
  role: 'full_control',
  input: false,
  clipboard_read: false,
  clipboard_write: false,
  file_transfer: false,
  recording: false,
  display_mode: false,
  recording_active: false,
  record_request: false,
  secure_desktop: false,
  secure_desktop_input: false,
  secure_desktop_active: false,
  tunnel: false,
  terminal: false,
  terminal_active: false,
  terminal_only: false,
  chat_unread: false,
};

let container: HTMLElement;

beforeEach(() => {
  container = document.createElement('div');
  document.body.appendChild(container);
  invoke.mockClear();
});

afterEach(() => {
  container.remove();
});

function actions(): string[] {
  return Array.from(container.querySelectorAll('.consent-actions button')).map(
    (button) => button.className,
  );
}

describe('consent dialog', () => {
  it('points at the system dialog, with no buttons, when the service hosts this machine (pack 04)', () => {
    render(consentDialog({ ...REQUEST, device_name: 'Laptop' }, 'en', true), container);
    expect(actions()).toEqual([]);
    expect(container.querySelector('[role="dialog"]')).toBeNull();
    const line = container.querySelector('[data-testid="consent-elsewhere"]');
    expect(line?.textContent?.trim()).toBe(t('en', 'consent.answerInSystemWindow', 'Laptop'));

    render(consentDialog({ ...REQUEST, terminal_only: true }, 'en', true), container);
    expect(actions()).toEqual([]);
    expect(invoke).not.toHaveBeenCalled();
  });

  it('offers a screen request the view and full-control answers', () => {
    render(consentDialog(REQUEST, 'en'), container);

    expect(actions()).toEqual(['consent-action-deny', 'consent-action-view', 'consent-action-full']);
    expect(container.textContent).toContain(t('en', 'consent.request.body'));
  });

  it('lists what full control hands over inside the description, before the buttons', () => {
    render(consentDialog(REQUEST, 'en'), container);

    const dialog = container.querySelector('[role="dialog"]');
    const describedBy = dialog?.getAttribute('aria-describedby') ?? '';
    const description = describedBy ? container.querySelector(`#${describedBy}`) : null;
    expect(description).not.toBeNull();
    const items = Array.from(description?.querySelectorAll('ul > li') ?? []).map((li) =>
      li.textContent?.trim(),
    );
    expect(items).toEqual(FULL_CONTROL_GRANTS.map((key) => t('en', key)));
    expect(items).toHaveLength(7);

    // Read before the buttons: the description comes first in the document.
    const buttons = container.querySelector('.consent-actions');
    expect(buttons).not.toBeNull();
    expect(
      (description?.compareDocumentPosition(buttons as Node) ?? 0) & Node.DOCUMENT_POSITION_FOLLOWING,
    ).toBeTruthy();
    // Text only: the buttons are the same three, and nothing in the list is
    // a switch.
    expect(description?.querySelectorAll('button, input')).toHaveLength(0);
  });

  it('promises no per-permission switches and no port forwarding, in any language', () => {
    expect(t('en', 'consent.request.body')).not.toMatch(/separately|one by one/i);
    for (const locale of SUPPORTED_LOCALES) {
      render(consentDialog(REQUEST, locale), container);
      const items = container.querySelectorAll('.consent-grants > li');
      expect(items).toHaveLength(FULL_CONTROL_GRANTS.length);
      for (const item of Array.from(items)) {
        expect(item.textContent?.trim()).not.toBe('');
      }
      expect(container.textContent).not.toMatch(/port forward|tunnel/i);
      if (locale !== 'en') {
        expect(t(locale, 'consent.request.body')).not.toBe(t('en', 'consent.request.body'));
        for (const key of FULL_CONTROL_GRANTS) {
          expect(t(locale, key), `${locale} ${key}`).not.toBe(t('en', key));
        }
      }
    }
  });

  it('says a terminal request is a shell and nothing else, and has one yes', () => {
    render(consentDialog({ ...REQUEST, terminal_only: true }, 'en'), container);

    expect(actions()).toEqual(['consent-action-deny', 'consent-action-terminal']);
    expect(container.textContent).toContain('terminal only');
    expect(container.textContent).not.toContain(t('en', 'consent.request.body'));
    expect(container.querySelector('.consent-grants')).toBeNull();
  });

  it('lets a terminal request in with the role that carries a shell', async () => {
    render(consentDialog({ ...REQUEST, terminal_only: true }, 'en'), container);

    container.querySelector<HTMLButtonElement>('.consent-action-terminal')?.click();
    await vi.waitFor(() => {
      expect(invoke).toHaveBeenCalledWith('session_grant', {
        args: { peer: 'guest-ab12', role: 'full_control' },
      });
    });
  });
});
