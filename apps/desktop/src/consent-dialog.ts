// Consent screen (design doc §8, §19 phase 6).
//
// Deny is the default: the dialog offers the lowest useful role first, states
// exactly what is being granted, and never pre-selects control. Keyboard
// reachable and screen-reader labelled — this screen has to pass an axe-core
// audit before release.

import { html, nothing, type TemplateResult } from 'lit-html';

import type { Locale, TranslationKey } from './i18n';
import { t } from './i18n';
import { peerDisplayName } from './peer-name';
import type { SessionStatus } from './session-status';

export type Role = 'view_only' | 'control_limited' | 'full_control';

/**
 * What full control hands over, one line each, in the words the host reads
 * before the buttons. It follows `Grants::from_role` in
 * `crates/core/src/consent.rs`; the test there that names every grant
 * (`the_consent_dialog_names_every_grant_full_control_carries`) fails on a
 * new field until somebody accounts for it, and this list is updated together
 * with it. Seeing the screen, administrator prompts included, is said in the
 * body instead, because view only carries that too. No port forwarding: no
 * role carries `tunnel` (ADR 0078, amendment of 2026-11-28).
 */
export const FULL_CONTROL_GRANTS: readonly TranslationKey[] = [
  'consent.full.input',
  'consent.full.terminal',
  'consent.full.reboot',
  'consent.full.files',
  'consent.full.clipboard',
  'consent.full.recording',
  'consent.full.displayMode',
  'consent.full.virtualDisplay',
];

async function grant(peer: string, role: Role): Promise<void> {
  const { invoke } = await import('@tauri-apps/api/core');
  await invoke('session_grant', { args: { peer, role } });
}

async function revoke(peer: string): Promise<void> {
  const { invoke } = await import('@tauri-apps/api/core');
  await invoke('session_revoke', { args: { peer } });
}

export function consentDialog(
  request: SessionStatus | undefined,
  locale: Locale,
  /**
   * Whether the Lumepeer service, not this window, hosts this machine
   * (ADR 0169). Letting a guest in is then the service's to decide, in a
   * system dialog of its own (ADR 0169 §5), and this window only says where
   * to answer: two windows on one request would be one too many, and the one
   * that counts is the one no other program can press.
   */
  decidedByHost = false,
): TemplateResult {
  if (!request) {
    return html`
      <section class="consent" aria-live="polite">
        <h1>${t(locale, 'consent.none.title')}</h1>
        <p>${t(locale, 'consent.none.body')}</p>
      </section>
    `;
  }

  if (decidedByHost) {
    return html`
      <p class="consent-elsewhere" role="status" aria-live="polite" data-testid="consent-elsewhere">
        ${t(locale, 'consent.answerInSystemWindow', peerDisplayName(request))}
      </p>
    `;
  }

  return html`
    <div class="consent-backdrop">
      <section
        class="consent"
        role="dialog"
        aria-modal="true"
        aria-labelledby="consent-title"
        aria-describedby="consent-description"
      >
        <h1 id="consent-title">${t(locale, 'consent.request.title', request.peer_label)}</h1>
        <div id="consent-description" class="consent-description">
          <p>
            ${t(locale, request.terminal_only ? 'consent.request.terminalBody' : 'consent.request.body')}
          </p>
          ${request.terminal_only
            ? // A terminal session carries the shell and nothing else, which
              // its body already says; the list is what full control means
              // for a screen session.
              nothing
            : html`
                <ul class="consent-grants">
                  ${FULL_CONTROL_GRANTS.map((key) => html`<li>${t(locale, key)}</li>`)}
                </ul>
              `}
        </div>
        <div class="consent-actions">
          <button
            type="button"
            autofocus
            class="consent-action-deny"
            @click=${() => void revoke(request.peer_label)}
          >
            ${t(locale, 'consent.action.deny')}
          </button>
          ${request.terminal_only
            ? // A guest that came for a shell (ADR 0131) is let in or not:
              // a lesser role would carry no shell at all, and the host
              // grants this one the shell and nothing else whatever the
              // role, so full control is the only answer that is a yes.
              html`
                <button
                  type="button"
                  class="consent-action-terminal"
                  @click=${() => void grant(request.peer_label, 'full_control')}
                >
                  ${t(locale, 'consent.action.allowTerminal')}
                </button>
              `
            : html`
                <button
                  type="button"
                  class="consent-action-view"
                  @click=${() => void grant(request.peer_label, 'view_only')}
                >
                  ${t(locale, 'consent.action.allowView')}
                </button>
                <button
                  type="button"
                  class="consent-action-full"
                  @click=${() => void grant(request.peer_label, 'full_control')}
                >
                  ${t(locale, 'consent.action.allowFull')}
                </button>
              `}
        </div>
      </section>
    </div>
  `;
}
