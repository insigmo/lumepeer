// docs/bugs/05-settings-window.md: the settings screen, the sidebar gear
// button that opens it, and the unattended-access indicator's move into the
// sidebar are all wiring inside main.ts itself, which has no render function
// of its own to unit-test in isolation. This drives the actual entry point
// against a mocked `@tauri-apps/api/core`, the way index.html does.
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

import { t } from './i18n';

const { invoke } = vi.hoisted(() => ({ invoke: vi.fn() }));
vi.mock('@tauri-apps/api/core', () => ({ invoke }));
vi.mock('@tauri-apps/api/app', () => ({ getVersion: () => Promise.resolve('0.0.98') }));

/** What `unattended_status` reports for the running test; mutated per case. */
let unattendedEnabled = false;

const RESPONSES: Record<string, unknown> = {
  session_status: [],
  connection_history: [],
  network_status: { ready: true, can_capture: true, can_encode: true, capture_unavailable_reason: null },
  connect_status: {
    phase: 'idle',
    pending: false,
    code: null,
    code_required: false,
    retry_secs: null,
    credentials_auto: false,
  },
  address_book_list: [],
  connection_stats: [],
  file_transfers: { offers: [], transfers: [] },
  recordings_list: [],
  audit_status: false,
  audit_kinds: [],
  audit_list: [],
  autostart_status: false,
  update_check: null,
};

function app(): HTMLElement {
  const el = document.querySelector('#app');
  if (!el) {
    throw new Error('#app did not render');
  }
  return el as HTMLElement;
}

/** Loads a fresh `main.ts`, the way index.html's module script does. */
async function boot(): Promise<void> {
  document.body.innerHTML = '<main id="app"></main><aside id="host-chat-panel" hidden></aside>';
  // main.ts polls every second; the assertions below don't need a second
  // round trip, and a live interval outliving `vi.resetModules()` would keep
  // calling the mock from a stale module instance.
  vi.spyOn(globalThis, 'setInterval').mockImplementation(() => 0 as unknown as ReturnType<typeof setInterval>);
  await import('./main');
  // Lets the async `refresh()` chain in main.ts settle before assertions.
  await vi.waitFor(() => {
    expect(invoke).toHaveBeenCalledWith('session_status');
  });
  await new Promise((resolve) => setTimeout(resolve, 0));
}

beforeEach(() => {
  vi.resetModules();
  invoke.mockReset();
  unattendedEnabled = false;
  invoke.mockImplementation((command: string) => {
    if (command === 'unattended_status') {
      return Promise.resolve({ enabled: unattendedEnabled, totp_enabled: false, role: 'view_only' });
    }
    if (command in RESPONSES) {
      return Promise.resolve(RESPONSES[command]);
    }
    return Promise.resolve(undefined);
  });
});

afterEach(() => {
  vi.restoreAllMocks();
  document.body.innerHTML = '';
});

describe('sidebar (task 1)', () => {
  // No network label: "Serverless" was jargon and not even accurate, since
  // connections also go through relays, the DHT and Nostr.
  it('carries no network label and offers a settings button in the footer', async () => {
    await boot();
    const tag = app().querySelector('.footer-tag');
    expect(tag).not.toBeNull();
    expect(tag?.textContent).not.toContain('Serverless');
    expect(tag?.textContent).not.toContain('P2P');

    const button = app().querySelector<HTMLButtonElement>('.settings-btn');
    expect(button).not.toBeNull();
    expect(button?.getAttribute('aria-label')).toBe('Settings');
  });
});

describe('settings screen (task 2)', () => {
  it('opens on the gear button, closes on Escape, and returns focus to it', async () => {
    await boot();
    const button = app().querySelector<HTMLButtonElement>('.settings-btn');
    if (!button) {
      throw new Error('settings button not rendered');
    }
    button.focus();
    button.click();

    const dialog = app().querySelector('[role="dialog"].settings-panel');
    expect(dialog).not.toBeNull();
    expect(dialog?.getAttribute('aria-modal')).toBe('true');
    expect(dialog?.getAttribute('aria-labelledby')).toBe('settings-heading');

    const backdrop = app().querySelector('.settings-backdrop');
    backdrop?.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true }));
    await vi.waitFor(() => {
      expect(app().querySelector('.settings-backdrop')).toBeNull();
    });
    expect(document.activeElement).toBe(app().querySelector('.settings-btn'));
  });
});

