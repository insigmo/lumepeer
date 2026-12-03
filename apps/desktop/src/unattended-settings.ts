// Host-side settings for unattended access (design doc §8; ADR 0033).
//
// This panel asks and shows; it never decides. Every question about the
// credentials is answered by `crates/core` through an IPC command, and the
// three things this file is allowed to know about them are the two booleans
// and the role `unattended_status` returns. The password is not one of them,
// in any form — there is no code path here that could receive it.
//
// The one exception, and it is deliberate: turning the second factor on
// returns the TOTP secret once, because an authenticator app cannot be set up
// without it. It is held in a module variable until the host dismisses the
// panel and is never re-fetchable.

import { html, nothing, type TemplateResult } from 'lit-html';
import { keyed } from 'lit-html/directives/keyed.js';

import type { Locale } from './i18n';
import { t } from './i18n';
import { askFirst } from './ask-first';
import type { Role } from './consent-dialog';

/** What `unattended_status` reports. Note what is absent (§13). */
export interface UnattendedStatus {
  enabled: boolean;
  totp_enabled: boolean;
  role: Role;
  /**
   * Whether this machine is also hosted at its Windows sign-in screen with
   * these credentials (ADR 0126); `null` where it cannot be.
   */
  logon_screen?: boolean | null;
  /**
   * True when the Lumepeer service's session host keeps this policy (ADR 0169
   * §5): this window reads it, may turn it off, and changes it only through
   * the elevated access-settings window.
   */
  managed_by_service?: boolean;
  /**
   * Whether the session host takes connections from sign-in on, with no
   * window open (ADR 0169 §9); `null` where there is no session host. Turning
   * it on widens, so only the access-settings window does; turning it off
   * narrows, so this window may.
   */
  accept_after_sign_in?: boolean | null;
}

/** The one-time payload `unattended_set_totp` returns when turning it on. */
export interface TotpProvisioning {
  secret_base32: string;
  uri: string;
}

/** How long the "password saved" confirmation stays up. */
export const SAVED_FEEDBACK_MS = 3000;

type Invoke = (command: string, args?: Record<string, unknown>) => Promise<unknown>;

async function invoker(): Promise<Invoke> {
  const { invoke } = await import('@tauri-apps/api/core');
  return invoke as Invoke;
}

// Panel-local UI state. None of it is authority: every render reads the
// status the Rust side last reported, and these only decide what is on screen
// while the host is part-way through a change.
let provisioning: TotpProvisioning | undefined;
let savedAt = 0;
let errorMessage: string | undefined;
let busy = false;
let onChange: (() => void) | undefined;

/** Lets main.ts re-render after an async change here. */
export function onUnattendedStateChange(callback: () => void): void {
  onChange = callback;
}

function notify(): void {
  onChange?.();
}

/** Test seam: drops the transient state between cases. */
export function resetUnattendedPanel(): void {
  provisioning = undefined;
  savedAt = 0;
  errorMessage = undefined;
  busy = false;
}

/**
 * IPC errors arrive as `{ code, message }`, not as `Error` (commands.rs), so
 * `String(error)` would show `[object Object]`.
 */
function describeError(error: unknown): string {
  if (error instanceof Error) {
    return error.message;
  }
  if (typeof error === 'object' && error !== null && 'message' in error) {
    const message = (error as { message?: unknown }).message;
    if (typeof message === 'string') {
      return message;
    }
  }
  return String(error);
}

async function run(action: (invoke: Invoke) => Promise<void>, refresh: () => void): Promise<void> {
  busy = true;
  errorMessage = undefined;
  notify();
  try {
    await action(await invoker());
  } catch (error) {
    errorMessage = describeError(error);
  } finally {
    busy = false;
    refresh();
    notify();
  }
}

/** What each role is called here: the session card's own words for it. */
const ROLE_LABELS: Readonly<
  Record<Role, 'status.role.viewOnly' | 'status.role.controlLimited' | 'status.role.fullControl'>
> = {
  view_only: 'status.role.viewOnly',
  control_limited: 'status.role.controlLimited',
  full_control: 'status.role.fullControl',
};

/**
 * The roles the list offers. `control_limited` is not one of them: it allows
 * only what `config/control_policy.toml` lists, that list ships empty, and
 * nothing in the app edits it. A host that already saved it still sees it as
 * it is, in a row of its own that cannot be picked again once left
 * (`savedLimitedOption`); the saved value never changes by itself.
 */
const ROLE_OPTIONS: readonly Role[] = ['view_only', 'full_control'];

