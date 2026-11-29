// The license this install runs on (§12; ADR 0163, ADR 0173).
//
// No license is the free plan, not an error state: the panel says which plan
// is in force and until when, that it works offline until a date, or that it
// ended, and, where this build can reach a license server, takes the key a
// buyer was given. The main window's banner says the license is about to end,
// once for each of the core's warnings. Everything the server says is decided
// in the core; this only shows it and passes the key along.

import { html, nothing, type TemplateResult } from 'lit-html';

import { freePlanStatus, freeTimeLeft } from './free-plan';
import type { Locale, TranslationKey } from './i18n';
import { t } from './i18n';

/** What `license_status` reports. */
export interface LicenseStatus {
  plan: 'free' | 'trial' | 'pro' | 'team';
  licensed: boolean;
  seconds_left: number | null;
  offline: boolean;
  /** While offline and licensed: until when (Unix seconds) it still works. */
  offline_until: number | null;
  /** When the license ends (Unix seconds), while one is held. */
  license_expires_at: number | null;
  /** The warning due now, in days before the end: 30, 5 or 1. */
  expiry_warning_days: number | null;
  /** When the license that was here ended (Unix seconds). */
  ended_at: number | null;
  reason: string | null;
  activation_available: boolean;
}

/** How this panel reaches the core; injectable so tests need no Tauri. */
export interface LicenseCommands {
  status(): Promise<LicenseStatus>;
  activate(key: string): Promise<LicenseStatus>;
  deactivate(): Promise<LicenseStatus>;
}

export const tauriLicenseCommands: LicenseCommands = {
  async status() {
    const { invoke } = await import('@tauri-apps/api/core');
    return (await invoke('license_status')) as LicenseStatus;
  },
  async activate(key) {
    const { invoke } = await import('@tauri-apps/api/core');
    return (await invoke('license_activate', { args: { key } })) as LicenseStatus;
  },
  async deactivate() {
    const { invoke } = await import('@tauri-apps/api/core');
    return (await invoke('license_deactivate')) as LicenseStatus;
  },
};

const PLAN_NAMES: Record<LicenseStatus['plan'], TranslationKey> = {
  free: 'license.plan.free',
  trial: 'license.plan.trial',
  pro: 'license.plan.pro',
  team: 'license.plan.team',
};

/** The IPC error codes `license_activate` answers with, by message. */
const ERRORS: Record<string, TranslationKey> = {
  LICENSE_DEVICE_LIMIT: 'license.error.deviceLimit',
  LICENSE_REJECTED: 'license.error.rejected',
  LICENSE_UNREACHABLE: 'license.error.unreachable',
  LICENSE_INVALID: 'license.error.invalid',
};

interface State {
  status: LicenseStatus | null;
  requested: boolean;
  busy: boolean;
  error: TranslationKey | null;
}

const state: State = { status: null, requested: false, busy: false, error: null };

let onChange: (() => void) | undefined;

/** Lets main.ts re-render after an async change here. */
export function onLicenseStateChange(callback: () => void): void {
  onChange = callback;
}

/** Test seam: drops the panel's state between cases. */
export function resetLicenseSettings(): void {
  state.status = null;
  state.requested = false;
  state.busy = false;
  state.error = null;
  lastRefresh = 0;
}

/** How often the main window reads the license again, for its banner. */
const REFRESH_MS = 60_000;

let lastRefresh = 0;

/**
 * Reads the license again, at most once a minute: the core checks it five
 * times a day, and a warning it finds should reach the banner without the
 * settings being opened.
 */
export function refreshLicenseStatus(commands: LicenseCommands = tauriLicenseCommands, now = Date.now()): void {
  if (state.busy || now - lastRefresh < REFRESH_MS) {
    return;
  }
  lastRefresh = now;
  state.requested = true;
  void commands.status().then(
    (status) => {
      state.status = status;
      onChange?.();
    },
    (error: unknown) => {
      console.error('license status unavailable:', error);
    },
  );
}

/** A Unix time as a date in `locale`'s words. */
export function licenseDate(locale: Locale, unixSeconds: number): string {
  return new Intl.DateTimeFormat(locale, { dateStyle: 'long' }).format(new Date(unixSeconds * 1000));
}

/** Where a dismissed warning is remembered, so each is shown once. */
const DISMISSED_KEY = 'lumepeer.license.warningDismissed';

function warningId(status: LicenseStatus): string | null {
  return status.expiry_warning_days !== null && status.license_expires_at != null
    ? `${status.license_expires_at}:${status.expiry_warning_days}`
    : null;
}

function dismissedWarning(): string | null {
  try {
    return localStorage.getItem(DISMISSED_KEY);
  } catch {
    return null;
  }
}

/**
 * The main window's banner: the license ends soon (30, 5 and 1 days before,
 * each once — the core says which is due), until it is dismissed.
 */
