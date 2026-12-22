// Webview entry point (design doc §5.1, §13).
//
// Vanilla TypeScript plus lit-html: the consent screen must render instantly
// on weak hardware, so no React/Vue/Angular. The UI never decides anything —
// it renders what the Rust core reports and forwards the host's clicks back.

import { html, nothing, render, type TemplateResult } from 'lit-html';

import {
  onAddressBookStateChange,
  saveDeviceButton,
  type AddressBookEntry,
} from './address-book';
import { ChatState, startChatPolling, tauriChatCommands } from './chat';
import { consentDialog } from './consent-dialog';
import { dirOf, resolveLocale, type Locale } from './i18n';
import { t } from './i18n';
import { P, SETTINGS_ICON, lucide } from './icons';
import {
  connectPanel,
  credentialsPanel,
  inviteCodePanel,
  inviteQrPanel,
  isAwaitingCredentials,
  isConnecting,
  isCredentialsAuto,
  loadLiveInvite,
  onInviteStateChange,
  reconnect,
  setConnectPhase,
  takeInviteLink,
  type ConnectPhase,
} from './invite-view';
import { onAuditStateChange, tauriAuditCommands } from './audit-log';
import {
  appVersion,
  availableUpdate,
  checkForUpdatesAtLaunch,
  h265InUse,
  loadAppVersion,
  onH265Switched,
  onNetworkModeSwitched,
  onSystemStateChange,
  tauriSystemCommands,
} from './system-settings';
import { logoMark } from './logo';
import { PresenceSchedule, probeSavedHosts } from './presence';
import { onRecordingsStateChange, tauriRecordingsCommands, type RecordingEntry } from './recordings';
import { rebootBanner, type RebootPending } from './reboot-banner';
import { onSettingsStateChange, openSettings, settingsView } from './settings-view';
import type { FileTransfers } from './file-transfers';
import type { ConnectionStats } from './connection-quality';
import { sessionStatus, type HistoryEntry, type SessionStatus } from './session-status';
import { statusPill } from './status-pill';
import { followTheme } from './theme';
import { macPermissionsView, onMacPermissionsStateChange, startMacPermissions } from './mac-permissions';
import { IS_MAC } from './platform';
import { titleBar } from './title-bar';
import { onUnattendedStateChange, unattendedIndicator, type UnattendedStatus } from './unattended-settings';
import { supportedOptionalCodecs } from './view-decoder';

const root = document.querySelector('#app');
const chatPanel = document.querySelector<HTMLElement>('#host-chat-panel');
let locale: Locale = resolveLocale(navigator);

// Latest polled state (§ main.ts refresh loop below). Rendering is split
// from fetching so invite-view's own async UI state (copy feedback, connect
// errors) can trigger an immediate re-render without waiting on the next
// IPC round trip.
let sessions: SessionStatus[] = [];
let history: HistoryEntry[] = [];
let networkReady = false;
// Whether this machine keeps to the local network and VPNs (ADR 0195).
let lanOnly = false;
// Host-side unattended access and address book (§8; ADR 0033, ADR 0034).
// Both start from the safest reading: access off, nobody trusted. A poll that
// fails leaves them there rather than claiming something is on.
let unattended: UnattendedStatus = { enabled: false, totp_enabled: false, role: 'view_only' };
let savedDevices: AddressBookEntry[] = [];
// What this machine can do about producing a picture. Both true until
// `network_status` says otherwise, so a host that is fine shows no warning.
let canCapture = true;
let canEncode = true;
// Whether this machine is a Linux container inside ChromeOS, which is the one
// "no capture" a person can act on: host from ChromeOS itself instead
// (gap-tasks/05).
let chromeosContainer = false;
// Whether this window is not this machine's host because the Lumepeer
// service's session host is (ADR 0169). False until `network_status` says
// so, which is also what an older backend that never says it reads as.
let hostedByService = false;
// Whether that session host has stopped answering this window (ADR 0169 §2):
// nobody can connect to this machine until the service runs again. False
// until `network_status` says so, like `hostedByService`.
let hostUnreachable = false;
// Whether "Start the service" is waiting on its UAC prompt, and what it said
// if it was refused.
let startingService = false;
let startServiceError: string | undefined;
// When each peer last synced a clipboard, by pseudonymized label. Only the
// timestamp is kept: `clipboard_pull` hands back the text, and this is where
// that text stops — nothing renders it and nothing stores it (§15).
const clipboardSyncedAt = new Map<string, number>();
// Where each running recording is being written, by peer label. Filled from
// what the actor answered when the recording started: the path is chosen in
// Rust and shown here, never chosen here (§2.3).
const recordingPaths = new Map<string, string>();
// What this device has recorded, from the last poll (§9.2; ADR 0035). Names
// only: the directory they live in stays in Rust, and the export takes one
// of these names back rather than a path.
let recordings: RecordingEntry[] = [];
// Offers waiting for an answer and transfers in flight, from the last poll.
let files: FileTransfers = { offers: [], transfers: [] };
/**
 * What a guest has asked this machine to do to itself, while there is still
 * time to say no (ADR 0084).
 *
 * `null` almost always, and deliberately re-read on every poll rather than
 * pushed once: the countdown is the thing being rendered, so a banner that
 * was told about the request and then stopped asking would show a number that
 * had stopped moving.
 */
