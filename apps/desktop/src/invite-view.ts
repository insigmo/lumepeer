// Invite creation and connect form (design doc §7).
//
// The host shows an invite code; the guest pastes it back. Neither side's
// identity is typed in by a human — the ticket carries it.
//
// Split into two render functions because the visual design (PRODUCT.md,
// status-pill-preview.html) puts them in different places: the invite code
// lives in the sidebar, the connect form in the main panel.

import { html, nothing, type TemplateResult } from 'lit-html';

import type { Locale, TranslationKey } from './i18n';
import { t } from './i18n';
import type { ConnectSurface } from './session-status';
import { P, lucide } from './icons';

const COPIED_FEEDBACK_MS = 1500;
const CONNECTING_DOT_INTERVAL_MS = 400;
const CONNECTING_DOT_MAX = 3;

/**
 * How the Rust actor reports this node's own outgoing connect attempt
 * (`connect_status`, §21 punch-list item 6). Two of these are waits, not
 * outcomes: `dialing` is this node still trying to reach the host, and
 * `awaiting_consent` is the dial having landed with the far side deciding.
 */
export type ConnectPhase =
  | 'idle'
  | 'dialing'
  | 'awaiting_consent'
  | 'awaiting_credentials'
  // The host went away and this node is waiting for it to come back, rather
  // than for it to answer (ADR 0084). Reached for any host whose session this
  // node was in, once §10's resume window has passed without it coming back
  // (ADR 0106). What the wait asks for from here is a *new* session, so
  // somebody is asked when it lands — the address book's "reconnect on its
  // own" is only about whether that somebody is asked at all.
  | 'waiting_for_host'
  // The link to a host dropped mid-session and this node is getting that
  // same session back, inside the reconnect window (§10; ADR 0089). Nothing
  // is asked of anyone: what comes back is the session's own rights.
  | 'resuming'
  | 'connected'
  | 'denied'
  | 'failed';

/**
 * §18 code the actor attaches to a failed attempt, so the form can say which
 * failure it was instead of one generic sentence (ADR 0027). An unrecognised
 * code falls back to the generic wording rather than showing the raw code.
 */
const FAILURE_TEXT: Record<string, TranslationKey> = {
  DIAL_FAILED: 'invite.unreachable',
  LAN_UNREACHABLE: 'invite.lanUnreachable',
  BAD_TICKET: 'invite.badTicket',
  OFFLINE: 'invite.offline',
  INCOMPATIBLE_VERSION: 'invite.versionMismatch',
  TRANSPORT_LOST: 'invite.failed',
  SESSION_NOT_RESUMED: 'invite.sessionNotResumed',
  // The host runs a version from before ADR 0186, which still stops at two
  // hours a day.
  FREE_LIMIT_HOST: 'invite.freeLimitHost',
};

/**
 * What a refused device credential says (§8, §18; ADR 0033).
 *
 * The host tells this side which factor to retype and nothing more — never
 * how close a guess was, and never that one factor was right while the other
 * was not. These are the whole vocabulary; `UNATTENDED_HOST_OUTDATED` is this
 * side refusing to send a password to a host it has never met (ADR 0123).
 */
const CREDENTIAL_ERROR_TEXT: Record<string, TranslationKey> = {
  UNATTENDED_BAD_PASSWORD: 'creds.badPassword',
  UNATTENDED_BAD_CODE: 'creds.badCode',
  UNATTENDED_UNAVAILABLE: 'creds.unavailable',
  UNATTENDED_HOST_OUTDATED: 'creds.hostOutdated',
};

/** An invite as `invite_qr` draws it (ADR 0192). */
interface InviteQr {
  /** What the QR code holds, for sending instead of scanning. */
  link: string;
  /** The code itself, an SVG document drawn by the Rust side. */
  svg: string;
  /** Unix seconds after which the invite is dead. */
  expires_at: number;
}

