// Active session indicator (design doc §15, §21).
//
// While anyone is connected this must stay visible, and revoke must be one
// click away. Peers are shown by the machine name they gave (ADR 0121) with
// the pseudonymized label as its tooltip, or by the label alone when they gave
// none: raw identities never reach the UI.
//
// A card holds what is true about a session; what can be done to it is in the
// card's menu. The exceptions are the questions a person has to answer — a
// guest asking to be recorded, a file waiting to be accepted — and the mark
// that a guest wrote something (ADR 0120), which are not settings and must
// not be one click out of sight.

import { html, svg, type TemplateResult } from 'lit-html';

import type { Locale, TranslationKey } from './i18n';
import { t } from './i18n';
import type { Role } from './consent-dialog';
import type { ConnectionStats } from './connection-quality';
import { connectionQuality } from './connection-quality';
import type { FileCommands, FileTransfers } from './file-transfers';
import { forgetThumbnail, thumbnailOf } from './peer-thumbnails';
import { askFirst } from './ask-first';
import { fileTransferPanel, tauriFileCommands } from './file-transfers';
import { peerDisplayName, peerName } from './peer-name';
import { DOT, P, lucide } from './icons';

export type SessionState = 'pending' | 'active';

/**
 * The permissions of §8.2 the host can move on a session that is already
 * running. `view` and `input` are absent on purpose: they follow the role, and
 * this window has no way to reach them.
 *
 * A session starts holding whatever its role brings — everything for full
 * control, nothing but `view` for a guest that is only watching — so there
 * are no per-grant switches on this panel any more (ADR 0054). The names stay
 * because the core still moves each one on its own.
 */
export type IndependentGrant =
  | 'clipboard_read'
  | 'clipboard_write'
  | 'file_transfer'
  | 'recording'
  | 'display_mode'
  | 'secure_desktop'
  | 'secure_desktop_input'
  | 'tunnel'
  | 'terminal';

export interface SessionStatus {
  peer_label: string;
  /**
   * What the guest said its machine is called, and the operating system it
   * runs (ADR 0121). Absent until it has said so, and from a guest too old
   * to: the card then shows the label, as it always did.
   */
  device_name?: string | null;
  device_os?: string | null;
  role: Role;
  input: boolean;
  state: SessionState;
  clipboard_read: boolean;
  clipboard_write: boolean;
  file_transfer: boolean;
  recording: boolean;
  display_mode: boolean;
  /**
   * Whether a recording is being written right now (§17).
   *
   * Not the same as `recording`, which is only permission. The indicator both
   * sides must show hangs off this one.
   */
  recording_active: boolean;
  /** Whether this guest asked to be recorded and is still waiting (§17). */
  record_request: boolean;
  /**
   * Whether this guest may see the host's secure desktop (UAC prompt, lock
   * screen, fast user switch) instead of the honest "can't see this" message
   * (ADR 0049). Carried by full control, absent from every lesser role.
   */
  secure_desktop: boolean;
  /**
   * Whether this guest may inject input into the host's secure desktop — click
   * the UAC prompt, type into the lock screen (ADR 0057). Unlike every other
   * grant it is carried by no role, not even full control, so the switch below
   * is the only way it ever turns on.
   */
  secure_desktop_input: boolean;
  /**
   * Whether this guest is, right now, actually seeing it. Not the same as
   * `secure_desktop`, which is only permission — the host's non-removable
   * indicator hangs off this one, the same way the recording dot hangs off
   * `recording_active` rather than `recording`.
   */
  secure_desktop_active: boolean;
  /**
   * Whether this guest may forward TCP connections into the host's own
   * network (ADR 0078).
   *
   * Permission only, and half a decision: which addresses it may reach is a
   * separate list the host writes one entry at a time, and this flag with an
   * empty list reaches nothing.
   */
  tunnel: boolean;
  /**
   * Whether this guest may start a shell on this host (ADR 0079).
   *
   * Permission only. `input` does not imply it and it does not imply `input`:
   * a host that handed over the keyboard can watch what happens on its own
   * screen, and a shell is not on the screen.
   */
  terminal: boolean;
  /**
   * Whether this guest has a shell running right now. Not the same as
   * `terminal`, which is only permission — the host's non-removable indicator
   * hangs off this one, the same way the recording dot hangs off
   * `recording_active`.
   */
  terminal_active: boolean;
  /**
   * Whether this guest came for a shell and nothing else (ADR 0131): a
   * terminal session, which holds no picture and no input whatever `role`
   * says and runs beside the one guest in control. On a pending row it is
   * what the consent dialog asks about.
   */
  terminal_only: boolean;
  /**
   * Whether this guest wrote in the chat and nobody here has opened it yet.
   * Kept by the actor rather than by this window, so the session bar and the
   * main window agree on it and opening the drawer clears it for both.
   */
  chat_unread: boolean;
}

/**
 * How long the "clipboard synced" note stays up after a payload arrives.
 *
 * Long enough to be noticed between two one-second polls, short enough that
 * the row does not keep claiming something that happened a minute ago.
 */
export const CLIPBOARD_NOTE_MS = 4000;