/** The saved `control_limited` role, shown as it is but not offered. */
function savedLimitedOption(status: UnattendedStatus, locale: Locale): TemplateResult | typeof nothing {
  if (status.role !== 'control_limited') {
    return nothing;
  }
  return html`
    <option value="control_limited" selected disabled data-testid="unattended-role-limited">
      ${t(locale, 'unattended.role.controlLimitedCurrent')}
    </option>
  `;
}

/**
 * The provisioning sheet, shown once after the second factor is turned on.
 *
 * The secret is rendered as selectable text rather than only as a link: this
 * has to work when the authenticator app is on a different machine and the
 * only way across is typing.
 */
function totpSheet(locale: Locale): TemplateResult | typeof nothing {
  if (!provisioning) {
    return nothing;
  }
  return html`
    <div class="totp-sheet" role="group" aria-label=${t(locale, 'unattended.totp.secretHeading')}>
      <h4>${t(locale, 'unattended.totp.secretHeading')}</h4>
      <p class="totp-note">${t(locale, 'unattended.totp.secretBody')}</p>
      <code class="totp-secret" data-testid="totp-secret">${provisioning.secret_base32}</code>
      <label class="totp-uri-label" for="totp-uri">${t(locale, 'unattended.totp.uriLabel')}</label>
      <input id="totp-uri" class="totp-uri" type="text" readonly .value=${provisioning.uri} />
      <button
        type="button"
        class="totp-done"
        @click=${() => {
          provisioning = undefined;
          notify();
        }}
      >
        ${t(locale, 'unattended.totp.done')}
      </button>
    </div>
  `;
}

/**
 * The unattended-access settings panel.
 *
 * `onRefresh` re-polls `unattended_status`: nothing here flips a switch
 * locally, so what the panel shows after a change is whatever the core says
 * it now holds.
 */
export function unattendedSettings(
  status: UnattendedStatus,
  locale: Locale,
  onRefresh: () => void = () => {},
): TemplateResult {
  if (status.managed_by_service === true) {
    return managedByService(status, locale, onRefresh);
  }
  const justSaved = Date.now() - savedAt < SAVED_FEEDBACK_MS;
  return html`
    <section class="unattended-panel" aria-labelledby="unattended-heading">
      <h3 id="unattended-heading">${t(locale, 'unattended.heading')}</h3>
      <p class="unattended-explain">${t(locale, 'unattended.explain')}</p>
      <p class=${status.enabled ? 'unattended-state on' : 'unattended-state'}>
        ${t(locale, status.enabled ? 'unattended.state.on' : 'unattended.state.off')}
      </p>

      <form
        class="unattended-password"
        @submit=${(event: SubmitEvent) => {
          event.preventDefault();
          const form = event.target as HTMLFormElement;
          const field = form.elements.namedItem('unattended-password') as HTMLInputElement;
          const password = field.value;
          if (password.length === 0) {
            return;
          }
          void run(async (invoke) => {
            await invoke('unattended_set_password', { args: { password } });
            // Cleared the moment it has been handed over: a password left in
            // a DOM node is a password on screen and in the next screenshot.
            field.value = '';
            savedAt = Date.now();
          }, onRefresh);
        }}
      >
        <label for="unattended-password">${t(locale, 'unattended.password.label')}</label>
        <input
          id="unattended-password"
          name="unattended-password"
          type="password"
          autocomplete="new-password"
          placeholder=${t(locale, 'unattended.password.placeholder')}
        />
        <button type="submit" class="unattended-save" ?disabled=${busy}>
          ${t(locale, status.enabled ? 'unattended.password.change' : 'unattended.password.set')}
        </button>
      </form>
      ${justSaved
        ? html`<p class="unattended-saved" role="status" data-testid="unattended-saved">
            ${t(locale, 'unattended.password.saved')}
          </p>`
        : ''}

      <label class="unattended-totp">
        <input
          type="checkbox"
          .checked=${status.totp_enabled}
          ?disabled=${busy || !status.enabled}
          aria-label=${t(locale, 'unattended.totp.label')}
          @change=${(event: Event) => {
            const enabled = (event.target as HTMLInputElement).checked;
            void run(async (invoke) => {
              const result = (await invoke('unattended_set_totp', {
                args: { enabled },
              })) as TotpProvisioning | null;
              provisioning = result ?? undefined;
            }, onRefresh);
          }}
        />
        <span>${t(locale, 'unattended.totp.label')}</span>
      </label>
      ${status.enabled ? '' : html`<p class="unattended-hint">${t(locale, 'unattended.needsTrust')}</p>`}
      ${totpSheet(locale)}

      <label class="unattended-role" for="unattended-role">${t(locale, 'unattended.role.label')}</label>
      <!-- Built afresh when the saved limited row comes or goes: an option
           inserted into a live select does not take the selection over. -->
      ${keyed(
        status.role === 'control_limited',
        html`<select
          id="unattended-role"
          ?disabled=${busy}
          @change=${(event: Event) => {
            const role = (event.target as HTMLSelectElement).value as Role;
            void run(async (invoke) => {
              await invoke('unattended_set_role', { args: { role } });
            }, onRefresh);
          }}
        >
          ${savedLimitedOption(status, locale)}
          ${ROLE_OPTIONS.map(
            (role) => html`
              <option value=${role} ?selected=${status.role === role}>
                ${t(locale, ROLE_LABELS[role])}
              </option>
            `,
          )}
        </select>`,
      )}

      ${logonScreenToggle(status, locale, onRefresh)}
      ${acceptAfterSignInToggle(status, locale, onRefresh)}

      ${status.enabled
        ? html`
            <button
              type="button"
              class="unattended-disable"
              ?disabled=${busy}
              @click=${() => {
                // Turning it off deletes credentials, so it asks first — the
                // same standard the trust switch is held to.
                void askFirst(t(locale, 'unattended.disable.confirm')).then((yes) => {
                  if (!yes) {
                    return;
                  }
                  void run(async (invoke) => {
                    await invoke('unattended_disable');
                    provisioning = undefined;
                  }, onRefresh);
                });
              }}
            >
              ${t(locale, 'unattended.disable')}
            </button>
          `
        : ''}
      ${errorMessage
        ? html`<p class="unattended-error" role="alert" data-testid="unattended-error">${errorMessage}</p>`
        : ''}
    </section>
  `;
}