let lastCode: string | undefined;
/** The invite on show in the QR dialog, while it is open. */
let shownQr: InviteQr | undefined;
/** Whether the last press for a QR code produced none. */
let qrFailed = false;
let linkCopied = false;
/** The code of a link that arrived, until the connect form has taken it. */
let arrivedCode: string | undefined;
/** Whether the form holds a code that came from a link nobody has acted on. */
let filledFromLink = false;
let creatingInvite = false;
/** Why the last press for a code produced none, until the next press. */
let inviteError: TranslationKey | undefined;
let copied = false;
/** True from the moment `invite_connect` is invoked until it settles. */
let dialing = false;
/** Last phase the poll reported; drives the wait *after* the dial returns. */
let phase: ConnectPhase = 'idle';
let connectingDots = 1;
let connectingTimer: ReturnType<typeof setInterval> | undefined;
let connectError: string | undefined;
let onChange: (() => void) | undefined;

/** Lets the caller (main.ts) re-render after async state above changes. */
export function onInviteStateChange(callback: () => void): void {
  onChange = callback;
}

function notify(): void {
  onChange?.();
}

/**
 * Whether a connect attempt is still outstanding.
 *
 * `invite_connect` returns as soon as the handshake lands, which is long
 * before the host user has decided anything — so the dial alone is not the
 * wait. The poll takes over from there and the button stays disabled for the
 * whole time, which is what stops a second request racing the first.
 */
export function isConnecting(): boolean {
  return (
    dialing ||
    phase === 'dialing' ||
    phase === 'awaiting_consent' ||
    phase === 'awaiting_credentials' ||
    // Also a wait, and the longest of them: the form must stay disabled while
    // it runs, or a second dial would race the one the wait is about to make.
    phase === 'waiting_for_host' ||
    phase === 'resuming'
  );
}

/**
 * Whether the host asked for device credentials and is waiting on this user
 * (§8; ADR 0033).
 */
export function isAwaitingCredentials(): boolean {
  return phase === 'awaiting_credentials';
}

/**
 * Whether the credential attempt in flight was started automatically from a
 * remembered password, rather than by the user submitting the form
 * (docs/bugs/02-connect-form.md, task 6). `main.ts` uses this to keep the
 * credentials modal from popping open for a host it already knows the
 * password to — the status line under the connect form is enough.
 */
export function isCredentialsAuto(): boolean {
  return phase === 'awaiting_credentials' && credentialsAuto;
}

/**
 * Called by main.ts on every poll of `connect_status`.
 *
 * `code` is the §18 classification of a failure, present only with
 * `phase: 'failed'`. It exists because the dial no longer runs inside the IPC
 * call and so can no longer reject it: without this every transport problem
 * would reach the user as the same sentence (ADR 0027).
 */
export function setConnectPhase(
  next: ConnectPhase,
  code?: string | null,
  codeRequired = false,
  retrySecs?: number | null,
  auto = false,
): void {
  const nextError = failureKey(next, code);
  const unchanged =
    next === phase &&
    nextError === connectError &&
    codeRequired === credentialCodeRequired &&
    (retrySecs ?? undefined) === credentialRetrySecs &&
    (code ?? undefined) === credentialCode &&
    auto === credentialsAuto;
  credentialCodeRequired = codeRequired;
  credentialRetrySecs = retrySecs ?? undefined;
  credentialsAuto = auto;
  const previousCredentialCode = credentialCode;
  credentialCode = next === 'awaiting_credentials' ? (code ?? undefined) : undefined;
  if (submitting && (next !== 'awaiting_credentials' || credentialCode !== undefined)) {
    // The answer landed: either the phase moved on, or it stayed on the
    // credential form but with a fresh refusal code — a bad password leaves
    // the phase exactly where it was, so that case has to be recognized here
    // too, or the submit button (and Enter with it) stays disabled forever
    // after the first wrong guess (docs/bugs/02-connect-form.md, task 4).
    submitting = false;
  }
  if (unchanged) {
    return;
  }
  // The credentials modal focuses its password field once per fresh reason
  // to (opening, or a new refusal) rather than on every poll tick, which
  // would steal focus back while the user is typing a second guess
  // (docs/bugs/02-connect-form.md, task 5).
  if (next === 'awaiting_credentials' && (phase !== next || credentialCode !== previousCredentialCode)) {
    credentialFocusToken += 1;
  }
  const wasWaiting = isConnecting();
  phase = next;
  if (nextError !== undefined || next === 'connected' || isConnecting()) {
    connectError = nextError;
  }
  if (wasWaiting !== isConnecting()) {
    syncConnectingAnimation();
  }
  noteUnrecognisedGuestKey(next, code);
  notify();
}