export function licenseBanner(locale: Locale): TemplateResult | typeof nothing {
  const status = state.status;
  const id = status ? warningId(status) : null;
  if (!status?.licensed || id === null || status.license_expires_at === null || dismissedWarning() === id) {
    return nothing;
  }
  return html`<p class="free-plan-banner" role="status" aria-live="polite" data-testid="license-expiring">
    ${t(locale, 'license.expiring', licenseDate(locale, status.license_expires_at))}
    <button
      type="button"
      class="btn btn-link"
      data-testid="license-expiring-dismiss"
      @click=${() => {
        try {
          localStorage.setItem(DISMISSED_KEY, id);
        } catch {
          // Nowhere to remember it: it shows again until the next warning.
        }
        onChange?.();
      }}
    >
      ${t(locale, 'license.expiring.dismiss')}
    </button>
  </p>`;
}

function load(commands: LicenseCommands): void {
  if (state.requested) {
    return;
  }
  state.requested = true;
  void commands.status().then(
    (status) => {
      state.status = status;
      onChange?.();
    },
    (error: unknown) => {
      console.error('license status unavailable:', error);
    },
  );
}

function errorKey(error: unknown): TranslationKey {
  const code = (error as { code?: unknown } | null)?.code;
  return (typeof code === 'string' && ERRORS[code]) || 'license.error.failed';
}

async function run(action: () => Promise<LicenseStatus>, after?: () => void): Promise<void> {
  state.busy = true;
  state.error = null;
  onChange?.();
  try {
    state.status = await action();
    after?.();
  } catch (error: unknown) {
    state.error = errorKey(error);
  } finally {
    state.busy = false;
    onChange?.();
  }
}

/** The license panel of the About section. */
export function licenseSettings(
  locale: Locale,
  commands: LicenseCommands = tauriLicenseCommands,
): TemplateResult {
  load(commands);
  const status = state.status;
  const plan = t(locale, 'license.plan', t(locale, PLAN_NAMES[status?.plan ?? 'free']));

  return html`
    <section class="settings-group" data-testid="license-settings" aria-labelledby="license-heading">
      <h3 id="license-heading">${t(locale, 'license.heading')}</h3>
      <div class="setting-row">
        <span class="setting-text">
          <span class="setting-label" data-testid="license-plan">${plan}</span>
          ${status?.licensed ? '' : freeTimeLeft(locale, freePlanStatus())}
          ${status?.licensed && !status.offline && status.license_expires_at != null
            ? html`<span class="setting-note" data-testid="license-until"
                >${t(locale, 'license.until', licenseDate(locale, status.license_expires_at))}</span
              >`
            : ''}
          ${status?.licensed && status.offline && status.offline_until != null
            ? html`<span class="setting-note" data-testid="license-offline"
                >${t(locale, 'license.offline', licenseDate(locale, status.offline_until))}</span
              >`
            : ''}
          ${status && !status.licensed && status.ended_at != null
            ? html`<span class="setting-note" data-testid="license-ended"
                >${t(locale, 'license.ended', licenseDate(locale, status.ended_at))}</span
              >`
            : ''}
          ${status && !status.licensed && status.ended_at == null && status.reason
            ? html`<span class="setting-note" data-testid="license-lapsed">${t(locale, 'license.lapsed')}</span>`
            : ''}
          ${status && !status.licensed && !status.activation_available
            ? html`<span class="setting-note">${t(locale, 'license.unavailable')}</span>`
            : ''}
        </span>
        ${status?.licensed
          ? html`<button
              type="button"
              class="btn"
              data-testid="license-deactivate"
              ?disabled=${state.busy}
              @click=${() => void run(() => commands.deactivate())}
            >
              ${t(locale, 'license.deactivate')}
            </button>`
          : ''}
      </div>
      ${status && !status.licensed && status.activation_available
        ? html`<form
            class="license-activate"
            @submit=${(event: SubmitEvent) => {
              event.preventDefault();
              const form = event.target as HTMLFormElement;
              const field = form.elements.namedItem('license-key') as HTMLInputElement;
              const key = field.value.trim();
              if (key.length === 0) {
                return;
              }
              void run(
                () => commands.activate(key),
                () => {
                  field.value = '';
                },
              );
            }}
          >
            <label for="license-key">${t(locale, 'license.key.label')}</label>
            <input
              id="license-key"
              name="license-key"
              type="text"
              autocomplete="off"
              spellcheck="false"
              placeholder=${t(locale, 'license.key.placeholder')}
            />
            <button type="submit" class="btn btn-primary" data-testid="license-activate" ?disabled=${state.busy}>
              ${t(locale, state.busy ? 'license.activating' : 'license.activate')}
            </button>
          </form>`
        : ''}
      ${state.error
        ? html`<p class="setting-note" role="alert" data-testid="license-error">${t(locale, state.error)}</p>`
        : ''}
    </section>
  `;
}