/** The shield on the button that asks Windows for administrator rights. */
const SHIELD_ICON = html`<svg
  viewBox="0 0 16 16"
  width="14"
  height="14"
  aria-hidden="true"
  fill="none"
  stroke="currentColor"
  stroke-width="1.4"
  stroke-linejoin="round"
>
  <path d="M8 1.75 2.75 3.9v3.6c0 3.1 2.2 5.6 5.25 6.75 3.05-1.15 5.25-3.65 5.25-6.75V3.9Z" />
</svg>`;

/**
 * The panel where the Lumepeer service hosts this machine (ADR 0169 §5).
 *
 * Read only: no password field, no switch that widens anything. Turning
 * unattended access off narrows, so it stays — the session host takes that
 * from this window with no prompt. Everything else is one button that starts
 * this app again elevated, as the access-settings window: one UAC prompt, at
 * the moment of the change. No password ever goes from this window to the
 * service: a password a program of this user's swapped in would look exactly
 * the same.
 */
function managedByService(
  status: UnattendedStatus,
  locale: Locale,
  onRefresh: () => void,
): TemplateResult {
  const roleKey = ROLE_LABELS[status.role];
  return html`
    <section class="unattended-panel" aria-labelledby="unattended-heading" data-testid="unattended-managed">
      <h3 id="unattended-heading">${t(locale, 'unattended.heading')}</h3>
      <p class="unattended-explain">${t(locale, 'unattended.managedByService')}</p>
      <p class=${status.enabled ? 'unattended-state on' : 'unattended-state'}>
        ${t(locale, status.enabled ? 'unattended.state.on' : 'unattended.state.off')}
      </p>
      ${status.enabled
        ? html`
            <p class="unattended-hint">
              ${t(locale, 'unattended.totp.label')}:
              ${t(locale, status.totp_enabled ? 'unattended.totp.on' : 'unattended.totp.off')}
            </p>
            <p class="unattended-hint">
              ${t(locale, 'unattended.role.label')}: ${roleKey ? t(locale, roleKey) : ''}
            </p>
          `
        : ''}
      ${acceptAfterSignInState(status, locale, onRefresh)}
      <button
        type="button"
        class="unattended-save unattended-elevate"
        data-testid="unattended-open-access-settings"
        ?disabled=${busy}
        @click=${() => {
          void run(async (invoke) => {
            await invoke('access_settings_open');
          }, onRefresh);
        }}
      >
        ${SHIELD_ICON} ${t(locale, 'unattended.openAccessSettings')}
      </button>
      ${status.enabled
        ? html`
            <button
              type="button"
              class="unattended-disable"
              ?disabled=${busy}
              @click=${() => {
                void askFirst(t(locale, 'unattended.disable.confirm')).then((yes) => {
                  if (!yes) {
                    return;
                  }
                  void run(async (invoke) => {
                    await invoke('unattended_disable');
                  }, onRefresh);
                });
              }}
            >
              ${t(locale, 'unattended.disable')}
            </button>
          `
        : ''}
      ${errorMessage
        ? html`<p class="unattended-error" role="alert" data-testid="unattended-error">${errorMessage}</p>`
        : ''}
    </section>
  `;
}