/**
 * History label of the remembered host the outstanding attempt dials, or
 * `undefined` for a pasted code (ADR 0169 §3, pack 07).
 */
let reconnectPeer: string | undefined;
/** Whether this attempt has already asked about a new guest key. */
let guestKeyAsked = false;
/** Whether to say why a remembered host did not let this computer in by itself. */
let guestKeyHint = false;

/**
 * A remembered host that asks its person, or turns this computer away, where
 * it used to take the remembered password: when this computer has a new guest
 * key since that host last saw it, say so — once per host, which the Rust
 * side keeps count of (ADR 0169 §3, pack 07).
 */
function noteUnrecognisedGuestKey(next: ConnectPhase, code?: string | null): void {
  const unrecognised =
    next === 'awaiting_consent' || next === 'denied' || (next === 'failed' && code === 'REJECTED');
  if (reconnectPeer === undefined || guestKeyAsked || !unrecognised) {
    return;
  }
  guestKeyAsked = true;
  const peer = reconnectPeer;
  void (async () => {
    try {
      const invoke = await invoker();
      if ((await invoke('guest_key_hint', { args: { peer } })) === true && reconnectPeer === peer) {
        guestKeyHint = true;
        notify();
      }
    } catch (error) {
      console.error('guest_key_hint failed:', describeError(error));
    }
  })();
}

/** Whether the outstanding credential attempt was started automatically. */
let credentialsAuto = false;
/** Whether the host's challenge asked for a one-time code as well. */
let credentialCodeRequired = false;
/** Seconds the host said to wait, after a lockout. */
let credentialRetrySecs: number | undefined;
/** §18 code of the last refused credential, while the form is still up. */
let credentialCode: string | undefined;
/** True from the moment credentials are submitted until an answer lands. */
let submitting = false;
/** Bumped by `setConnectPhase` on a fresh reason to focus the password field. */
let credentialFocusToken = 0;
/** The `credentialFocusToken` the password field was last focused for. */
let credentialFocusedToken = -1;

/** The message key a phase deserves, or `undefined` when it deserves none. */
function failureKey(next: ConnectPhase, code?: string | null): TranslationKey | undefined {
  if (next === 'denied') {
    return 'invite.denied';
  }
  if (next === 'failed') {
    return (code && FAILURE_TEXT[code]) || 'invite.failed';
  }
  return undefined;
}

/**
 * The credential form the host's challenge puts up (§8; ADR 0033), as a
 * modal dialog over the main panel (docs/bugs/02-connect-form.md, task 5) —
 * a password prompt is easy to scroll past as an inline block, the way a
 * consent dialog would be.
 *
 * Escape and the close button both abandon the attempt outright, through the
 * same `connect_cancel` the connect form's own Cancel uses. Somebody who does
 * not know the password has no other answer to give, and a modal whose only
 * two exits are a correct password and the window manager is a trap.
 *
 * The password lives in the field and in the one IPC call that carries it. It
 * is cleared as soon as that call is made, and nothing in this module keeps a
 * copy — a wrong password means retyping it, which is the correct trade. That
 * is a statement about this module, not about the system: when "remember" is
 * checked, a copy does reach the OS keystore, on the Rust side, on a grant
 * (docs/bugs/02-connect-form.md, task 6; docs/bugs/DECISIONS.md D2). It is
 * never returned to this module — reconnecting to the same host substitutes
 * it in Rust, without the password ever crossing back into the webview.
 */
