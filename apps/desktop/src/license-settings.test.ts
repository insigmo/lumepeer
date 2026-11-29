// The license panel (ADR 0163, ADR 0173).
//
// What these tests pin down: no license reads as the free plan rather than a
// problem, a key is only offered where this build can activate one, a refused
// key — a full license included — says why in words, a held license can be
// given back, says until when it runs and, offline, until when it still works,
// an ended one says so, and each warning before the end is a banner that goes
// once dismissed.
import { html, render } from 'lit-html';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

import { t } from './i18n';
import {
  licenseBanner,
  licenseDate,
  licenseSettings,
  onLicenseStateChange,
  refreshLicenseStatus,
  resetLicenseSettings,
  type LicenseCommands,
  type LicenseStatus,
} from './license-settings';

const free: LicenseStatus = {
  plan: 'free',
  licensed: false,
  seconds_left: null,
  offline: false,
  offline_until: null,
  license_expires_at: null,
  expiry_warning_days: null,
  ended_at: null,
  reason: null,
  activation_available: true,
};
const END = 1_830_000_000;
const pro: LicenseStatus = {
  ...free,
  plan: 'pro',
  licensed: true,
  seconds_left: 80_000,
  license_expires_at: END,
};

let container: HTMLElement;
let commands: LicenseCommands;

function mount(): void {
  const paint = (): void => {
    render(html`${licenseSettings('en', commands)}`, container);
  };
  onLicenseStateChange(paint);
  paint();
}

async function settle(): Promise<void> {
  for (let i = 0; i < 10; i += 1) {
    await Promise.resolve();
  }
}

function byTestId(id: string): HTMLElement | null {
  return container.querySelector(`[data-testid="${id}"]`);
}

function submitKey(key: string): void {
  const field = container.querySelector<HTMLInputElement>('#license-key');
  if (!field) {
    throw new Error('no license key field');
  }
  field.value = key;
  container.querySelector('form')?.dispatchEvent(new SubmitEvent('submit', { cancelable: true }));
}

beforeEach(() => {
  resetLicenseSettings();
  localStorage.clear();
  container = document.createElement('div');
  document.body.appendChild(container);
  commands = {
    status: vi.fn().mockResolvedValue(free),
    activate: vi.fn().mockResolvedValue(pro),
    deactivate: vi.fn().mockResolvedValue(free),
  };
});

afterEach(() => {
  container.remove();
});

describe('license panel', () => {
  it('shows the free plan and offers a key field', async () => {
    mount();
    await settle();
    expect(byTestId('license-plan')?.textContent).toBe(t('en', 'license.plan', t('en', 'license.plan.free')));
    expect(byTestId('license-activate')).not.toBeNull();
    expect(byTestId('license-deactivate')).toBeNull();
  });

  it('offers no key field where this build cannot activate', async () => {
    commands.status = vi.fn().mockResolvedValue({ ...free, activation_available: false });
    mount();
    await settle();
    expect(byTestId('license-activate')).toBeNull();
    expect(container.textContent).toContain(t('en', 'license.unavailable'));
  });

  it('activates a key and switches to the paid plan', async () => {
    mount();
    await settle();
    submitKey('  acct-key  ');
    await settle();
    expect(commands.activate).toHaveBeenCalledWith('acct-key');
    expect(byTestId('license-plan')?.textContent).toBe(t('en', 'license.plan', t('en', 'license.plan.pro')));
    expect(byTestId('license-deactivate')).not.toBeNull();
  });

  it('says in words why a key was refused', async () => {
    commands.activate = vi.fn().mockRejectedValue({ code: 'LICENSE_REJECTED', message: 'no' });
    mount();
    await settle();
    submitKey('bad');
    await settle();
    expect(byTestId('license-error')?.textContent).toBe(t('en', 'license.error.rejected'));
    expect(byTestId('license-plan')?.textContent).toBe(t('en', 'license.plan', t('en', 'license.plan.free')));
  });

  it('gives a held license back', async () => {
    commands.status = vi.fn().mockResolvedValue(pro);
    mount();
    await settle();
    byTestId('license-deactivate')?.click();
    await settle();
    expect(commands.deactivate).toHaveBeenCalled();
    expect(byTestId('license-activate')).not.toBeNull();
  });

  it('explains a lapsed license instead of showing the server text', async () => {
    commands.status = vi.fn().mockResolvedValue({ ...free, reason: 'seat displaced' });
    mount();
    await settle();
    expect(byTestId('license-lapsed')?.textContent).toBe(t('en', 'license.lapsed'));
    expect(container.textContent).not.toContain('seat displaced');
  });

  it('says until when a held license runs', async () => {
    commands.status = vi.fn().mockResolvedValue(pro);
    mount();
    await settle();
    expect(byTestId('license-until')?.textContent).toBe(t('en', 'license.until', licenseDate('en', END)));
  });

  it('says until when an offline license still works', async () => {
    const until = END - 1_000_000;
    commands.status = vi.fn().mockResolvedValue({ ...pro, offline: true, offline_until: until });
    mount();
    await settle();
    expect(byTestId('license-offline')?.textContent).toBe(t('en', 'license.offline', licenseDate('en', until)));
    expect(byTestId('license-until')).toBeNull();
  });

  it('says the license ended rather than that it lapsed', async () => {
    commands.status = vi.fn().mockResolvedValue({ ...free, ended_at: END, reason: 'no license' });
    mount();
    await settle();
    expect(byTestId('license-ended')?.textContent).toBe(t('en', 'license.ended', licenseDate('en', END)));
    expect(byTestId('license-lapsed')).toBeNull();
  });

  it('explains a full license in words', async () => {
    commands.activate = vi.fn().mockRejectedValue({ code: 'LICENSE_DEVICE_LIMIT', message: 'full' });
    mount();
    await settle();
    submitKey('key');
    await settle();
    expect(byTestId('license-error')?.textContent).toBe(t('en', 'license.error.deviceLimit'));
  });
});

describe('license expiry banner', () => {
  function paintBanner(): void {
    render(html`${licenseBanner('en')}`, container);
  }

  it('shows a due warning until it is dismissed, and the next one again', async () => {
    commands.status = vi.fn().mockResolvedValue({ ...pro, expiry_warning_days: 30 });
    onLicenseStateChange(paintBanner);
    refreshLicenseStatus(commands, 1_000_000);
    await settle();
    expect(byTestId('license-expiring')?.textContent).toContain(
      t('en', 'license.expiring', licenseDate('en', END)),
    );
    byTestId('license-expiring-dismiss')?.click();
    expect(byTestId('license-expiring')).toBeNull();

    // The same warning read again stays dismissed; the next one shows.
    refreshLicenseStatus(commands, 1_100_000);
    await settle();
    expect(byTestId('license-expiring')).toBeNull();
    commands.status = vi.fn().mockResolvedValue({ ...pro, expiry_warning_days: 5 });
    refreshLicenseStatus(commands, 1_200_000);
    await settle();
    expect(byTestId('license-expiring')).not.toBeNull();
  });

  it('shows nothing with no warning due, and reads at most once a minute', async () => {
    commands.status = vi.fn().mockResolvedValue(pro);
    onLicenseStateChange(paintBanner);
    refreshLicenseStatus(commands, 1_000_000);
    refreshLicenseStatus(commands, 1_030_000);
    await settle();
    paintBanner();
    expect(byTestId('license-expiring')).toBeNull();
    expect(commands.status).toHaveBeenCalledTimes(1);
  });
});
