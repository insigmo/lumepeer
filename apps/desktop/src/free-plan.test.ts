// The free plan's day (ADR 0172).
//
// What these tests pin down: the license panel says how much is left today,
// a session about to end says so and whose day it is, a used-up day or a
// session the other side's day ended says when it works again and that a
// license lifts the limit, and the connect form explains both refusals.
import { html, render } from 'lit-html';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

const { invoke } = vi.hoisted(() => ({ invoke: vi.fn() }));
vi.mock('@tauri-apps/api/core', () => ({ invoke }));

import {
  freeDuration,
  freeLimitBanner,
  freePlanBanner,
  freeTimeLeft,
  setFreePlanStatus,
  type FreePlanStatus,
} from './free-plan';
import { SUPPORTED_LOCALES, t } from './i18n';
import { licenseSettings, resetLicenseSettings, type LicenseCommands } from './license-settings';
import { sessionStatus, type SessionStatus } from './session-status';

const FREE: FreePlanStatus = { limited: true, seconds_left: 7_200, peer_ended: false, warning: null };

let container: HTMLElement;

beforeEach(() => {
  invoke.mockReset();
  invoke.mockResolvedValue(undefined);
  container = document.createElement('div');
  document.body.appendChild(container);
});

afterEach(() => {
  container.remove();
  setFreePlanStatus(null);
});

function byTestId(id: string): HTMLElement | null {
  return container.querySelector(`[data-testid="${id}"]`);
}

describe('free plan', () => {
  it('writes what is left in hours and minutes, never "0 min" while time is left', () => {
    expect(freeDuration('en', 7_200)).toBe('2 h');
    expect(freeDuration('en', 5_100)).toBe('1 h 25 min');
    expect(freeDuration('en', 2_400)).toBe('40 min');
    expect(freeDuration('en', 30)).toBe('1 min');
  });

  it('says how much is left today on the free plan only', () => {
    render(html`${freeTimeLeft('en', { ...FREE, seconds_left: 5_100 })}`, container);
    expect(byTestId('free-plan-left')?.textContent).toBe('Free: 1 h 25 min left today');
    render(html`${freeTimeLeft('en', { ...FREE, limited: false })}`, container);
    expect(byTestId('free-plan-left')).toBeNull();
  });

  it('puts the line in the license panel', async () => {
    resetLicenseSettings();
    setFreePlanStatus({ ...FREE, seconds_left: 3_600 });
    const commands: LicenseCommands = {
      status: vi.fn().mockResolvedValue({
        plan: 'free',
        licensed: false,
        seconds_left: null,
        offline: false,
        offline_until: null,
        license_expires_at: null,
        expiry_warning_days: null,
        ended_at: null,
        reason: null,
        activation_available: false,
      }),
      activate: vi.fn(),
      deactivate: vi.fn(),
    };
    render(html`${licenseSettings('en', commands)}`, container);
    expect(byTestId('free-plan-left')?.textContent).toBe('Free: 1 h left today');
  });

  it('says a used-up day comes back tomorrow and that a license lifts it', () => {
    render(html`${freePlanBanner('en', { ...FREE, seconds_left: 0 })}`, container);
    const text = byTestId('free-plan-exhausted')?.textContent ?? '';
    expect(text).toContain('tomorrow');
    expect(text).toContain('license');
  });

  it('says a session ended because the other side ran out of time', () => {
    render(html`${freePlanBanner('en', { ...FREE, peer_ended: true })}`, container);
    expect(byTestId('free-plan-peer-ended')?.textContent).toContain('other device');
    render(html`${freePlanBanner('en', FREE)}`, container);
    expect(container.textContent?.trim()).toBe('');
  });

  it('warns in the view window whose day ends the session', () => {
    render(html`${freeLimitBanner('en', { seconds_left: 290, own: true })}`, container);
    expect(byTestId('view-free-limit')?.textContent).toContain('ends in 5 min');
    expect(byTestId('view-free-limit')?.textContent).toContain('license');
    render(html`${freeLimitBanner('en', { seconds_left: 60, own: false })}`, container);
    expect(byTestId('view-free-limit')?.textContent).toContain('other device');
    render(html`${freeLimitBanner('en', null)}`, container);
    expect(byTestId('view-free-limit')).toBeNull();
  });

  it('warns on the host session row', () => {
    const row: SessionStatus = {
      peer_label: 'guest-ab12',
      role: 'view_only',
      input: false,
      state: 'active',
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
      free_limit: { seconds_left: 240, own: true },
    };
    render(sessionStatus([row], 'en', () => {}), container);
    expect(byTestId('free-limit-note')?.textContent).toContain('ends in 4 min');
    render(sessionStatus([{ ...row, free_limit: null }], 'en', () => {}), container);
    expect(byTestId('free-limit-note')).toBeNull();
  });

  it('has every string in every language, with the number in it', () => {
    for (const locale of SUPPORTED_LOCALES) {
      expect(t(locale, 'freePlan.left', 'X')).toContain('X');
      expect(t(locale, 'freePlan.warning.own', '7')).toContain('7');
      expect(t(locale, 'freePlan.warning.peer', '7')).toContain('7');
      expect(freeDuration(locale, 5_100)).toMatch(/1.*25/);
      if (locale !== 'en') {
        expect(t(locale, 'freePlan.exhausted')).not.toBe(t('en', 'freePlan.exhausted'));
        expect(t(locale, 'invite.freeLimitHost')).not.toBe(t('en', 'invite.freeLimitHost'));
      }
    }
  });
});

describe('connect form', () => {
  async function load(): Promise<typeof import('./invite-view')> {
    vi.resetModules();
    return import('./invite-view');
  }

  it('explains a dial this device refused and one the host turned away', async () => {
    const view = await load();
    view.setConnectPhase('dialing', null);
    view.setConnectPhase('failed', 'FREE_LIMIT');
    render(view.connectPanel('en'), container);
    expect(container.querySelector('.connect-error')?.textContent).toContain(
      t('en', 'invite.freeLimit'),
    );
    view.setConnectPhase('dialing', null);
    view.setConnectPhase('failed', 'FREE_LIMIT_HOST');
    render(view.connectPanel('en'), container);
    expect(container.querySelector('.connect-error')?.textContent).toContain(
      t('en', 'invite.freeLimitHost'),
    );
  });
});