let rebootPending: RebootPending | null = null;
/**
 * What each live connection's link looks like, by peer label (§18; ADR 0026).
 *
 * Refreshed with everything else once a second. A peer missing from here has
 * nothing measured about it yet, which is why this is a map of what is known
 * rather than a row per session filled with zeroes.
 */
let connectionStats: ReadonlyMap<string, ConnectionStats> = new Map();

/**
 * Warns the operator that people they invite will see nothing.
 *
 * The session still connects and input still works, so this is a warning and
 * not an error state — but it has to be on this screen: without it the only
 * symptom is on the *guest's* screen, a minute later, as a connection failure
 * that never happened.
 */
/**
 * Says, unconditionally, that this device is recording somebody (§17).
 *
 * Sits next to the media warning rather than inside the session list because
 * it must be visible whether or not the list is scrolled to the session doing
 * the recording. "No hidden capture" is a rule about what the person at this
 * machine can see without looking for it (§2.2).
 */
function recordingBanner(): TemplateResult | typeof nothing {
  if (!sessions.some((session) => session.recording_active)) {
    return nothing;
  }
  return html`<p class="recording-banner" role="status" aria-live="polite" data-testid="recording-banner">
    <span class="recording-dot" aria-hidden="true"></span>${t(locale, 'status.recording.banner')}
  </p>`;
}

/**
 * Speaks up only when the process that hosts this machine stops answering:
 * that it is the service and not this window is nothing the person has to
 * read while it works.
 */
function hostedNotice(): TemplateResult | typeof nothing {
  return hostedByService && hostUnreachable ? unreachableNotice() : nothing;
}

/**
 * The service's session host does not answer (ADR 0169 §2): this window never
 * hosts in its place, so it says the machine cannot be reached and offers the
 * one fix, starting the service — one UAC prompt.
 */
function unreachableNotice(): TemplateResult {
  return html`<div class="host-unreachable" role="alert" data-testid="host-unreachable">
    <p>${t(locale, 'status.unreachable')}</p>
    <button
      type="button"
      class="btn host-unreachable-start"
      data-testid="service-start"
      ?disabled=${startingService}
      @click=${() => void startService()}
    >
      ${t(locale, 'status.startService')}
    </button>
    ${startServiceError
      ? html`<p class="host-unreachable-error" data-testid="service-start-error">${startServiceError}</p>`
      : nothing}
  </div>`;
}

async function startService(): Promise<void> {
  startingService = true;
  startServiceError = undefined;
  renderNow();
  try {
    const { invoke } = await import('@tauri-apps/api/core');
    await invoke('service_start');
  } catch (error) {
    startServiceError = (error as { message?: string }).message ?? String(error);
  } finally {
    startingService = false;
  }
  await refresh();
}

function mediaWarning(): TemplateResult | typeof nothing {
  if (canCapture && canEncode) {
    return nothing;
  }
  const key = canCapture
    ? 'status.noEncoder'
    : chromeosContainer
      ? 'status.noCapture.chromeos'
      : 'status.noCapture';
  return html`<p class="media-warning" role="status" aria-live="polite">${t(locale, key)}</p>`;
}