/**
 * One row of `connection_history` (§21 punch-list item 5): a host this device
 * has connected to before, and can go back to.
 *
 * The invite code behind the row stays in Rust — clicking it names the host by
 * label and the actor looks the code up (§13).
 */
export interface HistoryEntry {
  peer_label: string;
  /**
   * What the host said its machine is called the last time it admitted this
   * device, and its operating system (ADR 0121); absent for a host too old to
   * say.
   */
  device_name?: string | null;
  device_os?: string | null;
  role: Role;
  /**
   * Unix seconds this row was last written — a connect or a disconnect,
   * whichever happened most recently (docs/bugs/03-connection-list.md,
   * task 4).
   */
  last_seen_at: number;
  /**
   * Whether this device has a password saved for that host (§8; ADR 0033),
   * so the row can offer to forget it. Never the password itself.
   */
  has_password?: boolean;
  /**
   * Whether this node may answer that host's password request with the saved
   * password, without asking, when it comes back (ADR 0084; ADR 0106 §3).
   *
   * Its own decision, and nothing else sets it: connecting to a host, being
   * granted a role and saving its password all leave it alone. Forgetting the
   * password withdraws it (ADR 0106, amendment of 2026-11-28). Optional so a
   * row from an older answer reads as "no", which is the safe direction.
   */
  trusted?: boolean;
  /** Whether this node knows how to wake that host while it sleeps (ADR 0193). */
  can_wake?: boolean;
  /**
   * Whether that host answered the last time this node reached for it — a
   * presence check or a connect (ADR 0127). `null` until something has
   * asked, and optional so an older answer draws no dot rather than a wrong
   * one.
   */
  online?: boolean | null;
}

async function revoke(peer: string): Promise<void> {
  const { invoke } = await import('@tauri-apps/api/core');
  await invoke('session_revoke', { args: { peer } });
}

/**
 * Switches signing in to a remembered host without asking on or off
 * (ADR 0084; ADR 0106 §3).
 *
 * Widens nothing on the far side: what comes back is a new session that host
 * decides from scratch. What it permits is answering the host's password
 * request with the saved password, from here, without a person being asked.
 */
async function setAutoReconnect(peer: string, trusted: boolean): Promise<void> {
  const { invoke } = await import('@tauri-apps/api/core');
  await invoke('history_set_trusted', { args: { peer, trusted } });
}

/** Forgets a remembered host (docs/bugs/03-connection-list.md, task 5). */
async function forgetHistory(peer: string): Promise<void> {
  const { invoke } = await import('@tauri-apps/api/core');
  await invoke('history_remove', { args: { peer } });
}

/**
 * Drops the saved device password for one host without deleting its row.
 *
 * Removing the row does this as well; this is for the case where the host is
 * still worth keeping in the list but signing in unasked is not.
 */
async function forgetPassword(peer: string): Promise<void> {
  const { invoke } = await import('@tauri-apps/api/core');
  await invoke('history_forget_password', { args: { peer } });
}

/**
 * What "check connection" found for one remembered host (ADR 0167), as
 * `history_check` answers it.
 */
export interface HostCheck {
  /** `dialing`: this node is connecting to that host right now, so no check ran. */
  outcome: 'online' | 'offline' | 'dialing';
  /** Round trip of the path that answered, in milliseconds; `null` when nothing did. */
  rtt_ms: number | null;
  /** The path carrying packets: never `mixed`. */
  path: 'direct' | 'relay' | 'unknown';
  transport: 'iroh' | 'obfuscated' | null;
}

/**
 * How long a check's answer stays on its card: long enough to read, short
 * enough that the card never shows a round trip from a while ago as today's.
 */
export const HOST_CHECK_SHOWN_MS = 60_000;

/**
 * Checks running, and answers still shown, by host label — `failed` when the
 * check itself could not run. `at` is when the answer came, or when a running
 * check started.
 *
 * Here rather than in a caller's variable because the panel is rebuilt every
 * second and a check outlives many of those; an offline answer takes the
 * whole dial plan's attempts.
 */
const hostChecks = new Map<string, { answer: HostCheck | 'running' | 'failed'; at: number }>();

/** Checks one remembered host (ADR 0167). The host is asked for nothing. */
async function checkHost(peer: string): Promise<HostCheck> {
  const { invoke } = await import('@tauri-apps/api/core');
  return (await invoke('history_check', { args: { peer } })) as HostCheck;
}

/**
 * How long a woken host is waited for (ADR 0193). A machine wakes within
 * seconds, and its network, its Lumepeer and the check that finds them take
 * the rest.
 */
export const HOST_WAKE_WAIT_MS = 90_000;

/** Pause between two checks of a host that is being woken. */
const HOST_WAKE_POLL_MS = 2_000;

/**
 * Hosts being woken, and how it ended, by host label; kept here and shown for
 * as long as an answered check is, for the same reasons as `hostChecks`.
 */
const hostWakes = new Map<string, { state: 'running' | 'woke' | 'silent' | 'unsent'; at: number }>();

const WAKE_TEXT = {
  running: 'history.wake.running',
  woke: 'history.wake.woke',
  silent: 'history.wake.silent',
  unsent: 'history.wake.unsent',
} as const;

/**
 * Sends the wake-up packets and waits for the host to answer a check. The
 * checks start at once: another node that was asked for help may take longer
 * to answer than the host takes to wake from the first packet.
 */