export function credentialsPanel(locale: Locale): TemplateResult {
  const errorKey = credentialCode ? CREDENTIAL_ERROR_TEXT[credentialCode] : undefined;
  const message =
    credentialCode === 'UNATTENDED_LOCKED_OUT'
      ? t(locale, 'creds.lockedOut', String(credentialRetrySecs ?? 0))
      : errorKey
        ? t(locale, errorKey)
        : undefined;
  if (credentialFocusToken !== credentialFocusedToken) {
    credentialFocusedToken = credentialFocusToken;
    queueMicrotask(() => {
      document.getElementById('device-password')?.focus();
    });
  }
  return html`
    <div
      class="credentials-backdrop"
      @keydown=${(event: KeyboardEvent) => {
        if (event.key === 'Escape') {
          event.preventDefault();
          void cancel();
        }
      }}
    >
      <section class="credentials-panel" role="dialog" aria-modal="true" aria-labelledby="credentials-heading">
        <div class="credentials-head">
          <h2 id="credentials-heading">${t(locale, 'creds.heading')}</h2>
          <button
            type="button"
            class="credentials-close"
            data-testid="credentials-close"
            aria-label=${t(locale, 'creds.close')}
            @click=${() => void cancel()}
          >
            ×
          </button>
        </div>
        <p class="credentials-body">${t(locale, 'creds.body')}</p>
        <form
          class="credentials-form"
          @submit=${(event: SubmitEvent) => {
            event.preventDefault();
            const form = event.target as HTMLFormElement;
            const passwordField = form.elements.namedItem('device-password') as HTMLInputElement;
            const codeField = form.elements.namedItem('device-code') as HTMLInputElement | null;
            const rememberField = form.elements.namedItem('remember-password') as HTMLInputElement | null;
            const password = passwordField.value;
            const code = codeField?.value ?? '';
            const remember = rememberField?.checked ?? false;
            passwordField.value = '';
            if (codeField) {
              codeField.value = '';
            }
            void submitCredentials(password, code, remember);
          }}
        >
          <label for="device-password">${t(locale, 'creds.password.label')}</label>
          <input
            id="device-password"
            name="device-password"
            type="password"
            autocomplete="current-password"
            placeholder=${t(locale, 'creds.password.placeholder')}
          />
          ${credentialCodeRequired
            ? html`
                <label for="device-code">${t(locale, 'creds.code.label')}</label>
                <input
                  id="device-code"
                  name="device-code"
                  type="text"
                  inputmode="numeric"
                  autocomplete="one-time-code"
                  placeholder=${t(locale, 'creds.code.placeholder')}
                />
              `
            : ''}
          <div class="credentials-actions">
            <label class="credentials-remember" for="remember-password">
              <input id="remember-password" name="remember-password" type="checkbox" />
              ${t(locale, 'creds.remember')}
            </label>
            <button type="submit" class="credentials-submit" ?disabled=${submitting}>
              ${submitting ? t(locale, 'creds.checking') : t(locale, 'creds.submit')}
            </button>
          </div>
        </form>
        ${message
          ? html`<p class="credentials-error" role="alert" data-testid="credentials-error">${message}</p>`
          : ''}
      </section>
    </div>
  `;
}

async function submitCredentials(password: string, code: string, remember = false): Promise<void> {
  submitting = true;
  credentialCode = undefined;
  notify();
  try {
    const invoke = await invoker();
    await invoke('unattended_submit', {
      args: { password, code: credentialCodeRequired ? code : null, remember },
    });
  } catch (error) {
    // The call itself failed — the session went away, or nothing was waiting
    // on a challenge. Whether the *credentials* were right never arrives this
    // way; it comes back on the wire and through the next status poll.
    submitting = false;
    console.error('unattended_submit failed:', describeError(error));
  }
  notify();
}

async function invoker(): Promise<(cmd: string, args?: unknown) => Promise<unknown>> {
  const { invoke } = await import('@tauri-apps/api/core');
  return invoke as (cmd: string, args?: unknown) => Promise<unknown>;
}

/**
 * Puts the code this host is already living with on screen, without issuing
 * one (ADR 0062).
 *
 * Called once at start-up. Before the invite survived restarts there was
 * nothing to show and the sidebar could only offer a button; now the code is
 * the same string it was yesterday, and a host reading it out to somebody
 * should not have to press anything to see it.
 */
export async function loadLiveInvite(again = false): Promise<void> {
  try {
    const invoke = await invoker();
    const invite = (await invoke('invite_current')) as { code: string } | null;
    // `again` is after the network mode changed: the same invite, with other
    // addresses in its code (ADR 0195).
    if (invite && (again || !lastCode)) {
      lastCode = invite.code;
      notify();
    }
  } catch (error) {
    // No invite yet, or no Tauri host: the create button is still there.
    console.error('invite_current failed:', describeError(error));
  }
}

