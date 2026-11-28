// Host-side address book and the trust switch (§8; ADR 0034, ADR 0120).
//
// The tests that matter here are the ones about trust: it is the only control
// on this screen that widens what a remote machine may do, so it must never
// move on one click, must never move as a side effect of anything but the host
// saving the device (ADR 0120), and must show only what the core last
// reported.
import { render } from 'lit-html';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

import { addressBook, resetAddressBookPanel, saveDeviceButton, type AddressBookEntry } from './address-book';
import { SUPPORTED_LOCALES, t } from './i18n';

const invoke = vi.fn();

vi.mock('@tauri-apps/api/core', () => ({
  invoke: (...args: unknown[]) => invoke(...args),
}));

const office: AddressBookEntry = {
  peer_label: 'guest-ab12',
  name: 'Office workstation',
  tags: ['work'],
  notes: 'upstairs',
  trusted: false,
  connected: false,
};

const home: AddressBookEntry = {
  peer_label: 'guest-cd34',
  name: 'Home laptop',
  tags: ['family'],
  notes: '',
  trusted: true,
  connected: true,
};

let container: HTMLElement;

beforeEach(() => {
  invoke.mockReset();
  invoke.mockResolvedValue(undefined);
  resetAddressBookPanel();
  container = document.createElement('div');
  document.body.appendChild(container);
});

afterEach(() => {
  container.remove();
});

function trustBoxes(): HTMLInputElement[] {
  return Array.from(container.querySelectorAll<HTMLInputElement>('.book-trust input'));
}

describe('address book', () => {
  it('says so when nothing is saved', () => {
    render(addressBook([], 'en'), container);
    expect(container.querySelector('.address-book-empty')?.textContent?.trim()).toBe(
      t('en', 'book.empty'),
    );
  });

  it('lists each device with its name and trust state', () => {
    render(addressBook([office, home], 'en'), container);

    const rows = container.querySelectorAll('[data-testid="book-row"]');
    expect(rows).toHaveLength(2);
    expect(rows[0]?.querySelector('.book-name')?.textContent).toBe('Office workstation');
    const states = container.querySelectorAll('[data-testid="book-trust-state"]');
    expect(states[0]?.textContent?.trim()).toBe(t('en', 'book.untrusted'));
    expect(states[1]?.textContent?.trim()).toBe(t('en', 'book.trusted'));
  });

  it('shows a device as trusted only because the core reported it', () => {
    render(addressBook([office, home], 'en'), container);
    const boxes = trustBoxes();
    expect(boxes[0]?.checked).toBe(false);
    expect(boxes[1]?.checked).toBe(true);
  });

  /// The confirmation is the point: trusting a device lets it start a session
  /// with nobody here, so a single click must not be enough to do it.
  it('trusting opens a confirmation and sends nothing until it is accepted', async () => {
    const onRefresh = vi.fn();
    render(addressBook([office], 'en', onRefresh), container);

    trustBoxes()[0]?.click();
    expect(invoke).not.toHaveBeenCalled();

    render(addressBook([office], 'en', onRefresh), container);
    const dialog = container.querySelector('.trust-confirm');
    expect(dialog).not.toBeNull();
    expect(dialog?.getAttribute('role')).toBe('alertdialog');
    expect(dialog?.querySelector('h4')?.textContent).toContain('Office workstation');

    container.querySelector<HTMLButtonElement>('.trust-accept')?.click();
    await vi.waitFor(() =>
      expect(invoke).toHaveBeenCalledWith('address_book_set_trusted', {
        args: { peer: 'guest-ab12', trusted: true },
      }),
    );
  });

  it('cancelling the confirmation leaves the device untrusted and sends nothing', () => {
    render(addressBook([office], 'en'), container);
    trustBoxes()[0]?.click();
    render(addressBook([office], 'en'), container);

    container.querySelector<HTMLButtonElement>('.trust-cancel')?.click();
    render(addressBook([office], 'en'), container);

    expect(container.querySelector('.trust-confirm')).toBeNull();
    expect(invoke).not.toHaveBeenCalled();
    expect(trustBoxes()[0]?.checked).toBe(false);
  });

  it('the checkbox does not stay on while the core has not agreed', () => {
    render(addressBook([office], 'en'), container);
    const box = trustBoxes()[0];
    box?.click();
    // The click ticked it; the handler puts it back, because "trusted" is the
    // core's statement to make and it has not made it.
    expect(box?.checked).toBe(false);
  });

  it('withdrawing trust asks first and goes straight through once confirmed', async () => {
    const confirm = vi.spyOn(globalThis, 'confirm').mockReturnValue(true);
    render(addressBook([home], 'en'), container);

    trustBoxes()[0]?.click();
    expect(confirm).toHaveBeenCalled();
    await vi.waitFor(() =>
      expect(invoke).toHaveBeenCalledWith('address_book_set_trusted', {
        args: { peer: 'guest-cd34', trusted: false },
      }),
    );
    confirm.mockRestore();
  });

  it('declining the withdrawal changes nothing', () => {
    const confirm = vi.spyOn(globalThis, 'confirm').mockReturnValue(false);
    render(addressBook([home], 'en'), container);

    trustBoxes()[0]?.click();
    expect(invoke).not.toHaveBeenCalled();
    confirm.mockRestore();
  });

  // Tags and notes stay in the stored entry but are off this screen until
  // there is a way to type them (release-readiness batch 05).
  it('shows neither tags, notes nor a tag filter', () => {
    render(addressBook([office, home], 'en'), container);

    expect(container.querySelector('select')).toBeNull();
    expect(container.textContent).not.toContain('family');
    expect(container.textContent).not.toContain('upstairs');
  });

  // The main window's `confirm` is tauri-plugin-dialog's async one.
  it('Cancel in the dialog plugin forgets nothing and keeps trust', async () => {
    const confirm = vi
      .spyOn(globalThis, 'confirm')
      .mockImplementation((() => Promise.resolve(false)) as unknown as typeof globalThis.confirm);
    render(addressBook([home], 'en'), container);

    container.querySelector<HTMLButtonElement>('.book-forget')?.click();
    trustBoxes()[0]?.click();
    await new Promise((resolve) => setTimeout(resolve, 0));
    expect(invoke).not.toHaveBeenCalled();
    confirm.mockRestore();
  });

  it('forgetting a device asks first', async () => {
    const confirm = vi.spyOn(globalThis, 'confirm').mockReturnValue(true);
    render(addressBook([office], 'en'), container);

    container.querySelector<HTMLButtonElement>('.book-forget')?.click();
    await vi.waitFor(() =>
      expect(invoke).toHaveBeenCalledWith('address_book_remove', { args: { peer: 'guest-ab12' } }),
    );
    confirm.mockRestore();
  });

  /// Free text from a human: `lit-html` escapes bindings, and nothing on this
  /// screen builds markup by hand. A device named with a tag must render as
  /// text, not as an element.
  it('renders a hostile device name as text', () => {
    render(
      addressBook([{ ...office, name: '<img src=x onerror=alert(1)>' }], 'en'),
      container,
    );
    expect(container.querySelector('img')).toBeNull();
    expect(container.querySelector('.book-name')?.textContent).toBe('<img src=x onerror=alert(1)>');
  });

  it('is labelled in both locales and keyboard reachable', () => {
    for (const locale of SUPPORTED_LOCALES) {
      const scoped = document.createElement('div');
      document.body.appendChild(scoped);
      try {
        render(addressBook([office, home], locale), scoped);
        expect(scoped.querySelector('#address-book-heading')?.textContent?.trim()).toBe(
          t(locale, 'book.heading'),
        );
        for (const control of scoped.querySelectorAll<HTMLElement>('button, input, select')) {
          expect(control.tabIndex).not.toBe(-1);
        }
        for (const box of scoped.querySelectorAll<HTMLInputElement>('.book-trust input')) {
          expect(box.getAttribute('aria-label')).toBeTruthy();
        }
      } finally {
        scoped.remove();
      }
    }
  });
});