/**
 * "Also at the sign-in screen" (ADR 0126): only where the platform and this
 * run can host it, and only with a device password to admit anybody by.
 */
function logonScreenToggle(
  status: UnattendedStatus,
  locale: Locale,
  onRefresh: () => void,
): TemplateResult | typeof nothing {
  if (status.logon_screen === null || status.logon_screen === undefined) {
    return nothing;
  }
  return html`
    <label class="unattended-logon-screen">
      <input
        type="checkbox"
        data-testid="unattended-logon-screen"
        .checked=${status.logon_screen}
        ?disabled=${busy || !status.enabled}
        @change=${(event: Event) => {
          const enabled = (event.target as HTMLInputElement).checked;
          void run(async (invoke) => {
            await invoke('unattended_set_logon_screen', { args: { enabled } });
          }, onRefresh);
        }}
      />
      <span>${t(locale, 'unattended.logonScreen.label')}</span>
    </label>
    <p class="unattended-hint">${t(locale, 'unattended.logonScreen.note')}</p>
  `;
}

/**
 * "Accept connections after sign-in" in the access-settings window (ADR 0169
 * §9): only where a session host reads it. No device password is needed —
 * without one, a guest still waits for the person here to say yes.
 */
function acceptAfterSignInToggle(
  status: UnattendedStatus,
  locale: Locale,
  onRefresh: () => void,
): TemplateResult | typeof nothing {
  if (status.accept_after_sign_in === null || status.accept_after_sign_in === undefined) {
    return nothing;
  }
  return html`
    <label class="unattended-logon-screen">
      <input
        type="checkbox"
        data-testid="unattended-accept-after-sign-in"
        .checked=${status.accept_after_sign_in}
        ?disabled=${busy}
        @change=${(event: Event) => {
          const enabled = (event.target as HTMLInputElement).checked;
          void run(async (invoke) => {
            await invoke('unattended_set_accept_after_sign_in', { args: { enabled } });
          }, onRefresh);
        }}
      />
      <span>${t(locale, 'unattended.acceptAfterSignIn.label')}</span>
    </label>
    <p class="unattended-hint">${t(locale, 'unattended.acceptAfterSignIn.note')}</p>
  `;
}

/**
 * The same setting as the client reads it from the session host: its state,
 * and "off" — a narrowing, taken with no prompt (ADR 0169 §4).
 */
function acceptAfterSignInState(
  status: UnattendedStatus,
  locale: Locale,
  onRefresh: () => void,
): TemplateResult | typeof nothing {
  if (status.accept_after_sign_in === null || status.accept_after_sign_in === undefined) {
    return nothing;
  }
  if (!status.accept_after_sign_in) {
    return html`<p class="unattended-hint" data-testid="accept-after-sign-in-state">
      ${t(locale, 'unattended.acceptAfterSignIn.off')}
    </p>`;
  }
  return html`
    <p class="unattended-hint" data-testid="accept-after-sign-in-state">
      ${t(locale, 'unattended.acceptAfterSignIn.on')}
    </p>
    <button
      type="button"
      class="unattended-disable"
      data-testid="accept-after-sign-in-off"
      ?disabled=${busy}
      @click=${() => {
        void run(async (invoke) => {
          await invoke('unattended_set_accept_after_sign_in', { args: { enabled: false } });
        }, onRefresh);
      }}
    >
      ${t(locale, 'unattended.acceptAfterSignIn.turnOff')}
    </button>
  `;
}

/**
 * The line that cannot be dismissed while unattended access is on.
 *
 * §2 allows a host to answer with credentials instead of a click; it does not
 * allow that to be invisible. There is no close button here and no state that
 * could hide it: the only way to make it go away is to turn the feature off.
 * Lives in the sidebar (docs/bugs/05-settings-window.md, task 5; DECISIONS.md
 * D1) as one compact line — the full explanation is on `title` rather than in
 * the visible text.
 */
export function unattendedIndicator(
  status: UnattendedStatus,
  locale: Locale,
): TemplateResult | typeof nothing {
  if (!status.enabled) {
    return nothing;
  }
  return html`
    <p
      class="unattended-indicator"
      role="status"
      data-testid="unattended-indicator"
      title=${t(locale, 'unattended.indicator.title')}
    >
      ${t(locale, 'unattended.indicator')}
    </p>
  `;
}