/**
 * Asks the host for its invite code.
 *
 * `renew` is the difference between "show me my code" and "give me a new one":
 * without it the host hands back the code it is already living with, so the
 * sidebar shows the same string after a restart and a saved connection on the
 * other side keeps working (ADR 0062). With it, every code handed out before
 * is retired — which is what the settings control is for.
 */
async function createInvite(renew = false): Promise<void> {
  creatingInvite = true;
  inviteError = undefined;
  notify();
  try {
    const invoke = await invoker();
    const invite = (await invoke('invite_create', {
      args: { role: 'view_only', renew },
    })) as {
      code: string;
    };
    lastCode = invite.code;
    // Whatever QR code was up belongs to the invite this one replaced.
    shownQr = undefined;
    qrFailed = false;
  } catch (error) {
    // Said, not swallowed: a refusal used to leave the button looking as if
    // it had never been pressed (ADR 0170).
    console.error('invite_create failed:', describeError(error));
    inviteError = inviteFailureKey(error);
  } finally {
    creatingInvite = false;
    notify();
  }
}

async function copyCode(): Promise<void> {
  if (!lastCode) {
    return;
  }
  try {
    await navigator.clipboard.writeText(lastCode);
    copied = true;
    notify();
    setTimeout(() => {
      copied = false;
      notify();
    }, COPIED_FEEDBACK_MS);
  } catch {
    // No clipboard permission: the code is still selectable/visible in the
    // code box, so there is nothing further to recover here.
  }
}

/** Asks the Rust side to draw the code on screen, and opens the dialog. */
async function showQr(): Promise<void> {
  const code = lastCode;
  if (!code) {
    return;
  }
  try {
    const invoke = await invoker();
    const qr = (await invoke('invite_qr', { args: { code } })) as InviteQr;
    if (lastCode === code) {
      shownQr = qr;
      qrFailed = false;
    }
  } catch (error) {
    console.error('invite_qr failed:', describeError(error));
    qrFailed = true;
  }
  notify();
}

function closeQr(): void {
  shownQr = undefined;
  linkCopied = false;
  notify();
}

async function copyLink(): Promise<void> {
  if (!shownQr) {
    return;
  }
  try {
    await navigator.clipboard.writeText(shownQr.link);
    linkCopied = true;
    notify();
    setTimeout(() => {
      linkCopied = false;
      notify();
    }, COPIED_FEEDBACK_MS);
  } catch {
    // No clipboard: the QR code itself is still there to scan.
  }
}

/** Whether the QR dialog is open. */
export function isQrShown(): boolean {
  return shownQr !== undefined;
}

/**
 * The invite as a QR code, large enough for a phone at arm's length
 * (ADR 0192).
 *
 * The same dialog surface as the credentials modal. The code stays black on
 * white in the dark theme too: cameras read an inverted one badly.
 */
export function inviteQrPanel(locale: Locale): TemplateResult | typeof nothing {
  if (!shownQr) {
    return nothing;
  }
  const expires = new Intl.DateTimeFormat(locale, { dateStyle: 'long' }).format(
    new Date(shownQr.expires_at * 1000),
  );
  return html`
    <div
      class="credentials-backdrop"
      @keydown=${(event: KeyboardEvent) => {
        if (event.key === 'Escape') {
          event.preventDefault();
          closeQr();
        }
      }}
    >
      <section
        class="credentials-panel invite-qr"
        role="dialog"
        aria-modal="true"
        aria-labelledby="invite-qr-heading"
        data-testid="invite-qr"
      >
        <div class="credentials-head">
          <h2 id="invite-qr-heading">${t(locale, 'invite.qr.title')}</h2>
          <button
            type="button"
            class="credentials-close"
            data-testid="invite-qr-close"
            aria-label=${t(locale, 'titlebar.close')}
            @click=${closeQr}
          >
            ×
          </button>
        </div>
        <img
          class="invite-qr-code"
          alt=${t(locale, 'invite.qr.title')}
          src=${`data:image/svg+xml,${encodeURIComponent(shownQr.svg)}`}
        />
        <p class="credentials-body">${t(locale, 'invite.qr.body')}</p>
        <p class="credentials-body">${t(locale, 'invite.qr.expires', expires)}</p>
        <button type="button" class="copy-btn" @click=${() => void copyLink()}>
          ${lucide(P.copy, undefined, 14)}
          ${linkCopied ? t(locale, 'sidebar.copied') : t(locale, 'invite.qr.copyLink')}
        </button>
      </section>
    </div>
  `;
}