// Host-side chat with one peer at a time. The panel is the same chat.ts
// component the view window mounts; only the placement differs. The poll's
// stop handle is kept so switching peers or closing the drawer does not leave
// the previous transcript polling behind.
let chatStop: (() => void) | undefined;
let chatPeer: string | undefined;

/** Opens (or re-targets) the host chat drawer onto `peer`. */
function openChat(peer: string): void {
  if (!chatPanel) {
    return;
  }
  if (chatPeer !== peer) {
    chatStop?.();
    // Header (title + close) plus the body the poll loop renders into; the
    // close button is re-created per peer so its handler never goes stale.
    chatPanel.replaceChildren();
    const head = document.createElement('div');
    head.className = 'host-chat-head';
    const body = document.createElement('div');
    body.className = 'host-chat-body';
    const close = document.createElement('button');
    close.type = 'button';
    close.className = 'host-chat-close';
    close.setAttribute('aria-label', t(locale, 'chat.close'));
    close.innerHTML =
      '<svg viewBox="0 0 24 24" width="16" height="16" aria-hidden="true" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M18 6 6 18"/><path d="m6 6 12 12"/></svg>';
    close.addEventListener('click', closeChat);
    head.append(close);
    chatPanel.append(head, body);
    chatStop = startChatPolling(body, new ChatState(), locale, peer, tauriChatCommands);
    chatPeer = peer;
  }
  chatPanel.hidden = false;
  const row = sessions.find((session) => session.peer_label === peer);
  if (row?.chat_unread) {
    row.chat_unread = false;
    renderNow();
  }
  void markChatRead(peer);
}

/**
 * Tells the actor the drawer is showing `peer`'s chat, which is what clears
 * the unread mark on the card and on the session bar alike.
 */
async function markChatRead(peer: string): Promise<void> {
  try {
    const { invoke } = await import('@tauri-apps/api/core');
    await invoke('chat_mark_read', { peer });
  } catch (error) {
    console.error('chat_mark_read failed:', error);
  }
}

/** Closes the host chat drawer and stops its transcript poll. */
function closeChat(): void {
  chatStop?.();
  chatStop = undefined;
  chatPeer = undefined;
  if (chatPanel) {
    chatPanel.hidden = true;
    render(html``, chatPanel);
  }
}

/**
 * The sidebar's line about a newer release, once a check has found one (ADR
 * 0117). It opens About rather than installing: installing is a decision, and
 * the place to make it is the one that says what installing will do.
 */
function updateNotice(): TemplateResult | typeof nothing {
  const update = availableUpdate();
  if (!update) {
    return nothing;
  }
  return html`<button
    type="button"
    class="update-chip"
    data-testid="update-chip"
    @click=${() => openSettings('about')}
  >
    ${lucide(P.download, undefined, 14)}
    <span>${t(locale, 'sidebar.updateAvailable', update.version)}</span>
  </button>`;
}

/** This build's version, which also opens About — where the update check is. */
function versionButton(): TemplateResult | typeof nothing {
  const version = appVersion();
  if (!version) {
    return nothing;
  }
  return html`<button
    type="button"
    class="version-btn"
    data-testid="sidebar-version"
    aria-label=${t(locale, 'system.version', version)}
    @click=${() => openSettings('about')}
  >
    v${version}
  </button>`;
}

function applyDir(): void {
  document.documentElement.lang = locale;
  document.documentElement.dir = dirOf(locale);
}