async function wakeHost(peer: string): Promise<'woke' | 'silent' | 'unsent'> {
  const { invoke } = await import('@tauri-apps/api/core');
  const until = Date.now() + HOST_WAKE_WAIT_MS;
  let unsent = false;
  void (invoke('history_wake', { args: { peer } }) as Promise<boolean>).then(
    (sent) => {
      unsent = !sent;
    },
    (error: unknown) => {
      console.error('history_wake failed:', error);
      unsent = true;
    },
  );
  while (Date.now() < until) {
    await new Promise((resolve) => setTimeout(resolve, HOST_WAKE_POLL_MS));
    if (unsent) {
      return 'unsent';
    }
    const check = await checkHost(peer);
    if (check.outcome === 'online') {
      return 'woke';
    }
  }
  return 'silent';
}

/** Wakes one host and re-polls when that starts and when it is over. */
function startHostWake(peer: string, onChange: () => void): void {
  hostWakes.set(peer, { state: 'running', at: Date.now() });
  onChange();
  void wakeHost(peer)
    .catch((error: unknown): 'unsent' => {
      console.error('waking a host failed:', error);
      return 'unsent';
    })
    .then((state) => {
      hostWakes.set(peer, { state, at: Date.now() });
      onChange();
    });
}

/**
 * The wake button of a host that is offline and said how to wake it, and the
 * line it leaves (ADR 0193). On the card rather than in its menu: for a host
 * that is off, it is the one thing to do.
 */
function hostWakeRow(entry: HistoryEntry, name: string, locale: Locale, onRefresh: () => void): TemplateResult | '' {
  const peer = entry.peer_label;
  const wake = hostWakes.get(peer);
  const running = wake?.state === 'running';
  const note = wake !== undefined && (running || Date.now() - wake.at < HOST_CHECK_SHOWN_MS) ? wake.state : null;
  const offered = !running && entry.online === false && entry.can_wake === true;
  if (note === null && !offered) {
    return '';
  }
  return html`
    <div class="peer-card-status">
      ${note === null
        ? ''
        : html`<span class="host-check-note" role="status" data-testid="history-wake-result" data-outcome=${note}
            >${t(locale, WAKE_TEXT[note])}</span
          >`}
      ${offered
        ? html`<button
            type="button"
            class="host-wake"
            data-testid="history-wake"
            title=${t(locale, 'history.wake.hint')}
            aria-label=${`${t(locale, 'history.wake')}: ${name}`}
            @click=${() => startHostWake(peer, onRefresh)}
          >
            ${t(locale, 'history.wake')}
          </button>`
        : ''}
    </div>
  `;
}

/** Runs one check and re-polls once it starts and once it answers, whatever it answered. */
function startHostCheck(peer: string, onChange: () => void): void {
  hostChecks.set(peer, { answer: 'running', at: Date.now() });
  onChange();
  void checkHost(peer).then(
    (answer) => {
      hostChecks.set(peer, { answer, at: Date.now() });
      onChange();
    },
    (error: unknown) => {
      console.error('history_check failed:', error);
      hostChecks.set(peer, { answer: 'failed', at: Date.now() });
      onChange();
    },
  );
}

/** One check's answer in words: "Online · 42 ms · Direct". */
function hostCheckText(answer: HostCheck, locale: Locale): string {
  if (answer.outcome === 'dialing') {
    return t(locale, 'history.check.dialing');
  }
  if (answer.outcome === 'offline') {
    return t(locale, 'connections.offline');
  }
  const path =
    answer.transport === 'obfuscated'
      ? t(locale, 'quality.path.obfuscated')
      : answer.path === 'unknown'
        ? null
        : t(locale, answer.path === 'direct' ? 'quality.path.direct' : 'quality.path.relay');
  return [
    t(locale, 'connections.online'),
    answer.rtt_ms === null ? null : t(locale, 'quality.ms', String(answer.rtt_ms)),
    path,
  ]
    .filter((part) => part !== null)
    .join(' · ');
}

/** The line a check leaves on its card, while it runs and for a minute after. */
function hostCheckNote(peer: string, locale: Locale): TemplateResult | '' {
  const check = hostChecks.get(peer);
  if (check === undefined || (check.answer !== 'running' && Date.now() - check.at >= HOST_CHECK_SHOWN_MS)) {
    return '';
  }
  const { answer } = check;
  const text =
    answer === 'running'
      ? t(locale, 'history.check.running')
      : answer === 'failed'
        ? t(locale, 'history.check.failed')
        : hostCheckText(answer, locale);
  return html`
    <div class="peer-card-status">
      <span
        class="host-check-note"
        role="status"
        data-testid="history-check-result"
        data-outcome=${typeof answer === 'string' ? answer : answer.outcome}
        >${text}</span
      >
    </div>
  `;
}

/**
 * Moves one independent grant on a running session (§8.2).
 *
 * The host no longer has a switch per grant: a session starts with exactly
 * what its role brings (`Grants::from_role`), so the only place left that
 * changes one is the record request below, where saying "allow" to a guest
 * that asked to be recorded is the host granting `recording` in the same
 * press. Nothing is toggled locally either way — the core decides, and
 * `onChange` re-polls for what it decided.
 */