/**
 * Takes the code of a `lumepeer://` link the app was opened with, if one is
 * waiting, and puts it into the connect form (ADR 0192).
 *
 * Into the form and no further. A link can come from anybody's mail, so
 * nothing here dials, and focus is not moved to the button either: a page
 * that opens the link under somebody's typing must not have their next Enter
 * press it for them.
 */
export async function takeInviteLink(): Promise<void> {
  try {
    const invoke = await invoker();
    const code = await invoke('invite_link_take');
    if (typeof code === 'string' && code !== '') {
      arrivedCode = code;
      notify();
    }
  } catch (error) {
    // No Tauri host: there is no link to take either.
    console.error('invite_link_take failed:', describeError(error));
  }
}

/** Moves the arrived code into the field, once the field is on screen. */
function fillFromLink(): void {
  if (arrivedCode === undefined || isConnecting()) {
    return;
  }
  queueMicrotask(() => {
    const input = document.getElementById('ticket-input') as HTMLInputElement | null;
    if (input && arrivedCode !== undefined) {
      input.value = arrivedCode;
      arrivedCode = undefined;
      filledFromLink = true;
      notify();
    }
  });
}

/**
 * Tauri command failures reject with the `IpcError { code, message }` shape
 * (see commands.rs), a plain object rather than an `Error` — `String()` on
 * that yields `[object Object]` instead of the message it carries.
 */
/**
 * What to say when no code came back: the service that hosts this machine is
 * not running, or it is and could not issue one yet (ADR 0170).
 */
function inviteFailureKey(error: unknown): TranslationKey {
  const code = typeof error === 'object' && error !== null ? (error as { code?: unknown }).code : undefined;
  return code === 'HOST_SERVICE_UNREACHABLE' ? 'status.unreachable' : 'invite.createFailed';
}

/** The line under a code button whose last press produced no code. */
function inviteErrorLine(locale: Locale): TemplateResult | typeof nothing {
  return inviteError
    ? html`<p class="invite-error" role="alert" data-testid="invite-error">${t(locale, inviteError)}</p>`
    : nothing;
}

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

function syncConnectingAnimation(): void {
  if (isConnecting()) {
    connectingDots = 1;
    clearInterval(connectingTimer);
    connectingTimer = setInterval(() => {
      connectingDots = (connectingDots % CONNECTING_DOT_MAX) + 1;
      notify();
    }, CONNECTING_DOT_INTERVAL_MS);
    return;
  }
  clearInterval(connectingTimer);
  connectingTimer = undefined;
}

/** Runs one outgoing attempt, whatever supplied the target. */
async function attempt(command: string, args: unknown): Promise<void> {
  if (isConnecting()) {
    return;
  }
  connectError = undefined;
  dialing = true;
  phase = 'idle';
  syncConnectingAnimation();
  notify();
  try {
    const invoke = await invoker();
    await invoke(command, args);
    // The attempt is under way — the dial runs off the actor loop and reports
    // through `connect_status` from here (ADR 0027). Assume the wait rather
    // than waiting for the next poll, so the button never flickers back to
    // enabled in between.
    phase = 'dialing';
  } catch (error) {
    connectError = describeError(error);
    phase = 'failed';
  } finally {
    dialing = false;
    syncConnectingAnimation();
    notify();
  }
}

async function connect(ticket: string): Promise<void> {
  if (isConnecting()) {
    return;
  }
  reconnectPeer = undefined;
  guestKeyHint = false;
  filledFromLink = false;
  await attempt('invite_connect', { args: { ticket } });
}

/**
 * Dials a host the app already remembers, by its history label (§21 item 5).
 *
 * `terminal` asks that host for a shell and nothing else (ADR 0101), `files`
 * for its files and nothing else (ADR 0124): the same session and the same
 * role, dialled without the media connection, so nothing on the far side
 * encodes or sends a picture. A host already connected gets its file manager
 * opened beside the running session instead of a second dial.
 */