function renderNow(): void {
  if (!root) {
    return;
  }
  applyDir();
  const pendingRequest = sessions.find((session) => session.state === 'pending');
  const activeSessions = sessions.filter((session) => session.state === 'active');

  render(
    [
      html`
        <div class=${IS_MAC ? 'window-shell mac' : 'window-shell'}>
          ${titleBar(locale)}
          <div class="window-body">
            <aside class="sidebar">
              <div class="brand-row" data-tauri-drag-region>
                ${logoMark()}<span class="brand-name">Lumepeer</span>
              </div>
              ${inviteCodePanel(locale)}
              <div class="sidebar-bottom">
                ${updateNotice()} ${statusPill(networkReady, locale, lanOnly)}
                ${unattendedIndicator(unattended, locale)}
                <div class="sidebar-divider"></div>
                <div class="footer-tag">
                  ${versionButton()}
                  <button
                    type="button"
                    class="settings-btn"
                    aria-label=${t(locale, 'sidebar.settings')}
                    @click=${() => openSettings()}
                  >
                    ${SETTINGS_ICON}
                  </button>
                </div>
              </div>
            </aside>
            <main class="main-panel">
              ${rebootBanner(rebootPending, locale, () => void cancelReboot())}
              ${recordingBanner()} ${hostedNotice()} ${mediaWarning()}
              ${connectPanel(locale)}
              <div class="main-divider"></div>
              ${sessionStatus(
                activeSessions,
                locale,
                () => void refresh(),
                history,
                (peer, surface) => void reconnect(peer, surface),
                isConnecting(),
                openChat,
                clipboardSyncedAt,
                files,
                undefined,
                recordingPaths,
                (peer, path) => {
                  if (path === null) {
                    recordingPaths.delete(peer);
                  } else {
                    recordingPaths.set(peer, path);
                  }
                },
                (peer) =>
                  saveDeviceButton(
                    activeSessions.find((session) => session.peer_label === peer) ?? { peer_label: peer },
                    locale,
                    () => void refresh(),
                    savedDevices.find((entry) => entry.peer_label === peer),
                  ),
                connectionStats,
                hostedByService,
              )}
            </main>
          </div>
        </div>
      `,
      consentDialog(pendingRequest, locale, hostedByService),
      isAwaitingCredentials() && !isCredentialsAuto() ? credentialsPanel(locale) : '',
      inviteQrPanel(locale),
      settingsView({
        locale,
        unattended,
        savedDevices,
        recordings,
        recordingsCommands: tauriRecordingsCommands,
        auditCommands: tauriAuditCommands,
        systemCommands: tauriSystemCommands,
        onRefresh: () => void refresh(),
        onLocaleChange: setLocale,
      }),
      macPermissionsView(locale),
    ],
    root as HTMLElement,
  );
}

/**
 * Asks each active session whether a clipboard arrived since the last poll.
 *
 * A pull rather than a broadcast, and the returned text is dropped on the
 * floor here: it has already been applied to this machine's clipboard by the
 * Rust actor, and putting it on any surface the UI can render — or into the
 * event bus every listener sees — is exactly what §15 rules out for clipboard
 * content.
 */
async function noteClipboardArrivals(
  invoke: <T>(command: string, args?: Record<string, unknown>) => Promise<T>,
): Promise<void> {
  const active = sessions.filter((session) => session.state === 'active');
  for (const peer of active.map((session) => session.peer_label)) {
    try {
      if ((await invoke<string | null>('clipboard_pull', { peer })) !== null) {
        clipboardSyncedAt.set(peer, Date.now());
      }
    } catch {
      // The session ended between the two calls; nothing to note.
    }
  }
  for (const peer of [...clipboardSyncedAt.keys()]) {
    if (!active.some((session) => session.peer_label === peer)) {
      clipboardSyncedAt.delete(peer);
    }
  }
}

/**
 * Stops a restart a guest asked for (ADR 0084).
 *
 * Refreshes straight after rather than waiting for the next tick: this is the
 * one button in the app whose result the person needs to see immediately, and
 * the banner staying up for another second would read as the cancel having
 * missed.
 */
async function cancelReboot(): Promise<void> {
  try {
    const { invoke } = await import('@tauri-apps/api/core');
    await invoke('reboot_cancel');
  } catch (error) {
    console.error('reboot_cancel failed:', error);
  }
  await refresh();
}