async function setGrant(peer: string, grant: IndependentGrant, allowed: boolean): Promise<void> {
  const { invoke } = await import('@tauri-apps/api/core');
  await invoke('session_set_grant', { args: { peer, grant, allowed } });
}

/**
 * Starts or stops the recording of `peer` (§17).
 *
 * Answers with the file the *actor* chose. The webview never names a path:
 * where this machine writes is not a decision the untrusted view layer takes
 * (§2.3), so the path only ever travels outwards, to be shown.
 */
async function toggleRecording(peer: string, on: boolean): Promise<string | null> {
  const { invoke } = await import('@tauri-apps/api/core');
  return (await invoke('recording_toggle', { args: { peer, on } })) as string | null;
}

/**
 * Runs one recording change and re-polls, whatever the core answered.
 *
 * Refused, or the session ended between poll and press: the re-poll is what
 * keeps a control from claiming something the core did not do.
 */
function recordingChange(
  peer: string,
  onChange: () => void,
  onPath: (peer: string, path: string | null) => void,
): (promise: Promise<string | null>) => void {
  return (promise) => {
    void promise.then(
      (next) => {
        onPath(peer, next);
        onChange();
      },
      (error: unknown) => {
        console.error('recording_toggle failed:', error);
        onChange();
      },
    );
  };
}

/**
 * Starting and stopping the recording of one active session (§17), as an item
 * of the card's menu.
 *
 * Unreachable without the `recording` grant: the host turns the permission on
 * first and records second, and nothing here can skip that order. Whether a
 * recording is running is not said here but on the card, where the indicator
 * both sides must see cannot be folded away.
 */
function recordingMenuItem(
  session: SessionStatus,
  locale: Locale,
  onChange: () => void,
  onPath: (peer: string, path: string | null) => void,
): TemplateResult {
  const peer = session.peer_label;
  const running = session.recording_active;
  const change = recordingChange(peer, onChange, onPath);
  return html`
    <button
      type="button"
      class="peer-menu-item peer-menu-record ${running ? 'is-recording' : ''}"
      role="menuitem"
      data-testid="record-toggle"
      ?disabled=${!session.recording}
      title=${session.recording ? '' : t(locale, 'status.recording.needsGrant')}
      @click=${(event: Event) => {
        closeMenu(event);
        change(toggleRecording(peer, !running));
      }}
    >
      ${t(locale, running ? 'status.recording.stop' : 'status.recording.start')}
    </button>
  `;
}

/** What the session host can be asked to put to the person at this machine. */
export type Widening = 'control' | 'secure_desktop_input' | 'trust_device';

/**
 * Asks the Lumepeer service to show its own dialog about `widening` for
 * `peer` (ADR 0169 §5; pack 04). Grants nothing: the yes is the person's, in
 * a system window this one cannot press.
 */
async function askHost(peer: string, widening: Widening): Promise<void> {
  const { invoke } = await import('@tauri-apps/api/core');
  await invoke('session_ask_host', { args: { peer, widening } });
}

/**
 * While the service hosts this machine, the menu's ways to give a running
 * session more: each puts the service's dialog up, and only what is worth
 * asking is offered — control to a guest that is watching, administrator
 * prompts to one in control without them, and saving any guest's device.
 */
function askHostItems(session: SessionStatus, locale: Locale): TemplateResult[] {
  const peer = session.peer_label;
  const screen = !session.terminal_only;
  const asks: [Widening, TranslationKey][] = [];
  if (screen && session.role !== 'full_control') {
    asks.push(['control', 'status.askHost.control']);
  }
  if (screen && session.input && !session.secure_desktop_input) {
    asks.push(['secure_desktop_input', 'status.askHost.secureDesktopInput']);
  }
  asks.push(['trust_device', 'status.askHost.trustDevice']);
  return asks.map(
    ([widening, key]) => html`
      <button
        type="button"
        class="peer-menu-item peer-menu-ask-host"
        role="menuitem"
        data-widening=${widening}
        @click=${(event: Event) => {
          closeMenu(event);
          void askHost(peer, widening).catch((error: unknown) => {
            console.error('asking the service failed:', error);
          });
        }}
      >
        ${t(locale, key)}
      </button>
    `,
  );
}

/** The recording indicator (§17): on while the core says a recording runs. */
function recordingIndicator(
  session: SessionStatus,
  locale: Locale,
  path: string | undefined,
): TemplateResult | '' {
  if (!session.recording_active) {
    return '';
  }
  return html`
    <span class="recording-indicator" role="status" data-testid="recording-indicator">
      <span class="recording-dot" aria-hidden="true"></span>${t(locale, 'status.recording.on')}
    </span>
    ${path
      ? html`<span class="recording-path" data-testid="recording-path" title=${path}
          >${path.split(/[\\/]/).pop() ?? path}</span
        >`
      : ''}
  `;
}

/**
 * A guest waiting to be recorded (§17): a question for the person at this
 * machine, so it sits on the card rather than in the menu. Saying yes grants
 * `recording` and starts it in the same press; never auto-answered.
 */