export async function reconnect(peer: string, surface: ConnectSurface = 'screen'): Promise<void> {
  if (isConnecting()) {
    return;
  }
  reconnectPeer = peer;
  guestKeyAsked = false;
  guestKeyHint = false;
  await attempt('history_connect', {
    args: { peer, terminal_only: surface === 'terminal', files_only: surface === 'files' },
  });
}

/**
 * Abandons the outstanding connect attempt (docs/bugs/02-connect-form.md,
 * task 3).
 *
 * Local state resets once the actor confirms the cancellation, not before —
 * the form should not claim to be idle a moment before it actually is, and
 * there is no need to wait for the next `connect_status` poll to find out.
 */
async function cancel(): Promise<void> {
  try {
    const invoke = await invoker();
    await invoke('connect_cancel');
  } catch (error) {
    console.error('connect_cancel failed:', describeError(error));
    return;
  }
  dialing = false;
  phase = 'idle';
  connectError = undefined;
  syncConnectingAnimation();
  notify();
}

/**
 * The key for the line under the form while an attempt is outstanding
 * (docs/bugs/02-connect-form.md, task 2). Falls back to the dialing wording
 * for `idle`/`dialing`/the synchronous `dialing` flag — the only two waits
 * with their own text are the ones where the far side, not this node, is
 * holding things up.
 */
function connectingStatusKey(): TranslationKey {
  if (phase === 'awaiting_consent') {
    return 'invite.connecting.awaitingConsent';
  }
  if (phase === 'awaiting_credentials') {
    return 'invite.connecting.awaitingCredentials';
  }
  return 'invite.connecting.dialing';
}

/** The message under the connect form, if there is one to show. */
function errorText(locale: Locale): string | undefined {
  if (connectError === undefined) {
    return undefined;
  }
  // A key set from a phase is localized here; anything else is the message a
  // synchronously refused IPC call already carried.
  return connectError.startsWith('invite.')
    ? t(locale, connectError as TranslationKey)
    : connectError;
}

/**
 * Sidebar block: "Your invite code" label, code box + copy, or a create
 * trigger.
 *
 * One copy affordance, not two: the code itself is plain text, selectable
 * with the mouse so it is still readable when the clipboard is unavailable,
 * and truncated by CSS with the whole of it on `title` and in the clipboard.
 * Reissuing the code retires every code handed out before it (ADR 0016), so
 * that button belongs in the settings window under a name that says so, not
 * next to Copy in the sidebar (docs/bugs/04, docs/bugs/05).
 */
export function inviteCodePanel(locale: Locale): TemplateResult {
  if (!lastCode) {
    return html`
      <p class="field-label">${t(locale, 'sidebar.inviteLabel')}</p>
      <button
        type="button"
        class="create-btn"
        ?disabled=${creatingInvite}
        @click=${() => void createInvite()}
      >
        ${t(locale, 'invite.create')}
      </button>
      ${inviteErrorLine(locale)}
    `;
  }

  return html`
    <p class="field-label">${t(locale, 'sidebar.inviteLabel')}</p>
    <p class="code-box" title=${lastCode}>${lastCode}</p>
    <button type="button" class="copy-btn" @click=${() => void copyCode()}>
      ${lucide(P.copy, undefined, 14)}
      ${copied ? t(locale, 'sidebar.copied') : t(locale, 'sidebar.copyCode')}
    </button>
    <button type="button" class="copy-btn" data-testid="invite-qr-open" @click=${() => void showQr()}>
      ${lucide(P.qrCode, undefined, 14)} ${t(locale, 'invite.qr.show')}
    </button>
    ${qrFailed
      ? html`<p class="invite-error" role="alert">${t(locale, 'invite.qr.failed')}</p>`
      : nothing}
  `;
}

/**
 * Settings-window control that revokes every invite code handed out so far
 * and issues a fresh one (docs/bugs/05-settings-window.md, task 4).
 *
 * Reuses `createInvite`/`invite_create` rather than a new command, now with
 * `renew` set: since ADR 0062 a plain call hands back the live code instead of
 * retiring it, and this is the one caller that does want the old codes dead.
 */