async function refresh(): Promise<void> {
  try {
    const { invoke } = await import('@tauri-apps/api/core');
    const [sessionResult, historyResult, networkResult, connectResult, unattendedResult, bookResult] =
      await Promise.all([
        invoke<SessionStatus[]>('session_status'),
        invoke<HistoryEntry[]>('connection_history'),
        invoke<{
          ready: boolean;
          can_capture: boolean;
          can_encode: boolean;
          capture_unavailable_reason: 'chromeos-container' | null;
          hosted_by_service?: boolean;
          host_unreachable?: boolean;
          lan_only?: boolean;
        }>('network_status'),
        invoke<{
          phase: ConnectPhase;
          pending: boolean;
          code: string | null;
          code_required: boolean;
          retry_secs: number | null;
          credentials_auto: boolean;
        }>('connect_status'),
        invoke<UnattendedStatus>('unattended_status'),
        invoke<AddressBookEntry[]>('address_book_list'),
      ]);
    // Its own call, like the two below: a link nobody has measured yet must
    // not cost the session list its refresh.
    try {
      const rows = await invoke<ConnectionStats[]>('connection_stats');
      connectionStats = new Map(rows.map((row) => [row.peer_label, row]));
    } catch (error) {
      console.error('connection_stats failed:', error);
    }
    // Its own call rather than part of the batch above: a transfer list is
    // only interesting once a session exists, and a failure here must not
    // cost the session list its refresh.
    try {
      files = await invoke<FileTransfers>('file_transfers');
    } catch (error) {
      console.error('file_transfers failed:', error);
    }
    // Same reasoning, and the same isolation: a directory that cannot be read
    // must not cost the session list its refresh.
    try {
      recordings = await invoke<RecordingEntry[]>('recordings_list');
    } catch (error) {
      console.error('recordings_list failed:', error);
    }
    // The warning window, re-read every tick so the countdown moves (ADR
    // 0084). A failure here leaves the banner exactly as it was rather than
    // clearing it: "the poll failed" is not "nobody is restarting this
    // machine", and of the two readings only one is safe to show.
    try {
      rebootPending = (await invoke<RebootPending | null>('reboot_pending')) ?? null;
    } catch (error) {
      console.error('reboot_pending failed:', error);
    }
    sessions = sessionResult;
    history = historyResult;
    unattended = unattendedResult;
    savedDevices = bookResult;
    networkReady = networkResult.ready;
    lanOnly = networkResult.lan_only === true;
    canCapture = networkResult.can_capture;
    canEncode = networkResult.can_encode;
    chromeosContainer = networkResult.capture_unavailable_reason === 'chromeos-container';
    hostedByService = networkResult.hosted_by_service === true;
    hostUnreachable = networkResult.host_unreachable === true;
    // The peer the drawer is open on ended its session: close rather than
    // leave a transcript poll spinning on a dead label (the poll itself stops
    // on the first IPC error, but this keeps the UI honest immediately).
    if (chatPeer && !sessions.some((s) => s.state === 'active' && s.peer_label === chatPeer)) {
      closeChat();
    }
    // The drawer is open on this guest and this window is the one in use, so
    // whatever it just wrote is in front of the host: nothing about it is
    // unread, here or on the session bar. A drawer left open in a minimized or
    // background window has shown nobody anything, and the bar keeps its mark.
    const openRow = chatPeer ? sessions.find((s) => s.peer_label === chatPeer) : undefined;
    if (openRow?.chat_unread && document.hasFocus()) {
      openRow.chat_unread = false;
      void markChatRead(openRow.peer_label);
    }
    // A recording cannot outlive the session it covers (§8.2), so neither may
    // the path shown for it.
    for (const peer of [...recordingPaths.keys()]) {
      if (!sessions.some((s) => s.peer_label === peer && s.recording_active)) {
        recordingPaths.delete(peer);
      }
    }
    // The connect form's own wait: a dial that returned is not a session yet,
    // and only the actor knows whether the far side has decided (§21 item 6).
    setConnectPhase(
      connectResult.phase,
      connectResult.code,
      connectResult.code_required,
      connectResult.retry_secs,
      connectResult.credentials_auto,
    );
    await noteClipboardArrivals(invoke);
  } catch (error) {
    console.error('refresh failed:', error);
  }
  renderNow();
}

// Applies a locale switch — from the manual picker in the settings panel, or
// e2e tests — and re-renders immediately. The consent screen itself still
// carries no picker of its own (§19 phase 6 doesn't ask for one, and adding
// UI chrome to a screen that must render instantly is scope creep); it just
// inherits whatever `locale` already resolved to.
export function setLocale(next: Locale): void {
  locale = next;
  renderNow();
}

// Before the first render, so a window set to dark never paints light first.
followTheme();

onInviteStateChange(renderNow);
onUnattendedStateChange(renderNow);
onAddressBookStateChange(renderNow);
onRecordingsStateChange(renderNow);
onAuditStateChange(renderNow);
onSystemStateChange(renderNow);
onSettingsStateChange(renderNow);
onMacPermissionsStateChange(renderNow);
// Off macOS this reads `null` once and shows nothing.
void startMacPermissions();