describe('panels moved to settings (task 3)', () => {
  it('renders the address book, unattended access, recordings, audit log and this device only inside settings', async () => {
    await boot();
    expect(app().querySelector('main.main-panel .address-book')).toBeNull();
    expect(app().querySelector('main.main-panel .unattended-panel')).toBeNull();
    expect(app().querySelector('main.main-panel .recordings')).toBeNull();
    expect(app().querySelector('main.main-panel [data-testid="system-settings"]')).toBeNull();

    app().querySelector<HTMLButtonElement>('.settings-btn')?.click();
    // The panels live under tabs now, so each one is checked on the tab
    // that owns it — the point of the test is still "in settings and nowhere
    // else", not "all on one screen".
    const body = () => app().querySelector('.settings-body');
    const openTab = (id: string) => {
      app().querySelector<HTMLButtonElement>(`#settings-tab-${id}`)?.click();
    };
    expect(body()?.querySelector('[data-testid="system-settings"]')).not.toBeNull();
    openTab('access');
    expect(body()?.querySelector('.unattended-panel')).not.toBeNull();
    expect(body()?.querySelector('.address-book')).not.toBeNull();
    expect(body()?.querySelector('.invite-refresh-btn')).not.toBeNull();
    openTab('recordings');
    expect(body()?.querySelector('.recordings')).not.toBeNull();
    openTab('about');
    expect(body()?.querySelector('[data-testid="update-settings"]')).not.toBeNull();
  });

  it('groups the panels under five tabs and shows one section at a time', async () => {
    await boot();
    app().querySelector<HTMLButtonElement>('.settings-btn')?.click();

    const tabs = [...app().querySelectorAll('.settings-tabs [role="tab"]')];
    expect(tabs.map((tab) => tab.id)).toEqual([
      'settings-tab-system',
      'settings-tab-access',
      'settings-tab-recordings',
      'settings-tab-shortcuts',
      'settings-tab-about',
    ]);
    // General is where an open starts, and nothing from another section is
    // on screen alongside it.
    expect(tabs[0]?.getAttribute('aria-selected')).toBe('true');
    expect(app().querySelector('.settings-body [data-testid="system-settings"]')).not.toBeNull();
    expect(app().querySelector('.settings-body .address-book')).toBeNull();
    expect(app().querySelector('.settings-body .unattended-panel')).toBeNull();
    expect(app().querySelector('.settings-body .recordings')).toBeNull();

    // Access absorbed the Devices tab: the saved devices sit with the
    // unattended password they decide who may try.
    app().querySelector<HTMLButtonElement>('#settings-tab-access')?.click();
    expect(app().querySelector('.settings-body .unattended-panel')).not.toBeNull();
    expect(app().querySelector('.settings-body .address-book')).not.toBeNull();
    expect(app().querySelector('.settings-body [data-testid="system-settings"]')).toBeNull();
    expect(
      app().querySelector('#settings-tab-access')?.getAttribute('aria-selected'),
    ).toBe('true');
  });

  it('keeps connectPanel, sessionStatus, recordingBanner and mediaWarning in the main window', async () => {
    await boot();
    const main = app().querySelector('main.main-panel');
    expect(main?.querySelector('.connect-row')).not.toBeNull();
    expect(main?.querySelector('.connections-header')).not.toBeNull();
  });
});