function recordRequest(
  session: SessionStatus,
  locale: Locale,
  onChange: () => void,
  onPath: (peer: string, path: string | null) => void,
): TemplateResult | '' {
  const peer = session.peer_label;
  const change = recordingChange(peer, onChange, onPath);
  return session.record_request
    ? html`
        <div class="record-request" role="status" data-testid="record-request">
          <span>${t(locale, 'status.recording.requested', peerDisplayName(session))}</span>
          <button
            type="button"
            class="record-allow"
            data-testid="record-allow"
            @click=${() =>
              change(
                (session.recording
                  ? Promise.resolve()
                  : setGrant(peer, 'recording', true)
                ).then(() => toggleRecording(peer, true)),
              )}
          >
            ${t(locale, 'status.recording.allow')}
          </button>
          <button
            type="button"
            class="record-deny"
            data-testid="record-deny"
            @click=${() => change(toggleRecording(peer, false))}
          >
            ${t(locale, 'status.recording.decline')}
          </button>
        </div>
      `
    : '';
}

/**
 * The secure-desktop indicator (ADR 0049, §17-equivalent).
 *
 * No settings switch hides this: while a guest is actually seeing the
 * secure desktop, the host sees that it is happening, exactly as the
 * recording indicator above cannot be turned off while a recording runs.
 * There is no start/stop button here — unlike recording, showing the
 * secure desktop is not something the host presses a button for; it
 * happens on its own, on a session that already holds the grant, whenever
 * capture on that host gets stuck behind one.
 */
function secureDesktopIndicator(session: SessionStatus, locale: Locale): TemplateResult | '' {
  return session.secure_desktop_active
    ? html`<span class="secure-desktop-indicator" role="status" data-testid="secure-desktop-indicator">
        <span class="secure-desktop-dot" aria-hidden="true"></span>${t(locale, 'status.secureDesktop.active')}
      </span>`
    : '';
}

/**
 * The terminal indicator (ADR 0079 decision 3).
 *
 * A terminal is the one capability with no picture attached to it: an
 * operator watching the screen can see a guest type, and cannot see a shell.
 * So while one is running the host is told, on the session's own row and on
 * the always-on-top bar, and no setting switches either off — exactly as the
 * recording dot and the secure-desktop dot cannot be switched off while what
 * they are about is happening. It hangs off `terminal_active` rather than the
 * grant, because permission is not what is worth interrupting somebody for.
 */
function terminalIndicator(session: SessionStatus, locale: Locale): TemplateResult | '' {
  return session.terminal_active
    ? html`<span class="terminal-indicator" role="status" data-testid="terminal-indicator">
        <span class="terminal-dot" aria-hidden="true"></span>${t(locale, 'status.terminal.active')}
      </span>`
    : '';
}

const MINUTE_SECS = 60;
const HOUR_SECS = 60 * MINUTE_SECS;
const DAY_SECS = 24 * HOUR_SECS;

/**
 * Coarse "how long ago" for a history row; exact enough for a sidebar list.
 *
 * Worded as "last seen", not "ended": a row is written at connect time now,
 * not only at disconnect (docs/bugs/03-connection-list.md, task 4), so a
 * value from a session still in progress must not claim the session ended.
 */
function relativeTime(lastSeenAtUnix: number, locale: Locale): string {
  const elapsed = Math.max(0, Date.now() / 1000 - lastSeenAtUnix);
  if (elapsed < MINUTE_SECS) {
    return t(locale, 'status.lastSeenJustNow');
  }
  if (elapsed < HOUR_SECS) {
    return t(locale, 'status.lastSeenMinutesAgo', String(Math.floor(elapsed / MINUTE_SECS)));
  }
  if (elapsed < DAY_SECS) {
    return t(locale, 'status.lastSeenHoursAgo', String(Math.floor(elapsed / HOUR_SECS)));
  }
  return t(locale, 'status.lastSeenDaysAgo', String(Math.floor(elapsed / DAY_SECS)));
}

const roleKey: Record<Role, 'status.role.viewOnly' | 'status.role.controlLimited' | 'status.role.fullControl'> = {
  view_only: 'status.role.viewOnly',
  control_limited: 'status.role.controlLimited',
  full_control: 'status.role.fullControl',
};

/**
 * What a session's row calls it: its role, or — for a guest that came for a
 * shell alone (ADR 0131) — that, since the role its invite named is not what
 * it holds.
 */
export function sessionRoleKey(session: SessionStatus): TranslationKey {
  return session.terminal_only ? 'status.role.terminal' : roleKey[session.role];
}

/**
 * The picture of a remembered host, or the glyph that stands in until a
 * session has been watched long enough to take one (ADR 0094;
 * `peer-thumbnails.ts`).
 *
 * A screen rather than an operating-system logo on purpose: which machine
 * this is, is a thing people recognize by what was on it, and the logo of an
 * OS is the one fact every row would have in common. The OS goes beside the
 * name instead (ADR 0121).
 */
function peerThumbnail(host: string, locale: Locale): TemplateResult {
  const image = thumbnailOf(host);
  return html`
    <span class="peer-thumb" data-testid="peer-thumb">
      ${image === null
        ? html`
            ${lucide(P.monitor, 'peer-thumb-glyph', 32)}
          `
        : html`<img class="peer-thumb-image" src=${image} alt=${t(locale, 'connections.preview')} />`}
    </span>
  `;
}