describe('saving a device from a session', () => {
  it('saves it and then trusts it, through the same audited command the checkbox uses (ADR 0120)', async () => {
    const onRefresh = vi.fn();
    render(saveDeviceButton({ peer_label: 'guest-ab12' }, 'en', onRefresh), container);

    container.querySelector<HTMLButtonElement>('.book-save-btn')?.click();
    await vi.waitFor(() => expect(onRefresh).toHaveBeenCalled());
    expect(invoke.mock.calls).toEqual([
      ['address_book_upsert', { args: { peer: 'guest-ab12', name: 'guest-ab12', tags: [], notes: '' } }],
      ['address_book_set_trusted', { args: { peer: 'guest-ab12', trusted: true } }],
    ]);
  });

  it('does not trust a device whose save was refused', async () => {
    invoke.mockRejectedValueOnce(new Error('UNKNOWN_PEER'));
    const onRefresh = vi.fn();
    render(saveDeviceButton({ peer_label: 'guest-ab12' }, 'en', onRefresh), container);

    container.querySelector<HTMLButtonElement>('.book-save-btn')?.click();
    await vi.waitFor(() => expect(onRefresh).toHaveBeenCalled());
    expect(invoke).toHaveBeenCalledTimes(1);
    expect(invoke).not.toHaveBeenCalledWith('address_book_set_trusted', expect.anything());
  });

  /** The `args` of the one `address_book_upsert` a click sent. */
  async function savedArgs(button: ReturnType<typeof saveDeviceButton>): Promise<unknown> {
    render(button, container);
    container.querySelector<HTMLButtonElement>('.book-save-btn')?.click();
    await vi.waitFor(() => expect(invoke).toHaveBeenCalledWith('address_book_set_trusted', expect.anything()));
    return (invoke.mock.calls.find(([command]) => command === 'address_book_upsert')?.[1] as { args: unknown })
      .args;
  }

  it('names the device after its machine (ADR 0121)', async () => {
    expect(
      await savedArgs(saveDeviceButton({ peer_label: 'guest-ab12', device_name: 'Office PC' }, 'en')),
    ).toEqual({ peer: 'guest-ab12', name: 'Office PC', tags: [], notes: '' });
  });

  it('renames an entry still called by its label, keeping its tags and note', async () => {
    const unnamed = { ...office, name: 'guest-ab12' };
    expect(
      await savedArgs(
        saveDeviceButton({ peer_label: 'guest-ab12', device_name: 'Office PC' }, 'en', () => {}, unnamed),
      ),
    ).toEqual({ peer: 'guest-ab12', name: 'Office PC', tags: ['work'], notes: 'upstairs' });
  });

  it('never overwrites a name the host gave the device', async () => {
    expect(
      await savedArgs(
        saveDeviceButton({ peer_label: 'guest-ab12', device_name: 'Office PC' }, 'en', () => {}, office),
      ),
    ).toEqual({ peer: 'guest-ab12', name: 'Office workstation', tags: ['work'], notes: 'upstairs' });
  });
});