// A card's three-dot menu is a `<details>`, which the browser opens and closes
// by itself — except for the one thing it does not do: close when the pointer
// goes somewhere else. Both listeners are on the document because the cards
// themselves are replaced on every poll.
document.addEventListener('click', (event) => {
  const inside = (event.target as HTMLElement | null)?.closest('details.peer-menu');
  for (const menu of document.querySelectorAll('details.peer-menu[open]')) {
    if (menu !== inside) {
      menu.removeAttribute('open');
    }
  }
});
document.addEventListener('keydown', (event) => {
  if (event.key !== 'Escape') {
    return;
  }
  for (const menu of document.querySelectorAll('details.peer-menu[open]')) {
    menu.removeAttribute('open');
  }
});

renderNow();
void refresh();
loadAppVersion(tauriSystemCommands);
checkForUpdatesAtLaunch(tauriSystemCommands);
// What this process's WebView can decode, asked of the browser and told to
// the actor once, before any connect (§11; ADR 0070). It has to happen here
// rather than in the view window: `Hello` is sent while dialing, and the view
// window only opens after `HelloAck` and consent. Both windows are the same
// WebView runtime in the same process, so the answer this one gives is the
// answer that one will give.
// H.265 switched off is not probed at all (ADR 0190); switching it back on
// probes and tells the actor again.
async function reportDecoderCodecs(h265: boolean): Promise<void> {
  try {
    const { invoke } = await import('@tauri-apps/api/core');
    await invoke('report_decoder_codecs', { args: { codecs: await supportedOptionalCodecs({ h265 }) } });
  } catch (error) {
    // No Tauri host (unit tests, a plain browser), or a WebView that answered
    // nothing: the session simply negotiates H.264, which every peer decodes.
    console.error('cannot report decoder codecs:', error);
  }
}
void (async () => {
  const status = await tauriSystemCommands.h265Status?.().catch(() => null);
  await reportDecoderCodecs(h265InUse(status ?? null));
})();
onNetworkModeSwitched(() => {
  void loadLiveInvite(true);
  void refresh();
});
onH265Switched((status) => void reportDecoderCodecs(h265InUse(status)));
// The invite code this host already has, if any. Read once, never issued from
// here (ADR 0062): a code that survives restarts is only useful if the host
// can see it without pressing anything.
void loadLiveInvite();
// The link this process was started with, if it was (ADR 0192). Later ones
// announce themselves through `lumepeer://invite-link` below.
void takeInviteLink();
// Which remembered hosts are there (ADR 0127): asked when this window comes to
// the front and every five minutes while it stays there, never while it sits
// behind other windows. Not before this node has reached the network either,
// or every host would be painted off for a fault that is this machine's own.
const presence = new PresenceSchedule(
  () => void probeSavedHosts(),
  () => document.hasFocus() && networkReady,
);
window.addEventListener('focus', () => presence.focused());
setInterval(() => {
  void refresh();
  presence.tick();
}, 1000);

// The poll above is the floor, not the latency budget. A consent request or a
// credentials challenge is something the far side is already waiting on, and
// leaving it up to a second behind the actor is what made connecting look
// like nothing was happening. The actor emits on every notification; the
// event carries no payload, so this only decides *when* to ask, never what
// the answer is (§15).
void (async () => {
  try {
    const { listen } = await import('@tauri-apps/api/event');
    await listen('lumepeer://actor-changed', () => {
      void refresh();
    });
    await listen('lumepeer://invite-link', () => {
      void takeInviteLink();
    });
    // The session bar's "new message" mark: the bar has no chat of its own,
    // so it raises this window and names the guest whose drawer to open.
    await listen<string>('lumepeer://open-chat', (event) => {
      void refresh().then(() => {
        if (sessions.some((s) => s.state === 'active' && s.peer_label === event.payload)) {
          openChat(event.payload);
        }
      });
    });
  } catch (error) {
    // No Tauri host (unit tests, a plain browser): the interval alone is
    // still a working, if slower, UI.
    console.error('cannot subscribe to actor notifications:', error);
  }
})();
