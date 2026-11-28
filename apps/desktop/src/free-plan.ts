// The free plan's day (ADR 0172): two hours of sessions a day on a device
// with no license, counted by the core. This only says what the core
// reports — what is left, that a session is about to end, that one ended —
// and never decides anything.

import { html, nothing, type TemplateResult } from 'lit-html';

import type { Locale } from './i18n';
import { t } from './i18n';

/** That, and whose, free plan ends a session soon. */
export interface FreeLimitWarning {
  seconds_left: number;
  /** This device's own day, rather than the other side's. */
  own: boolean;
}

/** What `free_plan_status` reports. */
export interface FreePlanStatus {
  /** Whether this device is on the free plan, whose sessions are counted. */
  limited: boolean;
  /** Seconds of today's allowance left on this device. */
  seconds_left: number;
  /** A session ended because the other side's day ran out, none since. */
  peer_ended: boolean;
  /** For the view window's own session: whether, and whose, day ends it. */
  warning: FreeLimitWarning | null;
}

/** How a window asks the core; injectable so tests need no Tauri. */
export type FreePlanQuery = (peer: string | null) => Promise<FreePlanStatus>;

export const tauriFreePlanQuery: FreePlanQuery = async (peer) => {
  const { invoke } = await import('@tauri-apps/api/core');
  return (await invoke('free_plan_status', { args: { peer } })) as FreePlanStatus;
};

let current: FreePlanStatus | null = null;

/** The main window's last answer, for the license panel. */
export function freePlanStatus(): FreePlanStatus | null {
  return current;
}

/** Records the main window's last answer; `null` forgets it. */
export function setFreePlanStatus(status: FreePlanStatus | null): void {
  current = status;
}

/** Whole minutes, rounded up, so "0 min" is never shown while time is left. */
function minutes(seconds: number): number {
  return Math.max(0, Math.ceil(seconds / 60));
}

/** `seconds` as "1 h 25 min", "40 min" or "2 h". */
export function freeDuration(locale: Locale, seconds: number): string {
  const total = minutes(seconds);
  const hours = Math.floor(total / 60);
  const rest = total % 60;
  const parts: string[] = [];
  if (hours > 0) {
    parts.push(t(locale, 'freePlan.hours', String(hours)));
  }
  if (rest > 0 || hours === 0) {
    parts.push(t(locale, 'freePlan.minutes', String(rest)));
  }
  return parts.join(' ');
}

/** The license panel's line: "Free: 1 h 25 min left today". */
export function freeTimeLeft(locale: Locale, status: FreePlanStatus | null): TemplateResult | typeof nothing {
  if (!status?.limited) {
    return nothing;
  }
  return html`<span class="setting-note" data-testid="free-plan-left"
    >${t(locale, 'freePlan.left', freeDuration(locale, status.seconds_left))}</span
  >`;
}

/**
 * The main window's banner: today's time here is used up, or a session just
 * ended because the other side's was. Says when it works again and what
 * lifts the limit; not a dialog, nothing to dismiss.
 */
export function freePlanBanner(locale: Locale, status: FreePlanStatus | null): TemplateResult | typeof nothing {
  if (!status) {
    return nothing;
  }
  if (status.limited && status.seconds_left === 0) {
    return html`<p class="free-plan-banner" role="status" aria-live="polite" data-testid="free-plan-exhausted">
      ${t(locale, 'freePlan.exhausted')}
    </p>`;
  }
  if (status.peer_ended) {
    return html`<p class="free-plan-banner" role="status" aria-live="polite" data-testid="free-plan-peer-ended">
      ${t(locale, 'freePlan.peerEnded')}
    </p>`;
  }
  return nothing;
}

/** That a session ends in a few minutes, and whose day it is. */
export function freeLimitText(locale: Locale, warning: FreeLimitWarning): string {
  const left = String(Math.max(1, minutes(warning.seconds_left)));
  return t(locale, warning.own ? 'freePlan.warning.own' : 'freePlan.warning.peer', left);
}

/** [`freeLimitText`] as a session card's warning line. */
export function freeLimitNote(
  locale: Locale,
  warning: FreeLimitWarning | null | undefined,
): TemplateResult | typeof nothing {
  if (!warning) {
    return nothing;
  }
  return html`<p class="free-limit-note" role="status" aria-live="polite" data-testid="free-limit-note">
    ${freeLimitText(locale, warning)}
  </p>`;
}

/** [`freeLimitText`] as the view window's banner. */
export function freeLimitBanner(
  locale: Locale,
  warning: FreeLimitWarning | null | undefined,
): TemplateResult | typeof nothing {
  if (!warning) {
    return nothing;
  }
  return html`<p class="view-free-limit" role="status" aria-live="polite" data-testid="view-free-limit">
    ${freeLimitText(locale, warning)}
  </p>`;
}