export function inviteRefreshPanel(locale: Locale): TemplateResult {
  return html`
    <div class="invite-refresh">
      <button
        type="button"
        class="invite-refresh-btn"
        ?disabled=${creatingInvite}
        @click=${() => void createInvite(true)}
      >
        ${t(locale, 'invite.refresh')}
      </button>
      ${inviteErrorLine(locale)}
      <p class="invite-refresh-note">${t(locale, 'invite.refresh.note')}</p>
    </div>
  `;
}

/** Main panel block: heading, subtext and the paste-a-code connect form. */
/**
 * The panel shown while this node waits for a host that went away (ADR 0084).
 *
 * Its own surface rather than a third string under the connect form, because
 * it is the one wait that is not about the far side deciding: the machine is
 * not there. It says so, says what coming back will cost — a device password,
 * not the rights this session had — and offers the one click that ends it.
 *
 * `connect_cancel` is the same call the ordinary cancel button makes; it stops
 * the wait as well as any dial in flight.
 */
function rebootWaitPanel(locale: Locale): TemplateResult {
  return html`
    <h1 class="panel-heading">${t(locale, 'reboot.waiting.title')}</h1>
    <p class="panel-subtext" role="status" aria-live="polite" data-testid="reboot-waiting">
      ${t(locale, 'reboot.waiting.body')}
    </p>
    <button type="button" class="connect-btn" @click=${() => void cancel()}>
      ${t(locale, 'reboot.waiting.cancel')}
    </button>
  `;
}

/**
 * The panel shown while this node gets a dropped session back (ADR 0089).
 *
 * Not the restart wait above: nothing here will ask for a password or a new
 * consent, and saying so is the difference. Cancel ends the attempt, and
 * connecting again after that is an ordinary new request.
 */
function resumeWaitPanel(locale: Locale): TemplateResult {
  return html`
    <h1 class="panel-heading">${t(locale, 'resume.waiting.title')}</h1>
    <p class="panel-subtext" role="status" aria-live="polite" data-testid="resume-waiting">
      ${t(locale, 'resume.waiting.body')}
    </p>
    <button type="button" class="connect-btn" @click=${() => void cancel()}>
      ${t(locale, 'resume.waiting.cancel')}
    </button>
  `;
}

export function connectPanel(locale: Locale): TemplateResult {
  const waiting = isConnecting();
  const message = errorText(locale);
  if (phase === 'waiting_for_host') {
    return rebootWaitPanel(locale);
  }
  if (phase === 'resuming') {
    return resumeWaitPanel(locale);
  }
  fillFromLink();
  return html`
    <h1 class="panel-heading">${t(locale, 'panel.heading')}</h1>
    <form
      class="connect-row"
      @submit=${(event: SubmitEvent) => {
        event.preventDefault();
        const input = (event.target as HTMLFormElement).elements.namedItem('ticket') as HTMLInputElement;
        void connect(input.value);
      }}
    >
      <label class="sr-only" for="ticket-input">${t(locale, 'invite.connectLabel')}</label>
      <input
        id="ticket-input"
        name="ticket"
        type="text"
        placeholder=${t(locale, 'invite.connectPlaceholder')}
      />
      ${waiting
        ? html`<button type="button" class="connect-btn" @click=${() => void cancel()}>
            ${t(locale, 'invite.cancel')}
          </button>`
        : html`<button type="submit" class="connect-btn">${t(locale, 'invite.connect')}</button>`}
    </form>
    ${waiting
      ? html`<p class="connect-status" role="status" aria-live="polite" data-testid="connect-status">
          ${t(locale, connectingStatusKey())}${'.'.repeat(connectingDots)}
        </p>`
      : ''}
    ${message ? html`<p class="connect-error" role="alert">${message}</p>` : ''}
    ${filledFromLink && !waiting
      ? html`<p class="connect-status" role="status" data-testid="link-filled">
          ${t(locale, 'invite.link.filled')}
        </p>`
      : ''}
    ${guestKeyHint
      ? html`<p class="connect-status" role="status" data-testid="guest-key-hint">
          ${t(locale, 'invite.newGuestKey')}
        </p>`
      : ''}
  `;
}