/** The words for a remembered host's presence, or `null` while nothing has asked (ADR 0127). */
function presenceLabel(online: boolean | null | undefined, locale: Locale): string | null {
  if (online === null || online === undefined) {
    return null;
  }
  return t(locale, online ? 'connections.online' : 'connections.offline');
}

/**
 * The dot beside a remembered host's name: green when the host answered the
 * last time this node reached for it, red when it did not, and the grey of
 * "not connected" before anything has asked (ADR 0127) — a red dot on a host
 * nobody has checked would be a claim with no evidence.
 */
function presenceDot(online: boolean | null | undefined, locale: Locale): TemplateResult {
  const state = online === true ? 'online' : online === false ? 'offline' : 'idle';
  return html`<span
    class="peer-dot"
    data-testid="presence-dot"
    data-state=${state}
    title=${presenceLabel(online, locale) ?? t(locale, 'connections.idle')}
  ></span>`;
}

/** Closes the menu the pressed item belongs to, whatever the item then does. */
function closeMenu(event: Event): void {
  (event.currentTarget as HTMLElement | null)?.closest('details.peer-menu')?.removeAttribute('open');
}

/**
 * The card's overflow menu: the three dots, and everything this row can do.
 *
 * A `<details>` rather than a hand-rolled popup because this panel re-renders
 * every second — anything whose openness lived in a template variable would
 * shut itself while being read. The browser owns the `open` attribute, and
 * lit-html leaves attributes it does not bind alone.
 */
function peerMenu(label: string, locale: Locale, items: (TemplateResult | '')[]): TemplateResult {
  return html`
    <details class="peer-menu" data-testid="peer-menu">
      <summary
        class="peer-menu-btn"
        aria-haspopup="menu"
        aria-label=${`${t(locale, 'connections.actions')}: ${label}`}
        title=${t(locale, 'connections.actions')}
      >
        ${lucide(P.ellipsisVertical, undefined, 16)}
      </summary>
      <div class="peer-menu-list" role="menu">${items}</div>
    </details>
  `;
}

/**
 * What a dial to a remembered host opens: its screen, a shell and nothing
 * else (ADR 0101), or its files and nothing else (ADR 0124). The last two
 * never open the media connection, so the host encodes nothing.
 */
export type ConnectSurface = 'screen' | 'terminal' | 'files';