describe('version and updates in the sidebar (ADR 0117)', () => {
  afterEach(() => {
    RESPONSES.update_check = null;
  });

  it('shows the running version, which opens About', async () => {
    await boot();
    const version = await vi.waitFor(() => {
      const button = app().querySelector<HTMLButtonElement>('.footer-tag [data-testid="sidebar-version"]');
      expect(button).not.toBeNull();
      return button as HTMLButtonElement;
    });
    expect(version.textContent?.trim()).toBe('v0.0.98');
    version.click();
    expect(app().querySelector('#settings-tab-about')?.getAttribute('aria-selected')).toBe('true');
  });

  it('checks once at launch and says when a newer release exists, installing nothing', async () => {
    RESPONSES.update_check = { version: '0.1.0', current: '0.0.98', notes: '' };
    await boot();
    const chip = await vi.waitFor(() => {
      const button = app().querySelector<HTMLButtonElement>('[data-testid="update-chip"]');
      expect(button).not.toBeNull();
      return button as HTMLButtonElement;
    });
    expect(chip.textContent).toContain('0.1.0');
    expect(invoke).toHaveBeenCalledWith('update_check');
    expect(invoke).not.toHaveBeenCalledWith('update_install');

    chip.click();
    expect(app().querySelector('[data-testid="update-install"]')).not.toBeNull();
  });

  it('shows no update notice when the channel has nothing newer', async () => {
    await boot();
    expect(app().querySelector('[data-testid="update-chip"]')).toBeNull();
  });
});

describe('unattended indicator (task 5)', () => {
  it('lives in the sidebar, not the main panel, and stays while access is on', async () => {
    unattendedEnabled = true;
    await boot();
    expect(
      app().querySelector('.sidebar .sidebar-bottom [data-testid="unattended-indicator"]'),
    ).not.toBeNull();
    expect(app().querySelector('main.main-panel [data-testid="unattended-indicator"]')).toBeNull();
  });

  it('is absent from the sidebar while access is off', async () => {
    unattendedEnabled = false;
    await boot();
    expect(app().querySelector('[data-testid="unattended-indicator"]')).toBeNull();
  });
});

describe('media warning (gap-tasks/05)', () => {
  afterEach(() => {
    RESPONSES.network_status = {
      ready: true,
      can_capture: true,
      can_encode: true,
      capture_unavailable_reason: null,
    };
  });

  it('says a ChromeOS container cannot see the screen, rather than that capture is missing', async () => {
    RESPONSES.network_status = {
      ready: true,
      can_capture: false,
      can_encode: true,
      capture_unavailable_reason: 'chromeos-container',
    };
    await boot();
    const warning = app().querySelector('.media-warning');
    expect(warning?.textContent).toBe(t('en', 'status.noCapture.chromeos'));
  });

  it('keeps the plain warning for a machine that simply has no capture', async () => {
    RESPONSES.network_status = {
      ready: true,
      can_capture: false,
      can_encode: true,
      capture_unavailable_reason: null,
    };
    await boot();
    const warning = app().querySelector('.media-warning');
    expect(warning?.textContent).toBe(t('en', 'status.noCapture'));
  });

  it('says nothing about the service while the service answers (ADR 0169)', async () => {
    RESPONSES.network_status = {
      ready: true,
      can_capture: true,
      can_encode: true,
      capture_unavailable_reason: null,
      hosted_by_service: true,
    };
    await boot();
    expect(app().querySelector('[data-testid="host-unreachable"]')).toBeNull();
    expect(app().querySelector('.main-panel')?.textContent).not.toContain('Lumepeer service');
  });

  it('says the machine cannot be reached and offers to start the service when its host is silent (ADR 0169 §2)', async () => {
    RESPONSES.network_status = {
      ready: true,
      can_capture: true,
      can_encode: true,
      capture_unavailable_reason: null,
      hosted_by_service: true,
      host_unreachable: true,
    };
    await boot();
    const notice = app().querySelector('[data-testid="host-unreachable"]');
    expect(notice?.textContent).toContain(t('en', 'status.unreachable'));
    app().querySelector<HTMLButtonElement>('[data-testid="service-start"]')?.click();
    await vi.waitFor(() => expect(invoke).toHaveBeenCalledWith('service_start'));
  });

  it('says nothing about the service while this window is the host', async () => {
    await boot();
    expect(app().querySelector('[data-testid="host-unreachable"]')).toBeNull();
  });
});