export function sessionStatus(
  sessions: SessionStatus[],
  locale: Locale,
  onRefresh: () => void = () => {},
  history: HistoryEntry[] = [],
  /** Dials a remembered host again, for the surface named. */
  onReconnect: (peer: string, surface?: ConnectSurface) => void = () => {},
  reconnectDisabled = false,
  onOpenChat: (peer: string) => void = () => {},
  /**
   * When each peer last synced a clipboard, in `Date.now()` milliseconds.
   *
   * The *fact* only. §15 keeps clipboard content out of the audit log and out
   * of telemetry, and a panel that is always on screen is neither of those but
   * is read by whoever walks past the machine — so the content stays where it
   * belongs, on the clipboard.
   */
  clipboardSyncedAt: ReadonlyMap<string, number> = new Map(),
  /** Offers and transfers as the last `file_transfers` poll reported them. */
  files: FileTransfers = { offers: [], transfers: [] },
  /** How the file panel reaches the actor; injectable for tests. */
  fileCommands: FileCommands = tauriFileCommands,
  /**
   * Where each running recording is being written, by peer label.
   *
   * Filled from what the actor answered when the recording started — the path
   * is chosen in Rust and only shown here, never the other way round (§2.3).
   */
  recordingPaths: ReadonlyMap<string, string> = new Map(),
  /** Told the path of a recording that just started, or `null` when one stopped. */
  onRecordingPath: (peer: string, path: string | null) => void = () => {},
  /**
   * Renders the "save this device" control for an active session, so a host
   * can put a guest it recognises into the address book (§8; ADR 0034).
   *
   * Saving trusts the device (ADR 0120): the host pressing it is the host
   * naming the device in advance. Withdrawing that is one untick on the
   * address-book panel, and having merely connected is still never a path to
   * a permission (§2.1).
   */
  saveDevice: (peer: string) => TemplateResult | '' = () => '',
  /**
   * What each live connection's link actually looks like, by peer label
   * (§18; ADR 0026).
   *
   * Measured, never configured, and absent rather than zeroed while nothing
   * has measured it: a session with no row here simply shows no pill.
   */
  connectionStats: ReadonlyMap<string, ConnectionStats> = new Map(),
  /**
   * Whether the Lumepeer service, not this window, hosts this machine
   * (ADR 0169). Its channel can end a session and take a grant away, never
   * give one, so the record request — a yes that grants `recording` — is not
   * offered here, and "save this device" becomes asking the service to put
   * its own dialog up (pack 04), beside asking it about control.
   */
  decidedByHost = false,
): TemplateResult {
  const empty = sessions.length === 0 && history.length === 0;
  return html`
    <div class="connections-header">
      <h2>${t(locale, 'connections.header')}</h2>
    </div>
    ${empty
      ? html`
          <div class="empty-state" aria-live="polite">
            <div class="empty-icon-circle" aria-hidden="true">
              ${lucide(P.monitor, undefined, 24)}
            </div>
            <p class="empty-title">${t(locale, 'connections.emptyTitle')}</p>
            <p class="empty-subtext">${t(locale, 'connections.emptySubtext')}</p>
          </div>
        `
      : html`
          <ul class="connections-list connections-grid" aria-live="polite">
            ${sessions.map((session) => {
              const peer = session.peer_label;
              const name = peerDisplayName(session);
              const active = session.state === 'active';
              const clipboardSynced = Date.now() - (clipboardSyncedAt.get(peer) ?? 0) < CLIPBOARD_NOTE_MS;
              // What is true about the session right now, in one wrapping row
              // under its name; the row is left out when there is nothing to
              // say, so a quiet session is a quiet card.
              const hasStatus =
                clipboardSynced ||
                (active &&
                  (connectionStats.has(peer) ||
                    session.recording_active ||
                    session.secure_desktop_active ||
                    session.terminal_active));
              // Files appear once there is something to accept or to watch;
              // sending needs no control of its own (copying is sending).
              const hasFiles =
                files.offers.some((offer) => offer.peer_label === peer) ||
                files.transfers.some((row) => row.peer_label === peer);
              return html`
                <li class="peer-card" data-testid="session-card">
                  <div class="peer-card-face">
                    ${peerThumbnail('', locale)}
                    <span class="peer-card-caption">
                      <span class="peer-meta">${t(locale, sessionRoleKey(session))}</span>
                      <span class="peer-meta"
                        >${session.input ? t(locale, 'status.inputOn') : t(locale, 'status.inputOff')}</span
                      >
                    </span>
                  </div>
                  <div class="peer-card-foot">
                    <span
                      class="peer-dot"
                      data-state=${active ? 'live' : 'pending'}
                      title=${t(locale, active ? 'connections.live' : 'connections.idle')}
                    ></span>
                    ${peerName(session, locale)}
                    ${active && session.chat_unread
                      ? html`<button
                          type="button"
                          class="chat-unread-btn"
                          data-testid="chat-unread"
                          aria-label=${`${t(locale, 'toolbar.chat.unread')}: ${name}`}
                          title=${t(locale, 'toolbar.chat.unread')}
                          @click=${() => onOpenChat(peer)}
                        >
                          ${lucide(svg`${P.messageSquare}${DOT}`, undefined, 16)}
                        </button>`
                      : ''}
                    ${peerMenu(name, locale, [
                      active
                        ? html`
                            <button
                              type="button"
                              class="peer-menu-item chat-open-btn"
                              role="menuitem"
                              aria-label=${`${t(locale, 'chat.open')}: ${name}`}
                              @click=${(event: Event) => {
                                closeMenu(event);
                                onOpenChat(peer);
                              }}
                            >
                              ${t(locale, 'chat.open')}
                            </button>
                          `
                        : '',
                      active ? recordingMenuItem(session, locale, onRefresh, onRecordingPath) : '',
                      active && !decidedByHost
                        ? html`<span class="peer-menu-item" role="menuitem">${saveDevice(peer)}</span>`
                        : '',
                      ...(active && decidedByHost ? askHostItems(session, locale) : []),
                      html`
                        <button
                          type="button"
                          class="peer-menu-item is-destructive revoke-btn"
                          role="menuitem"
                          @click=${(event: Event) => {
                            closeMenu(event);
                            void revoke(peer);
                          }}
                        >
                          ${t(locale, 'status.revoke')}
                        </button>
                      `,
                    ])}
                  </div>
                  ${hasStatus
                    ? html`
                        <div class="peer-card-status" data-testid="session-status-row">
                          ${active ? connectionQuality(connectionStats.get(peer), locale) : ''}
                          ${active ? recordingIndicator(session, locale, recordingPaths.get(peer)) : ''}
                          ${active ? secureDesktopIndicator(session, locale) : ''}
                          ${active ? terminalIndicator(session, locale) : ''}
                          ${clipboardSynced
                            ? html`<span class="clipboard-note" role="status" data-testid="clipboard-note"
                                >${t(locale, 'status.clipboardSynced')}</span
                              >`
                            : ''}
                        </div>
                      `
                    : ''}
                  ${active && !decidedByHost ? recordRequest(session, locale, onRefresh, onRecordingPath) : ''}
                  ${active && session.file_transfer && hasFiles
                    ? fileTransferPanel(peer, files, locale, fileCommands, onRefresh)
                    : ''}
                </li>
              `;
            })}
            ${history.map((entry) => {
              const name = peerDisplayName(entry);
              return html`
                <li class="peer-card history-row" data-testid="history-card">
                  <button
                    type="button"
                    class="peer-card-face history-reconnect"
                    ?disabled=${reconnectDisabled}
                    title=${t(locale, 'status.reconnect')}
                    aria-label=${[`${t(locale, 'status.reconnect')}: ${name}`, presenceLabel(entry.online, locale)]
                      .filter((part) => part !== null)
                      .join(', ')}
                    @click=${() => onReconnect(entry.peer_label)}
                  >
                    ${peerThumbnail(entry.peer_label, locale)}
                    <span class="peer-card-caption">
                      <span class="peer-meta">${t(locale, roleKey[entry.role])}</span>
                      <span class="peer-meta history-ended">${relativeTime(entry.last_seen_at, locale)}</span>
                    </span>
                  </button>
                  <div class="peer-card-foot">
                    ${presenceDot(entry.online, locale)} ${peerName(entry, locale)}
                    ${peerMenu(name, locale, [
                      html`
                        <button
                          type="button"
                          class="peer-menu-item peer-menu-connect"
                          role="menuitem"
                          ?disabled=${reconnectDisabled}
                          @click=${(event: Event) => {
                            closeMenu(event);
                            onReconnect(entry.peer_label);
                          }}
                        >
                          ${t(locale, 'status.reconnect')}
                        </button>
                      `,
                      html`
                        <button
                          type="button"
                          class="peer-menu-item peer-menu-connect-terminal"
                          role="menuitem"
                          data-testid="history-connect-terminal"
                          ?disabled=${reconnectDisabled || entry.role !== 'full_control'}
                          title=${entry.role === 'full_control'
                            ? ''
                            : t(locale, 'status.reconnectTerminal.needsFullControl')}
                          @click=${(event: Event) => {
                            closeMenu(event);
                            onReconnect(entry.peer_label, 'terminal');
                          }}
                        >
                          ${t(locale, 'status.reconnectTerminal')}
                        </button>
                      `,
                      // Not gated on the role, unlike the terminal: file
                      // browsing is a grant of its own the host can give any
                      // role, and the file manager says so itself when it
                      // was not given (ADR 0124).
                      html`
                        <button
                          type="button"
                          class="peer-menu-item peer-menu-open-files"
                          role="menuitem"
                          data-testid="history-open-files"
                          ?disabled=${reconnectDisabled}
                          @click=${(event: Event) => {
                            closeMenu(event);
                            onReconnect(entry.peer_label, 'files');
                          }}
                        >
                          ${t(locale, 'fileManager.heading')}
                        </button>
                      `,
                      html`
                        <button
                          type="button"
                          class="peer-menu-item history-check"
                          role="menuitem"
                          data-testid="history-check"
                          ?disabled=${reconnectDisabled || hostChecks.get(entry.peer_label)?.answer === 'running'}
                          title=${t(locale, 'history.check.hint')}
                          @click=${(event: Event) => {
                            closeMenu(event);
                            startHostCheck(entry.peer_label, onRefresh);
                          }}
                        >
                          ${t(locale, 'history.check')}
                        </button>
                      `,
                      // Only next to a saved password: the flag decides
                      // nothing else, and forgetting the password withdraws it
                      // (ADR 0106, amendment of 2026-11-28).
                      entry.has_password === true
                        ? html`
                            <label
                              class="peer-menu-item history-autoreconnect"
                              role="menuitem"
                              title=${t(locale, 'history.autoReconnect.hint')}
                              data-testid="history-auto-reconnect"
                            >
                              <input
                                type="checkbox"
                                .checked=${entry.trusted === true}
                                aria-label=${`${t(locale, 'history.autoReconnect')}: ${name}`}
                                @change=${(event: Event) => {
                                  const on = (event.target as HTMLInputElement).checked;
                                  void setAutoReconnect(entry.peer_label, on).then(onRefresh, (error: unknown) => {
                                    console.error('history_set_trusted failed:', error);
                                    onRefresh();
                                  });
                                }}
                              />
                              <span>${t(locale, 'history.autoReconnect')}</span>
                            </label>
                          `
                        : '',
                      entry.has_password
                        ? html`<button
                            type="button"
                            class="peer-menu-item history-forget-password"
                            role="menuitem"
                            title=${t(locale, 'history.forgetPassword.hint')}
                            aria-label=${`${t(locale, 'history.forgetPassword')}: ${name}`}
                            @click=${(event: Event) => {
                              closeMenu(event);
                              void askFirst(t(locale, 'history.forgetPassword.confirm', name)).then((yes) => {
                                if (!yes) {
                                  return;
                                }
                                void forgetPassword(entry.peer_label).then(onRefresh, (error: unknown) => {
                                  console.error('history_forget_password failed:', error);
                                  onRefresh();
                                });
                              });
                            }}
                          >
                            ${t(locale, 'history.forgetPassword')}
                          </button>`
                        : '',
                      html`
                        <button
                          type="button"
                          class="peer-menu-item is-destructive history-remove"
                          role="menuitem"
                          aria-label=${`${t(locale, 'history.remove')}: ${name}`}
                          @click=${(event: Event) => {
                            closeMenu(event);
                            void askFirst(t(locale, 'history.remove.confirm', name)).then((yes) => {
                              if (!yes) {
                                return;
                              }
                              forgetThumbnail(entry.peer_label);
                              void forgetHistory(entry.peer_label).then(onRefresh, (error: unknown) => {
                                console.error('history_remove failed:', error);
                                onRefresh();
                              });
                            });
                          }}
                        >
                          ${t(locale, 'history.remove')}
                        </button>
                      `,
                    ])}
                  </div>
                  ${hostWakeRow(entry, name, locale, onRefresh)} ${hostCheckNote(entry.peer_label, locale)}
                </li>
              `;
            })}
          </ul>
        `}
  `;
}
