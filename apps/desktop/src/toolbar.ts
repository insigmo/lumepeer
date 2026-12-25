// Floating session toolbar of the remote-view window (design doc §11).
//
// A small draggable pill that follows the remote picture: drag handle,
// settings, monitor picker, chat toggle, microphone and sound toggles, Ctrl+Alt+Del,
// and a collapse button that hides everything but the pill until it is
// expanded again. Every action goes
// through the same injectable command surface the rest of the window uses,
// so the state machine is testable in jsdom without Tauri.
//
// Nothing here decides anything: the Rust actor re-checks every request
// against the session's grants (§8.1) and refuses what the session does not
// allow; this module only stops offering a control once the peer has said
// no (e.g. a `SasRequest` refused comes back as an error and the button
// says so instead of pretending success).

import { html, render, type TemplateResult } from 'lit-html';

import type { Locale } from './i18n';
import { t } from './i18n';
import {
  CHAT_DOT_ICON,
  CHAT_ICON,
  CHEVRON_DOWN_ICON,
  CHEVRON_UP_ICON,
  FOLDER_DOT_ICON,
  FOLDER_ICON,
  GRIP_ICON,
  KEYBOARD_ICON,
  KEYS_ICON,
  MAXIMIZE_ICON,
  MIC_ICON,
  MIC_OFF_ICON,
  MINIMIZE_ICON,
  PHONE_BACK_ICON,
  PHONE_HOME_ICON,
  PHONE_RECENTS_ICON,
  POINTER_ICON,
  RECORD_ICON,
  SETTINGS_ICON,
  SOUND_ICON,
  SOUND_OFF_ICON,
  TERMINAL_ICON,
  TOUCHPAD_ICON,
  monitorNumberIcon,
} from './icons';
import { CLIPBOARD_NOTE_MS } from './session-status';

import type { TouchMode } from './view-touch';
import { DISPLAY_MODES, type DisplayMode } from './view-window';
import {
  WindowFit,
  tauriVirtualDisplayCommands,
  type VirtualDisplayCommands,
  type VirtualDisplayStatus,
  type WindowSize,
} from './virtual-display';

/** One host monitor as the IPC `monitors_list` returns it. */
export interface MonitorDto {
  id: number;
  width: number;
  height: number;
  primary: boolean;
}

/**
 * One mode the host's own physical monitor can be switched to, as the IPC
 * `host_display_modes` returns it (docs/bugs/16-host-display-mode.md #4).
 *
 * Not the same thing `MonitorDto` or the picture-resolution selector below
 * name: this is the host's actual screen, never what this window receives.
 */
export interface HostDisplayModeDto {
  id: number;
  width: number;
  height: number;
  refresh_hz: number;
}

/**
 * Why the host announced no display modes at all (docs/bugs/
 * 16-host-display-mode.md #4): the selector shows this reason rather than
 * an empty, silently-useless dropdown.
 */
export type HostDisplayModeUnavailableReason =
  | 'not_granted'
  | 'platform_unsupported'
  | 'no_modes_reported';

/** What `host_display_modes` hands back: the list, or why it is empty. */
export interface HostDisplayModesDto {
  modes: HostDisplayModeDto[];
  reason: HostDisplayModeUnavailableReason | null;
}

/** How the toolbar talks to Tauri; injectable for tests. */
export interface ToolbarCommands extends VirtualDisplayCommands {
  micToggle(peer: string, on: boolean): Promise<void>;
  /**
   * Mutes or unmutes the host's sound in this window, on this machine only
   * (ADR 0171): the host keeps sending it and is told nothing.
   */
  viewAudioMute(peer: string, muted: boolean): Promise<void>;
  /**
   * The host's clipboard, if it changed since the last check.
   *
   * Sending this window's own clipboard to the host no longer runs through
   * this interface at all: a guest holds no clipboard grant of its own (ADR
   * 0029), so it is never this window's to decide, and the Rust actor now
   * reads and offers this machine's own clipboard by itself the moment it
   * changes (docs/bugs/10-clipboard-auto.md #1; ADR 0046) — the same way the
   * host side always has. What is left for this window is the *arrival*
   * half: polled so the toolbar can say a sync happened, and the text is
   * discarded the moment it is read (§15) — never rendered, logged or held.
   */
  clipboardPull(peer: string): Promise<string | null>;
  sasRequest(peer: string): Promise<void>;
  /**
   * Asks the host to record the session (§17).
   *
   * Nothing here decides it. The host user answers, and the answer shows up
   * as the recording badge going on — or as nothing happening at all, which
   * is a refusal and an ordinary outcome rather than an error.
   */
  recordRequest(peer: string): Promise<void>;
  /**
   * Asks the host to restart or shut down (§4.1; ADR 0084).
   *
   * Nothing here decides it either, and unlike every other ask on this
   * interface there is no answer to wait for: the host re-reads its own
   * `reboot` grant, warns the person in front of it, and a refusal at either
   * point arrives as the machine still being there. What follows a success is
   * the view going away.
   */
  rebootRequest(peer: string, mode: 'reboot' | 'shutdown'): Promise<void>;
  monitorsList(peer: string): Promise<MonitorDto[]>;
  monitorSelect(peer: string, monitorId: number): Promise<void>;
  /**
   * Caps the picture at `scalePercent` of the host's own captured size
   * (§11; D7, docs/bugs/13-stream-resolution.md).
   *
   * A ceiling, not a target: the host's own adaptive controller stays free
   * to sit below it, and stays free to recover only up to it.
   *
   * `fps` is the frame rate the same preset asks for; the host holds it under
   * its own display's refresh rate (ADR 0136). `sharp` is the `quality`
   * preset: the host never reduces that picture and gives it a bitrate that
   * grows with its pixels and frames (ADR 0187). `maxKbps` is the most the
   * picture may cost, or `null` for no such limit (ADR 0196).
   */
  viewSetScale(
    peer: string,
    scalePercent: number,
    fps: number,
    sharp: boolean,
    maxKbps: number | null,
  ): Promise<void>;
  /**
   * Names the picture size this window will draw, in its own device pixels
   * (§11; ADR 0060).
   *
   * Device pixels on *this* screen, not a fraction of the host's - the only
   * number that can make one frame pixel land on one device pixel. The host
   * fits its capture inside the box and never enlarges it, so asking for more
   * than the host has is how a window says "send everything you have".
   */
  viewSetSize(peer: string, width: number, height: number): Promise<void>;
  /**
   * The host's own physical display modes, or an honest reason there are
   * none (docs/bugs/16-host-display-mode.md #4; ADR 0048).
   *
   * Distinct from {@link ToolbarCommands.viewSetScale}: that caps what this
   * window receives, this switches the actual monitor on the other side.
   */
  hostDisplayModes(peer: string): Promise<HostDisplayModesDto>;
  /**
   * Asks the host to switch its own physical monitor to `modeId` (docs/bugs/
   * 16-host-display-mode.md #4; ADR 0048).
   *
   * The host re-checks its own independent `display_mode` grant before
   * acting; this call only says whether the request could be sent at all.
   */
  hostDisplaySetMode(peer: string, modeId: number): Promise<void>;
}

/** Default binding to the real IPC surface. */
export const tauriToolbarCommands: ToolbarCommands = {
  ...tauriVirtualDisplayCommands,
  async micToggle(peer, on) {
    const { invoke } = await import('@tauri-apps/api/core');
    return invoke('mic_toggle', { args: { peer, on } });
  },
  async viewAudioMute(peer, muted) {
    const { invoke } = await import('@tauri-apps/api/core');
    return invoke('view_audio_mute', { args: { peer, muted } });
  },
  async clipboardPull(peer) {
    const { invoke } = await import('@tauri-apps/api/core');
    // A bare `peer`, like `monitorsList`: the Rust command takes it as a
    // command parameter, not a field of an `args` struct.
    return (await invoke('clipboard_pull', { peer })) as string | null;
  },
  async sasRequest(peer) {
    const { invoke } = await import('@tauri-apps/api/core');
    return invoke('sas_request', { args: { peer } });
  },
  async recordRequest(peer) {
    const { invoke } = await import('@tauri-apps/api/core');
    return invoke('record_request', { args: { peer } });
  },
  async rebootRequest(peer, mode) {
    const { invoke } = await import('@tauri-apps/api/core');
    return invoke('reboot_request', { args: { peer, mode } });
  },
  async monitorsList(peer) {
    const { invoke } = await import('@tauri-apps/api/core');
    // A bare `peer`, not `{ args: { peer } }`: the Rust command takes the
    // string as a command *parameter*, like `chat_transcript` and
    // `clipboard_pull` do, and an `args` key would leave `peer` missing.
    return (await invoke('monitors_list', { peer })) as MonitorDto[];
  },
  async monitorSelect(peer, monitorId) {
    const { invoke } = await import('@tauri-apps/api/core');
    // `monitor_id`, not `monitorId`: Tauri converts the *parameter* names of a
    // command, never the fields of a struct it deserializes, and
    // `MonitorSelectArgs` is plain serde. snake_case on the IPC boundary is
    // what the rest of this surface already uses (`since_us`, `code_required`).
    return invoke('monitor_select', { args: { peer, monitor_id: monitorId } });
  },
  async viewSetScale(peer, scalePercent, fps, sharp, maxKbps) {
    const { invoke } = await import('@tauri-apps/api/core');
    // `scale_percent`, not `scalePercent`: same snake_case boundary as
    // `monitor_id` above.
    return invoke('view_set_scale', {
      args: { peer, scale_percent: scalePercent, fps, sharp, max_kbps: maxKbps },
    });
  },
  async viewSetSize(peer, width, height) {
    const { invoke } = await import('@tauri-apps/api/core');
    return invoke('view_set_size', { args: { peer, width, height } });
  },
  async hostDisplayModes(peer) {
    const { invoke } = await import('@tauri-apps/api/core');
    // A bare `peer`, like `monitorsList`: the Rust command takes it as a
    // command parameter, not a field of an `args` struct.
    return (await invoke('host_display_modes', { peer })) as HostDisplayModesDto;
  },
  async hostDisplaySetMode(peer, modeId) {
    const { invoke } = await import('@tauri-apps/api/core');
    // `mode_id`, not `modeId`: same snake_case boundary as `monitor_id`.
    return invoke('host_display_set_mode', { args: { peer, mode_id: modeId } });
  },
};

/**
 * The quality presets the guest chooses between (§11; D7, docs/bugs/
 * 13-stream-resolution.md task 4).
 *
 * {@link scalePercentFor} turns one into the ceiling on the picture *this
 * window* receives. It replaces the free-standing "picture resolution"
 * list, which sat next to the host-screen picker saying a similar-sounding
 * thing about a different machine — two controls a person had to keep
 * consistent by hand. The host's own screen is not touched here: refresh
 * rate is nothing this side chooses.
 *
 * Naming the tradeoff rather than a pixel count is what lets one choice
 * drive both: "720p at 50 Hz" is two decisions, "balance" is one.
 *
 * `economy` is the odd one out: it is about what the connection costs, not
 * about what it can carry, and is the only one that caps the bitrate too
 * (ADR 0196).
 */
export const QUALITY_PRESETS = ['economy', 'performance', 'balance', 'quality'] as const;
export type QualityPreset = (typeof QUALITY_PRESETS)[number];

/**
 * Mirrors `crates/core/src/constants.rs::ABR_MIN_SCALE_PERCENT` (§11; ADR
 * 0037). Not importable across the IPC boundary, so restated here with the
 * same reasoning: below this, text on the remote screen is not readable.
 */
const MIN_SCALE_PERCENT = 50;

/**
 * The picture height `performance` aims the stream at.
 *
 * A floor rather than a target: `performance` used to be a flat half of
 * whatever the host's screen was, which on a 1366x768 laptop meant 384 lines
 * — a picture nobody can read, offered under a name that only promises to be
 * *faster*. Aiming at a height instead means the cheap preset is 720p on
 * every host that has at least that many lines, and the host's own size on
 * one that has fewer.
 */
const PERFORMANCE_TARGET_HEIGHT = 720;

/** The picture height `economy` aims the stream at (ADR 0196). */
const ECONOMY_TARGET_HEIGHT = 540;

/**
 * The most `economy` lets the picture cost, in kilobits a second (ADR 0196):
 * about 11 MB for a minute in which the whole screen keeps moving, and far
 * less for ordinary work, where most of the picture stands still.
 */
const ECONOMY_MAX_KBPS = 1500;

/**
 * The largest picture `economy` asks for in pixels (ADR 0196): the percentage
 * above stops at half the host's own size, which on a 4K host is still 1080
 * lines, and a zoomed window would otherwise ask for everything the host has.
 */
export const ECONOMY_PICTURE_CEILING = { width: 1280, height: 720 } as const;

/**
 * The frame rate each preset asks the host for (ADR 0136, ADR 0187, ADR 0188).
 *
 * The other half of the same tradeoff. `balance` and `performance` hold the
 * bitrate still, so every extra frame is fewer bits for each one: `balance`
 * sends 60, and `performance` asks for the most there is —
 * `crates/core/src/constants.rs::ENCODE_MAX_FPS`, restated because it is not
 * importable across the IPC boundary. `quality` asks for the most there is
 * too, and keeps every frame sharp by spending more bits rather than sending
 * fewer frames (ADR 0187). The host holds each under its own display's
 * refresh rate, so 144 from a 60 Hz host is 60; and since ADR 0188 a host
 * gives `quality` every frame its display presents, 240 on a 240 Hz panel,
 * whatever figure it names. 144 stays on the wire because hosts up to
 * v0.0.189 refuse a preset that names more.
 */
const PRESET_FPS: Record<QualityPreset, number> = {
  economy: 20,
  performance: 144,
  balance: 60,
  quality: 144,
};

/** The frame rate `preset` asks the host for (ADR 0136). */
export function fpsFor(preset: QualityPreset): number {
  return PRESET_FPS[preset];
}

/** The bitrate ceiling `preset` asks the host for, or `null` (ADR 0196). */
export function maxKbpsFor(preset: QualityPreset): number | null {
  return preset === 'economy' ? ECONOMY_MAX_KBPS : null;
}

/** The percentage of `height` that shows `target` lines, within the floor. */
function percentForHeight(target: number, height: number): number {
  if (height <= target) {
    return 100;
  }
  return Math.max(Math.round((target / height) * 100), MIN_SCALE_PERCENT);
}

/**
 * The percentage of the host's own captured size `preset` fixes the picture
 * at, for a host screen of `monitor`'s size.
 *
 * - `quality` is the host's own resolution, untouched.
 * - `economy` aims at {@link ECONOMY_TARGET_HEIGHT}.
 * - `performance` aims at {@link PERFORMANCE_TARGET_HEIGHT}.
 * - `balance` aims halfway between the two, so it is a real middle rather
 *   than a second name for one of the ends.
 *
 * Always a number, never `null`: unlike the list this replaced, a preset is
 * always on offer, so every screen has to mean *something* here. A screen
 * already at or below a target has nothing to cap and gets 100; one so tall
 * that 720p would need a percentage under the floor (4K) gets the floor
 * itself rather than 100, because a preset picked to spend less must never
 * quietly spend more. They stay ordered on every screen:
 * `economy` <= `performance` <= `balance` <= `quality`.
 *
 * A screen this window has not been told the size of yet is the one case
 * with no honest answer, and it gets 100 rather than a guess: a number
 * worked out from a height nobody knows would cap the picture by an
 * arbitrary factor. {@link mountToolbar} asks for the monitor list before it
 * sends the opening preset, so this is reached only when the host refuses
 * to announce its screens at all.
 */
export function scalePercentFor(preset: QualityPreset, monitor: MonitorDto | undefined): number {
  if (preset === 'quality' || !monitor) {
    return 100;
  }
  if (preset === 'economy') {
    return percentForHeight(ECONOMY_TARGET_HEIGHT, monitor.height);
  }
  if (preset === 'performance') {
    return percentForHeight(PERFORMANCE_TARGET_HEIGHT, monitor.height);
  }
  // Halfway between the cheap preset's target and the screen's own height,
  // in lines rather than in percent: percent is a ratio of the very number
  // being halved, so averaging it lands somewhere that depends on the screen
  // instead of between the two pictures a person is choosing among.
  const midpoint = Math.round((PERFORMANCE_TARGET_HEIGHT + monitor.height) / 2);
  return percentForHeight(midpoint, monitor.height);
}

/** One resolution the host's screen offers, and every mode that reaches it. */
export interface HostResolution {
  width: number;
  height: number;
  /** The modes at this size — one per refresh rate, in announced order. */
  modes: HostDisplayModeDto[];
}

/**
 * The distinct resolutions among `modes`, each keeping the modes that reach
 * it (docs/bugs/16-host-display-mode.md #4).
 *
 * Hosts fold their own list to one mode per resolution, so this normally
 * changes nothing. It stays because a host on an older build still
 * announces one entry per resolution *and* refresh rate, which made the
 * picker list "4096×2160" five times over — five rows to read carefully
 * apart, for a choice nobody was making.
 */
export function hostResolutionsFrom(modes: readonly HostDisplayModeDto[]): HostResolution[] {
  const bySize = new Map<string, HostResolution>();
  for (const mode of modes) {
    const existing = bySize.get(hostResolutionKey(mode));
    if (existing) {
      existing.modes.push(mode);
    } else {
      bySize.set(hostResolutionKey(mode), {
        width: mode.width,
        height: mode.height,
        modes: [mode],
      });
    }
  }
  return [...bySize.values()];
}

/** How one resolution is addressed in the select, and parsed back on change. */
export function hostResolutionKey(size: { width: number; height: number }): string {
  return `${size.width}x${size.height}`;
}

/**
 * The i18n key explaining an empty host-display-modes list (docs/bugs/
 * 16-host-display-mode.md #4): a `null` reason means "not fetched yet",
 * shown the same as a genuinely empty list rather than a third state,
 * since nothing here has failed — the popover just has not been opened.
 */
function hostResolutionEmptyKey(
  reason: HostDisplayModeUnavailableReason | null,
): 'toolbar.hostResolution.empty.notGranted' | 'toolbar.hostResolution.empty.platformUnsupported' | 'toolbar.hostResolution.empty.noModesReported' {
  switch (reason) {
    case 'not_granted':
      return 'toolbar.hostResolution.empty.notGranted';
    case 'platform_unsupported':
      return 'toolbar.hostResolution.empty.platformUnsupported';
    case 'no_modes_reported':
    case null:
      return 'toolbar.hostResolution.empty.noModesReported';
  }
}

/** Whether there is anything to switch on: a refusal may be asked again. */
function canFitHost(status: VirtualDisplayStatus | null | undefined): boolean {
  return (
    status?.state === 'offered' || (status?.state === 'unavailable' && status.reason === 'refused')
  );
}

/** What is said under the switch: what it does, or why it cannot (ADR 0197). */
function fitHostNoteKey(
  status: VirtualDisplayStatus | null | undefined,
  on: boolean,
): TranslationKeyAlias {
  if (status === null) {
    return 'toolbar.fitHost.tooOld';
  }
  if (on && status?.state !== 'ready') {
    return 'toolbar.fitHost.starting';
  }
  if (status?.state !== 'unavailable') {
    return 'toolbar.fitHost.note';
  }
  switch (status.reason) {
    case 'not_granted':
      return 'toolbar.fitHost.notGranted';
    case 'platform_unsupported':
      return 'toolbar.fitHost.platformUnsupported';
    case 'in_use':
      return 'toolbar.fitHost.inUse';
    case 'refused':
      return 'toolbar.fitHost.refused';
  }
}

/** Render-side mirror of everything the toolbar shows. */
export class ToolbarState {
  /** Collapsed to the small pill: every button hidden but expand. */
  collapsed = false;
  /** Which popover, if any, is open. */
  openPopover: 'settings' | 'monitors' | null = null;
  /** Guest microphone streaming state (mirrors the actor's). */
  micOn = false;
  /**
   * Whether the Sound button has the host's sound muted in this window
   * (ADR 0171). Per window and never remembered: a new window plays it.
   */
  soundMuted = false;
  /** Monitors the host announced; empty until first fetched. */
  monitors: MonitorDto[] = [];
  /** Monitor currently being watched. */
  activeMonitor: number | null = null;
  /**
   * The quality preset picked for this session (§11; D7, docs/bugs/
   * 13-stream-resolution.md task 4). Persists across a monitor switch; the
   * percentage it maps to is recalculated for the new screen.
   *
   * Starts at `quality`, which is the uncapped picture this window has
   * always opened with.
   */
  quality: QualityPreset = 'quality';
  /**
   * The host's own physical display modes, as last fetched, and the reason
   * when there are none (docs/bugs/16-host-display-mode.md #4; ADR 0048).
   * `null` reason with an empty list means "not fetched yet", the same
   * "empty until first fetched" convention `monitors` uses.
   */
  hostDisplayModes: HostDisplayModesDto = { modes: [], reason: null };
  /** Whether the host's screen is to be as large as this window (ADR 0197). */
  fitHost = false;
  /** How the host's virtual display stands; `undefined` until asked. */
  virtualDisplay: VirtualDisplayStatus | null | undefined = undefined;
  /**
   * The host resolution most recently picked, as a {@link hostResolutionKey},
   * so the select can show it selected across a re-render.
   *
   * `null` until the guest picks one, which is not the same as "nothing is
   * selected": the host announces no current mode of its own, so a `null`
   * here falls back to the watched monitor's announced size — which *is* the
   * resolution the host computer is sitting at right now.
   */
  hostResolution: string | null = null;
  /**
   * Whether a recording request has already been sent this session.
   *
   * Only so the button can stop inviting a second press while the first is
   * unanswered. It is not a claim about the host's decision, and it never
   * turns into one: the badge over the picture is the only thing that says
   * whether a recording is running.
   */
  recordAsked = false;
  /**
   * When the host's clipboard last arrived, in `Date.now()` milliseconds, or
   * `0` for never (docs/bugs/10-clipboard-auto.md #2; ADR 0046).
   *
   * The fact only — the text itself is never kept here or anywhere else in
   * this module (§15). Mirrors `clipboardSyncedAt` in `main.ts`'s host panel.
   */
  clipboardSyncedAt = 0;
}

/** What the toolbar hands back to whoever mounted it, once, at mount. */
export interface ToolbarControls {
  /** Re-render, after state the toolbar shows but does not own has changed. */
  redraw(): void;
  /** Collapse or expand — the same thing the button does, for the hotkey. */
  toggleCollapsed(): void;
}

/** Callbacks the toolbar needs beyond IPC. */
export interface ToolbarHooks {
  /** Show or hide the chat panel; returns the new visible state. */
  toggleChat(): boolean;
  /** Whether the chat panel is visible right now. */
  chatVisible(): boolean;
  /**
   * Opens the file manager beside this window, or raises it (ADR 0124).
   *
   * A window of its own, so there is no open or closed state for the button
   * to show; a host that has not granted `file_browse` is explained inside it
   * rather than by the button going away.
   */
  openFiles(): void;
  /**
   * Whether the host has offered this guest a file nobody here has answered
   * yet (ADR 0124). Offers are answered in the file manager, so without a
   * mark on its button one could wait there unseen for as long as the
   * session lasts.
   */
  filesPending(): boolean;
  /** Show or hide the terminal; returns the new visible state. */
  toggleTerminal(): boolean;
  /** Whether the terminal panel is visible right now. */
  terminalVisible(): boolean;
  /**
   * Whether a message arrived while the panel was closed.
   *
   * The panel starts hidden, so without a mark on the button a message from
   * the host is something the guest simply never sees. A flag, not a count:
   * "there is something to read" is the whole of what the button has to say.
   */
  chatUnread(): boolean;
  /**
   * Whether the host's sound has reached this window (ADR 0171). The Sound
   * button shows only then: a host with no sound to send would leave it
   * promising something that is not there.
   */
  hostAudio(): boolean;
  /**
   * How the picture is laid out right now (§11).
   *
   * Read, never held: the window owns the layout, because the same three
   * modes are reachable from a hotkey that never goes through here.
   */
  displayMode(): DisplayMode;
  /** Asks the window to lay the picture out differently. */
  setDisplayMode(mode: DisplayMode): void;
  /**
   * The scale the picture is drawn at right now, as a whole percentage.
   *
   * Read, never held, for the same reason `displayMode` is: the window owns
   * the zoom, and Ctrl+wheel moves it without passing through here.
   */
  zoomPercent(): number;
  /** Asks the window to zoom by `steps` notches, positive being closer in. */
  zoomBy(steps: number): void;
  /** Whether the window is full screen right now. */
  fullscreen(): boolean;
  /** Asks the window to enter or leave full screen. */
  toggleFullscreen(): void;
  /**
   * Whether this host sends its cursor on its own channel (§11).
   *
   * `false` means the host is still drawing the cursor into the picture, and
   * the switch below has nothing to switch: turning a local overlay on would
   * put a second cursor next to the real one.
   */
  cursorChannel(): boolean;
  /** Whether the local cursor overlay is being drawn right now. */
  localCursor(): boolean;
  /** Turns the local cursor overlay on or off. */
  toggleLocalCursor(): void;
  /**
   * How fingers drive this window, or `null` while there is no touch screen
   * to drive it with, in which case neither touch control is shown
   * (ADR 0196).
   */
  touchMode(): TouchMode | null;
  /** Switches between the two touch modes. */
  toggleTouchMode(): void;
  /** Whether the row of extra keys is on screen. */
  keysVisible(): boolean;
  /** Shows or hides the row of extra keys. */
  toggleKeys(): void;
  /** Whether the device's own keyboard is asked for (ADR 0211). */
  typing(): boolean;
  /** Asks for the device's own keyboard, or folds it away. */
  toggleKeyboard(): void;
  /** Presses a button of the phone being watched; `null` for a computer. */
  phone(): ((button: PhoneButton) => void) | null;
  /** This window's picture area, for a host screen made to fit it (ADR 0197). */
  windowSize(): WindowSize;
  /** The preset a new window opens with: the data saver on mobile data. */
  openingQuality(): QualityPreset;
  /** The preset is now this one; the window's own picture ceiling follows. */
  qualityChanged(preset: QualityPreset): void;
  /** Handed the controls above once, at mount. */
  bind(controls: ToolbarControls): void;
}

/** What an Android phone has below its screen (ADR 0212). */
export type PhoneButton = 'back' | 'home' | 'recents';

const PHONE_ICONS: Readonly<Record<PhoneButton, TemplateResult>> = {
  back: PHONE_BACK_ICON,
  home: PHONE_HOME_ICON,
  recents: PHONE_RECENTS_ICON,
};

function phoneButtons(hooks: ToolbarHooks, locale: Locale): TemplateResult[] {
  const press = hooks.phone();
  if (press === null) {
    return [];
  }
  return (['back', 'home', 'recents'] as const).map((button) => {
    const name = t(locale, `toolbar.phone.${button}`);
    return html`<button
      type="button"
      class="toolbar-btn"
      data-testid="toolbar-phone-${button}"
      aria-label=${name}
      title=${name}
      @click=${() => press(button)}
    >
      ${PHONE_ICONS[button]}
    </button>`;
  });
}

const ICONS = {
  handle: GRIP_ICON,
  settings: SETTINGS_ICON,
  monitor: monitorNumberIcon,
  files: FOLDER_ICON,
  filesPending: FOLDER_DOT_ICON,
  terminal: TERMINAL_ICON,
  chat: CHAT_ICON,
  chatUnread: CHAT_DOT_ICON,
  mic: MIC_ICON,
  micOff: MIC_OFF_ICON,
  sound: SOUND_ICON,
  soundOff: SOUND_OFF_ICON,
  record: RECORD_ICON,
  // Keys: Ctrl+Alt+Del is a key press sent to the other machine. The bolt
  // this used to wear said "power" or "fast", not "keys".
  cad: KEYBOARD_ICON,
  touchTrackpad: TOUCHPAD_ICON,
  touchDirect: POINTER_ICON,
  keys: KEYS_ICON,
  fullscreen: MAXIMIZE_ICON,
  fullscreenExit: MINIMIZE_ICON,
  collapse: CHEVRON_UP_ICON,
  expand: CHEVRON_DOWN_ICON,
};

/**
 * Renders the toolbar into `container`.
 *
 * Pure render: every state change goes through {@link renderToolbar} again,
 * which makes the whole surface a function of {@link ToolbarState} and keeps
 * the drag/press handlers the only imperative parts.
 */
export function renderToolbar(
  container: HTMLElement,
  state: ToolbarState,
  locale: Locale,
  hooks: ToolbarHooks,
  actions: {
    toggleCollapsed(): void;
    openPopover(which: 'settings' | 'monitors' | null): void;
    setDisplayMode(mode: DisplayMode): void;
    toggleFullscreen(): void;
    toggleLocalCursor(): void;
    toggleMic(): void;
    toggleSound(): void;
    sendCad(): void;
    askToRecord(): void;
    askToPower(mode: 'reboot' | 'shutdown'): void;
    pickMonitor(id: number): void;
    pickQuality(preset: QualityPreset): void;
    pickHostResolution(key: string): void;
    fitHostScreen(on: boolean): void;
    zoomBy(steps: number): void;
    beginDrag(event: PointerEvent): void;
    nudge(dx: number, dy: number): void;
  },
): void {
  const chatOn = hooks.chatVisible();
  const filesPending = hooks.filesPending();
  const terminalOn = hooks.terminalVisible();
  const touchMode = hooks.touchMode();
  // Only worth showing while the panel is closed: with it open the message is
  // already on screen, and a mark next to it would be a second claim about the
  // same thing.
  const chatUnread = !chatOn && hooks.chatUnread();
  const monitorLabel = state.activeMonitor === null ? '1' : String(state.activeMonitor + 1);
  // The watched monitor's own size, for filtering resolution options by it
  // (task 4.2) — `null` until it is known, which keeps only `native` on
  // offer rather than guessing. `state.monitors` defaults to `[]` on a real
  // `ToolbarState`; the `?? []` only guards a test harness that built one by
  // hand without it.
  const activeMonitorInfo = (state.monitors ?? []).find(
    (monitor) => monitor.id === (state.activeMonitor ?? 0),
  );
  // Same guard as `activeMonitorInfo` above, for the same reason: a real
  // `ToolbarState` always has this field, but a test harness building one by
  // hand as a bare object literal may not (docs/bugs/16-host-display-mode.md
  // #4).
  const hostDisplayModes = state.hostDisplayModes ?? { modes: [], reason: null };
  const hostResolutions = hostResolutionsFrom(hostDisplayModes.modes);
  // Nothing picked yet means the host is still at the size it announced for
  // the monitor being watched, so that is what the select shows selected —
  // never a blank, and never the first row of a list the guest did not choose.
  const selectedHostResolution =
    state.hostResolution ?? (activeMonitorInfo ? hostResolutionKey(activeMonitorInfo) : null);

  const fitHost = state.fitHost ?? false;
  // The screen being watched is this window's own while the switch is on, and
  // its size follows the window, so there is no resolution to pick.
  const hostResolutionRow: TemplateResult = html`
    <label class="toolbar-pop-row">
        <span>${t(locale, 'toolbar.settings.hostResolution')}</span>
        ${hostDisplayModes.modes.length === 0
          ? html`<span data-testid="toolbar-host-resolution-empty">
              ${t(locale, hostResolutionEmptyKey(hostDisplayModes.reason))}
            </span>`
          : html`<select
              data-testid="toolbar-host-resolution"
              @change=${(event: Event) =>
                actions.pickHostResolution((event.target as HTMLSelectElement).value)}
            >
              ${hostResolutions.map(
                (resolution) =>
                  html`<option
                    value=${hostResolutionKey(resolution)}
                    ?selected=${hostResolutionKey(resolution) === selectedHostResolution}
                  >
                    ${resolution.width}×${resolution.height}
                  </option>`,
              )}
            </select>`}
      </label>
      <p class="toolbar-pop-note" data-testid="toolbar-host-resolution-warning">
        ${t(locale, 'toolbar.settings.hostResolutionWarning')}
      </p>
  `;

  const settingsPopover: TemplateResult =
    state.openPopover === 'settings'
      ? html`
          <div class="toolbar-pop" role="dialog" aria-label=${t(locale, 'toolbar.settings')}>
            <label class="toolbar-pop-row">
              <span>${t(locale, 'toolbar.settings.displayMode')}</span>
              <select
                data-testid="toolbar-display-mode"
                @change=${(event: Event) =>
                  actions.setDisplayMode((event.target as HTMLSelectElement).value as DisplayMode)}
              >
                ${DISPLAY_MODES.map(
                  (mode) =>
                    html`<option value=${mode} ?selected=${mode === hooks.displayMode()}>
                      ${t(locale, `toolbar.display.${mode}` as TranslationKeyAlias)}
                    </option>`,
                )}
              </select>
            </label>
            ${hooks.displayMode() === 'scaled'
              ? html`
                  <!-- "Zoom" is the one picture size with a number behind it,
                       and until now there was no way to move that number from
                       here: the entry looked identical to "Actual size" and
                       read as broken. -->
                  <div class="toolbar-pop-row" data-testid="toolbar-zoom">
                    <span>${t(locale, 'toolbar.settings.zoom')}</span>
                    <span class="toolbar-zoom">
                      <button
                        type="button"
                        data-testid="toolbar-zoom-out"
                        aria-label=${t(locale, 'toolbar.zoom.out')}
                        title=${t(locale, 'toolbar.zoom.out')}
                        @click=${() => actions.zoomBy(-1)}
                      >
                        −
                      </button>
                      <output data-testid="toolbar-zoom-value">${hooks.zoomPercent()}%</output>
                      <button
                        type="button"
                        data-testid="toolbar-zoom-in"
                        aria-label=${t(locale, 'toolbar.zoom.in')}
                        title=${t(locale, 'toolbar.zoom.in')}
                        @click=${() => actions.zoomBy(1)}
                      >
                        +
                      </button>
                    </span>
                  </div>
                `
              : html``}
            <label class="toolbar-pop-row">
              <span>${t(locale, 'toolbar.settings.quality')}</span>
              <select
                data-testid="toolbar-quality"
                @change=${(event: Event) =>
                  actions.pickQuality((event.target as HTMLSelectElement).value as QualityPreset)}
              >
                ${QUALITY_PRESETS.map(
                  (preset) =>
                    html`<option value=${preset} ?selected=${preset === state.quality}>
                      ${t(locale, `toolbar.quality.${preset}` as TranslationKeyAlias)}
                    </option>`,
                )}
              </select>
            </label>
            <label class="toolbar-pop-row">
              <span>${t(locale, 'toolbar.settings.fitHost')}</span>
              <input
                type="checkbox"
                data-testid="toolbar-fit-host"
                .checked=${fitHost}
                ?disabled=${!fitHost && !canFitHost(state.virtualDisplay)}
                @change=${(event: Event) =>
                  actions.fitHostScreen((event.target as HTMLInputElement).checked)}
              />
            </label>
            <p class="toolbar-pop-note" data-testid="toolbar-fit-host-note" role="status">
              ${t(locale, fitHostNoteKey(state.virtualDisplay, fitHost))}
            </p>
            ${fitHost ? html`` : hostResolutionRow}
            ${hooks.cursorChannel()
              ? html`
                  <label class="toolbar-pop-row">
                    <span>${t(locale, 'toolbar.settings.localCursor')}</span>
                    <input
                      type="checkbox"
                      data-testid="toolbar-local-cursor"
                      .checked=${hooks.localCursor()}
                      @change=${actions.toggleLocalCursor}
                    />
                  </label>
                `
              : html`<p class="toolbar-pop-note" data-testid="toolbar-cursor-embedded">
                  ${t(locale, 'toolbar.settings.cursorEmbedded')}
                </p>`}
            <!-- ADR 0084. Two buttons rather than a mode picker and one
                 button: they are different decisions, and only one of them
                 ends remote access until somebody walks to the machine. The
                 warning under them says which. -->
            <div class="toolbar-pop-row toolbar-power" data-testid="toolbar-power">
              <button
                type="button"
                data-testid="toolbar-reboot"
                @click=${() => actions.askToPower('reboot')}
              >
                ${t(locale, 'reboot.ask.reboot')}
              </button>
              <button
                type="button"
                data-testid="toolbar-shutdown"
                @click=${() => actions.askToPower('shutdown')}
              >
                ${t(locale, 'reboot.ask.shutdown')}
              </button>
            </div>
            <p class="toolbar-pop-note" data-testid="toolbar-shutdown-warning">
              ${t(locale, 'reboot.ask.shutdownWarning')}
            </p>
            <!-- The hotkeys are listed, and changed, in the main window's
                 settings (ADR 0174): eight rows of chords made this popover
                 a reference card instead of a few switches. -->
          </div>
        `
      : html``;

  const monitorsPopover: TemplateResult =
    state.openPopover === 'monitors'
      ? html`
          <div class="toolbar-pop" role="dialog" aria-label=${t(locale, 'toolbar.monitors')}>
            ${state.monitors.length === 0
              ? html`<p class="toolbar-pop-note">${t(locale, 'toolbar.monitors.empty')}</p>`
              : html`
                  <ul class="toolbar-monitor-list">
                    ${state.monitors.map(
                      (monitor) => html`
                        <li>
                          <button
                            type="button"
                            data-testid="toolbar-monitor-option"
                            class=${monitor.id === state.activeMonitor ? 'is-active' : ''}
                            aria-pressed=${monitor.id === state.activeMonitor ? 'true' : 'false'}
                            @click=${() => actions.pickMonitor(monitor.id)}
                          >
                            ${t(locale, 'toolbar.monitors.entry', String(monitor.id + 1))}
                            ${monitor.width > 0
                              ? html`<span class="toolbar-monitor-size"
                                  >${monitor.width}×${monitor.height}</span
                                >`
                              : html``}
                          </button>
                        </li>
                      `,
                    )}
                  </ul>
                `}
          </div>
        `
      : html``;

  const chatButton: TemplateResult = html`
    <button
      type="button"
      class="toolbar-btn ${chatOn ? 'is-active' : ''}"
      data-testid="toolbar-chat"
      aria-label=${t(locale, chatUnread ? 'toolbar.chat.unread' : 'toolbar.chat')}
      title=${t(locale, chatUnread ? 'toolbar.chat.unread' : 'toolbar.chat')}
      aria-pressed=${chatOn ? 'true' : 'false'}
      @click=${() => hooks.toggleChat()}
    >
      ${chatUnread ? ICONS.chatUnread : ICONS.chat}
    </button>
  `;

  const filesButton: TemplateResult = html`
    <button
      type="button"
      class="toolbar-btn"
      data-testid="toolbar-files"
      aria-label=${t(locale, filesPending ? 'toolbar.files.pending' : 'toolbar.files')}
      title=${t(locale, filesPending ? 'toolbar.files.pending' : 'toolbar.files')}
      @click=${() => hooks.openFiles()}
    >
      ${filesPending ? ICONS.filesPending : ICONS.files}
    </button>
  `;

  // The press must not take the focus from the field the keyboard types into:
  // the click after it would find the keyboard gone and bring it back.
  const keyboardButton: TemplateResult = html`
    <button
      type="button"
      class="toolbar-btn ${hooks.typing() ? 'is-active' : ''}"
      data-testid="toolbar-keyboard"
      aria-label=${t(locale, 'keys.keyboard')}
      title=${t(locale, 'keys.keyboard')}
      aria-pressed=${hooks.typing() ? 'true' : 'false'}
      @mousedown=${(event: Event) => event.preventDefault()}
      @click=${() => hooks.toggleKeyboard()}
    >
      ${KEYBOARD_ICON}
    </button>
  `;

  const buttons: TemplateResult = state.collapsed
    ? html`
        <!-- Collapsed hides every button but the way back — except the chat,
             while a message nobody has read yet is waiting in it or it is
             open: an unread message is the one thing that must not be folded
             away, and a chat opened from here needs a way to close again.
             A file the host offered is the same kind of thing waiting.
             A phone has no keyboard until one is asked for, and starts with
             the toolbar folded (ADR 0211). Nor has it a way back on another
             phone's screen (ADR 0214). -->
        ${chatUnread || chatOn ? chatButton : ''} ${filesPending ? filesButton : ''}
        ${touchMode === null ? '' : [phoneButtons(hooks, locale), keyboardButton]}
        <button
          type="button"
          class="toolbar-btn"
          data-testid="toolbar-expand"
          aria-label=${t(locale, 'toolbar.expand')}
          title=${t(locale, 'toolbar.expand')}
          @click=${actions.toggleCollapsed}
        >
          ${ICONS.expand}
        </button>
      `
    : html`
        <button
          type="button"
          class="toolbar-btn"
          data-testid="toolbar-settings"
          aria-label=${t(locale, 'toolbar.settings')}
          title=${t(locale, 'toolbar.settings')}
          aria-expanded=${state.openPopover === 'settings' ? 'true' : 'false'}
          @click=${() => actions.openPopover(state.openPopover === 'settings' ? null : 'settings')}
        >
          ${ICONS.settings}
        </button>
        <button
          type="button"
          class="toolbar-btn"
          data-testid="toolbar-monitors"
          aria-label=${t(locale, 'toolbar.monitors')}
          title=${t(locale, 'toolbar.monitors')}
          aria-expanded=${state.openPopover === 'monitors' ? 'true' : 'false'}
          @click=${() => actions.openPopover(state.openPopover === 'monitors' ? null : 'monitors')}
        >
          ${ICONS.monitor(monitorLabel)}
        </button>
        ${phoneButtons(hooks, locale)}
        ${chatButton}
        ${filesButton}
        <button
          type="button"
          class="toolbar-btn ${terminalOn ? 'is-active' : ''}"
          data-testid="toolbar-terminal"
          aria-label=${t(locale, 'toolbar.terminal')}
          title=${t(locale, 'toolbar.terminal')}
          aria-pressed=${terminalOn ? 'true' : 'false'}
          @click=${() => hooks.toggleTerminal()}
        >
          ${ICONS.terminal}
        </button>
        <button
          type="button"
          class="toolbar-btn ${state.micOn ? 'is-active' : ''}"
          data-testid="toolbar-mic"
          aria-label=${t(locale, 'toolbar.mic')}
          title=${t(locale, 'toolbar.mic')}
          aria-pressed=${state.micOn ? 'true' : 'false'}
          @click=${actions.toggleMic}
        >
          ${state.micOn ? ICONS.mic : ICONS.micOff}
        </button>
        ${hooks.hostAudio()
          ? html`<button
              type="button"
              class="toolbar-btn ${state.soundMuted ? '' : 'is-active'}"
              data-testid="toolbar-sound"
              aria-label=${t(locale, 'toolbar.sound')}
              title=${t(locale, 'toolbar.sound')}
              aria-pressed=${state.soundMuted ? 'false' : 'true'}
              @click=${actions.toggleSound}
            >
              ${state.soundMuted ? ICONS.soundOff : ICONS.sound}
            </button>`
          : html``}
        <!-- No file button and no clipboard indicator: both were doors onto
             something that now happens by itself. Files travel on the
             ordinary Ctrl+C/Ctrl+V a person already uses (ADR 0047), and
             clipboard sync runs in both directions for as long as the grants
             are live (ADR 0046) — a button offering to do either was offering
             work nobody had to ask for. The transient note below stays: it is
             the fact of a sync, which is still worth saying once. -->
        ${Date.now() - state.clipboardSyncedAt < CLIPBOARD_NOTE_MS
          ? html`<span class="toolbar-clipboard-note" data-testid="toolbar-clipboard-note">
              ${t(locale, 'status.clipboardSynced')}
            </span>`
          : html``}
        <button
          type="button"
          class="toolbar-btn ${state.recordAsked ? 'is-active' : ''}"
          data-testid="toolbar-record"
          aria-label=${t(locale, state.recordAsked ? 'toolbar.record.asked' : 'toolbar.record')}
          title=${t(locale, state.recordAsked ? 'toolbar.record.asked' : 'toolbar.record')}
          ?disabled=${state.recordAsked}
          @click=${actions.askToRecord}
        >
          ${ICONS.record}
        </button>
        <!-- Never disabled. It used to gray itself out on the sas_available
             command, which answered "is *this* machine Windows?" about the
             guest's own computer — a fact about the wrong end of the session,
             since the sequence is delivered on the host. The honest answer
             only exists after asking, and it comes back as SasAck. -->
        <button
          type="button"
          class="toolbar-btn"
          data-testid="toolbar-cad"
          aria-label=${t(locale, 'toolbar.cad')}
          title=${t(locale, 'toolbar.cad')}
          @click=${actions.sendCad}
        >
          ${ICONS.cad}
        </button>
        ${touchMode === null
          ? html``
          : html`<button
                type="button"
                class="toolbar-btn"
                data-testid="toolbar-touch-mode"
                aria-label=${t(locale, `toolbar.touch.${touchMode}`)}
                title=${t(locale, `toolbar.touch.${touchMode}`)}
                @click=${() => hooks.toggleTouchMode()}
              >
                ${touchMode === 'trackpad' ? ICONS.touchTrackpad : ICONS.touchDirect}
              </button>
              <button
                type="button"
                class="toolbar-btn ${hooks.keysVisible() ? 'is-active' : ''}"
                data-testid="toolbar-keys"
                aria-label=${t(locale, 'toolbar.keys')}
                title=${t(locale, 'toolbar.keys')}
                aria-pressed=${hooks.keysVisible() ? 'true' : 'false'}
                @click=${() => hooks.toggleKeys()}
              >
                ${ICONS.keys}
              </button>`}
        <button
          type="button"
          class="toolbar-btn ${hooks.fullscreen() ? 'is-active' : ''}"
          data-testid="toolbar-fullscreen"
          aria-label=${t(locale, hooks.fullscreen() ? 'toolbar.fullscreen.exit' : 'toolbar.fullscreen')}
          title=${t(locale, hooks.fullscreen() ? 'toolbar.fullscreen.exit' : 'toolbar.fullscreen')}
          aria-pressed=${hooks.fullscreen() ? 'true' : 'false'}
          @click=${actions.toggleFullscreen}
        >
          ${hooks.fullscreen() ? ICONS.fullscreenExit : ICONS.fullscreen}
        </button>
        <button
          type="button"
          class="toolbar-btn"
          data-testid="toolbar-collapse"
          aria-label=${t(locale, 'toolbar.collapse')}
          title=${t(locale, 'toolbar.collapse')}
          @click=${actions.toggleCollapsed}
        >
          ${ICONS.collapse}
        </button>
      `;

  const tree: TemplateResult = html`
    <div class="toolbar ${state.collapsed ? 'toolbar-collapsed' : ''}" data-testid="toolbar">
      <button
        type="button"
        class="toolbar-btn toolbar-handle"
        data-testid="toolbar-handle"
        aria-label=${t(locale, 'toolbar.dragHandle')}
        title=${t(locale, 'toolbar.dragHandle')}
        @pointerdown=${(event: PointerEvent) => actions.beginDrag(event)}
        @keydown=${(event: KeyboardEvent) => {
          const step = event.shiftKey ? 32 : 8;
          if (event.key === 'ArrowLeft') {
            event.preventDefault();
            actions.nudge(-step, 0);
          } else if (event.key === 'ArrowRight') {
            event.preventDefault();
            actions.nudge(step, 0);
          } else if (event.key === 'ArrowUp') {
            event.preventDefault();
            actions.nudge(0, -step);
          } else if (event.key === 'ArrowDown') {
            event.preventDefault();
            actions.nudge(0, step);
          }
        }}
      >
        ${ICONS.handle}
      </button>
      ${buttons}
    </div>
    ${settingsPopover} ${monitorsPopover}
  `;
  render(tree, container);
}

/** Local alias so the resolution keys stay type-checked without widening the union. */
type TranslationKeyAlias = Parameters<typeof t>[1];

/** Minimum on-screen inset the drag clamps to. */
const TOOLBAR_INSET = 8;

/**
 * How often this window asks whether the host's clipboard arrived
 * (docs/bugs/10-clipboard-auto.md #2).
 *
 * Not the OS-facing poll — that one is `CLIPBOARD_POLL_INTERVAL_MS` in
 * `crates/core/src/constants.rs`, on its own dedicated thread (ADR 0027).
 * This is only how often this window's own IPC check runs, on the same
 * cadence `startChatPolling`'s own default uses.
 */
const CLIPBOARD_SYNC_POLL_INTERVAL_MS = 1000;

/**
 * Wires the toolbar to the DOM: render loop, drag, popovers, and IPC.
 *
 * Returns a stop function that removes the global listeners; the container
 * itself lives and dies with the view window.
 */
export function mountToolbar(
  container: HTMLElement,
  locale: Locale,
  peer: string,
  commands: ToolbarCommands,
  hooks: ToolbarHooks,
  clipboardPollIntervalMs = CLIPBOARD_SYNC_POLL_INTERVAL_MS,
): () => void {
  const state = new ToolbarState();
  state.quality = hooks.openingQuality();
  hooks.qualityChanged(state.quality);
  const root = container.closest('#view') ?? document.body;

  const position = { left: TOOLBAR_INSET, top: TOOLBAR_INSET };

  function clampToViewport(): void {
    const bounds = root.getBoundingClientRect();
    const width = container.offsetWidth || 1;
    const height = container.offsetHeight || 1;
    position.left = Math.max(
      TOOLBAR_INSET,
      Math.min(position.left, Math.max(TOOLBAR_INSET, bounds.width - width - TOOLBAR_INSET)),
    );
    position.top = Math.max(
      TOOLBAR_INSET,
      Math.min(position.top, Math.max(TOOLBAR_INSET, bounds.height - height - TOOLBAR_INSET)),
    );
  }

  function paint(): void {
    container.style.left = `${position.left}px`;
    container.style.top = `${position.top}px`;
  }

  function draw(): void {
    renderToolbar(container, state, locale, hooks, actions);
    paint();
  }

  /** The monitor being watched, if this window has been told about it. */
  function watchedMonitor(): MonitorDto | undefined {
    return state.monitors.find((entry) => entry.id === (state.activeMonitor ?? 0));
  }

  /**
   * Tells the host what the current preset comes to on the watched screen.
   *
   * Sent on every change *and* once at mount, which is the part that used to
   * be missing: until this window said something, the host had no preset to
   * hold the picture at and ran its own adaptive controller instead — so the
   * picture drifted between sharp and soft on its own for the whole session,
   * whatever the selector said (§11; docs/bugs/07-video-quality.md).
   */
  function sendQuality(): void {
    const scale = scalePercentFor(state.quality, watchedMonitor());
    const sharp = state.quality === 'quality';
    const maxKbps = maxKbpsFor(state.quality);
    void commands.viewSetScale(peer, scale, fpsFor(state.quality), sharp, maxKbps).catch(() => {
      // The host refused (grant gone, an old peer) or the session ended:
      // the selector keeps showing what was asked for, and the picture
      // simply does not change.
    });
  }

  /**
   * The resolution the host's screen is at right now: the one the guest
   * picked, or — until it picks one — the size the watched monitor itself
   * announced, which is the same thing said by the other side.
   */
  function hostResolutionNow(): string | null {
    if (state.hostResolution !== null) {
      return state.hostResolution;
    }
    const monitor = watchedMonitor();
    return monitor ? hostResolutionKey(monitor) : null;
  }

  /**
   * Switches the host's own screen to the resolution now selected.
   *
   * Does nothing at all when there is nothing to do it with: no announced
   * modes (no `display_mode` grant, or a platform that cannot switch), or a
   * resolution the announced list does not contain. Silence here is the
   * right answer — the host's screen is not this window's to guess at.
   *
   * The first mode at that size is the one asked for: a current host
   * announces exactly one, already carrying the rate its screen runs at,
   * and an older one announces its highest rate first.
   */
  function applyHostResolution(): void {
    const key = hostResolutionNow();
    const resolution = hostResolutionsFrom(state.hostDisplayModes.modes).find(
      (entry) => hostResolutionKey(entry) === key,
    );
    const mode = resolution?.modes[0];
    if (!mode) {
      return;
    }
    void commands.hostDisplaySetMode(peer, mode.id).catch(() => {
      // The host's `display_mode` grant is gone, the id is stale, or the
      // session ended: the select keeps showing what was asked for, and the
      // host's own monitor simply does not change — the same "refused is not
      // shown as an error" contract `pickQuality` follows.
    });
  }

  /**
   * The host has another set of screens: its virtual one came, changed or
   * went. The host shows the virtual one by itself, and goes back by itself,
   * so this only follows: the list, the mark on it, and the preset, whose
   * percentage was worked out from the screen before.
   */
  function onHostScreensChanged(): void {
    const { status } = fit;
    state.activeMonitor = status?.state === 'ready' ? status.monitor_id : null;
    state.hostDisplayModes = { modes: [], reason: null };
    state.hostResolution = null;
    void commands
      .monitorsList(peer)
      .then((monitors) => {
        state.monitors = monitors;
        draw();
      })
      .catch(() => {
        // The session is over; there is no list to show.
      })
      .finally(sendQuality);
  }

  const fit = new WindowFit(peer, commands, hooks.windowSize, (screensChanged) => {
    state.fitHost = fit.on;
    state.virtualDisplay = fit.status;
    if (screensChanged) {
      onHostScreensChanged();
    }
    draw();
  });

  const actions = {
    toggleCollapsed(): void {
      state.collapsed = !state.collapsed;
      state.openPopover = null;
      draw();
    },
    openPopover(which: 'settings' | 'monitors' | null): void {
      state.openPopover = which;
      if (which === 'settings') {
        void fit.refresh();
      }
      // Settings needs the list too, to filter resolution options by the
      // watched monitor's size (task 4.2) — not only the monitors popover.
      if ((which === 'monitors' || which === 'settings') && state.monitors.length === 0) {
        void commands
          .monitorsList(peer)
          .then((monitors) => {
            state.monitors = monitors;
            draw();
          })
          .catch(() => {
            // The host refused or the session is gone; the popover shows its
            // empty note instead of a list that would silently do nothing.
            state.monitors = [];
            draw();
          });
      }
      // The host's own display modes live only in the settings popover
      // (docs/bugs/16-host-display-mode.md #4); "not fetched yet" and
      // "genuinely empty" both start as an empty list with no reason, so
      // this only re-fetches while neither has arrived.
      if (
        which === 'settings' &&
        state.hostDisplayModes.modes.length === 0 &&
        state.hostDisplayModes.reason === null
      ) {
        void commands
          .hostDisplayModes(peer)
          .then((modes) => {
            state.hostDisplayModes = modes;
            draw();
          })
          .catch(() => {
            // The host refused, speaks an older protocol, or the session is
            // gone: the same honest-empty note a genuine `NoModesReported`
            // shows, never a select that silently does nothing.
            state.hostDisplayModes = { modes: [], reason: 'no_modes_reported' };
            draw();
          });
      }
      draw();
    },
    setDisplayMode(mode: DisplayMode): void {
      // The window owns the layout; this only asks, and then redraws to show
      // whatever the window settled on.
      hooks.setDisplayMode(mode);
      draw();
    },
    toggleFullscreen(): void {
      hooks.toggleFullscreen();
      draw();
    },
    toggleLocalCursor(): void {
      hooks.toggleLocalCursor();
      draw();
    },
    toggleMic(): void {
      const next = !state.micOn;
      void commands
        .micToggle(peer, next)
        .then(() => {
          state.micOn = next;
          draw();
        })
        .catch(() => {
          // Refused (no input grant, or no microphone capture on this
          // device; ADR 0147): stay off and say so.
          state.micOn = false;
          draw();
        });
    },
    toggleSound(): void {
      const next = !state.soundMuted;
      void commands
        .viewAudioMute(peer, next)
        .then(() => {
          state.soundMuted = next;
          draw();
        })
        .catch(() => {
          // The view is gone: the button keeps saying what the speakers
          // last did rather than claim a change that never happened.
          draw();
        });
    },
    sendCad(): void {
      void commands.sasRequest(peer).catch(() => {
        // The session ended, or this guest holds no `input` grant: the host's
        // own screen simply does not change. Whether the host managed to
        // synthesize the sequence is a separate answer that arrives as
        // `SasAck` — an unelevated host with no helper service installed is
        // refused by Windows itself (ADR 0043).
      });
    },
    askToRecord(): void {
      state.recordAsked = true;
      draw();
      void commands.recordRequest(peer).catch(() => {
        // The request never left (no live view, or the session ended): offer
        // the button again rather than leave it looking like someone is
        // considering a question nobody was asked.
        state.recordAsked = false;
        draw();
      });
    },
    /**
     * Asks the host to go down (ADR 0084).
     *
     * The popover closes on the way out: this is the one control in it whose
     * result is the window disappearing, and leaving a menu open over a
     * picture that is about to stop updating reads as a hang.
     *
     * No local confirmation dialog, deliberately. The confirmation that
     * matters is the host's, it lasts `REBOOT_WARNING_SECS`, and a second one
     * here would train the person to click through the one that counts. What
     * this side owes is the sentence next to the button saying a shutdown is
     * one-way, and that is rendered whether or not anybody clicks.
     */
    askToPower(mode: 'reboot' | 'shutdown'): void {
      state.openPopover = null;
      draw();
      void commands.rebootRequest(peer, mode).catch(() => {
        // The host is too old to understand the message, or the session
        // ended. Either way nothing is going down, and there is no state here
        // to roll back.
      });
    },
    pickMonitor(id: number): void {
      void commands
        .monitorSelect(peer, id)
        .then(() => {
          state.activeMonitor = id;
          state.openPopover = null;
          // The preset persists across the switch, but the percentage it maps
          // to does not: it was worked out from the old monitor's size (task
          // 4.4), so it is recomputed for the new one.
          sendQuality();
          // The host announces the modes of the monitor it is *targeting*, so
          // the list and the pick both belonged to the old screen. Dropping
          // them back to "not fetched yet" is what makes the next opening of
          // the popover ask again, for this screen.
          state.hostDisplayModes = { modes: [], reason: null };
          state.hostResolution = null;
          draw();
        })
        .catch(() => {
          draw();
        });
    },
    pickQuality(preset: QualityPreset): void {
      state.quality = preset;
      hooks.qualityChanged(preset);
      sendQuality();
      draw();
    },
    pickHostResolution(key: string): void {
      state.hostResolution = key;
      applyHostResolution();
      draw();
    },
    fitHostScreen(on: boolean): void {
      fit.set(on);
    },
    zoomBy(steps: number): void {
      hooks.zoomBy(steps);
      draw();
    },
    beginDrag(event: PointerEvent): void {
      if (event.button !== 0) {
        return;
      }
      event.preventDefault();
      const startX = event.clientX;
      const startY = event.clientY;
      const startLeft = position.left;
      const startTop = position.top;
      const handle = event.currentTarget as HTMLElement;
      handle.setPointerCapture(event.pointerId);
      const onMove = (move: PointerEvent): void => {
        position.left = startLeft + (move.clientX - startX);
        position.top = startTop + (move.clientY - startY);
        clampToViewport();
        paint();
      };
      const onUp = (): void => {
        handle.removeEventListener('pointermove', onMove);
        handle.removeEventListener('pointerup', onUp);
      };
      handle.addEventListener('pointermove', onMove);
      handle.addEventListener('pointerup', onUp);
    },
    nudge(dx: number, dy: number): void {
      position.left += dx;
      position.top += dy;
      clampToViewport();
      paint();
    },
  };

  // The window drives the layout and full screen from its own hotkeys too, so
  // it needs a way to bring the toolbar back in step with what it just did.
  hooks.bind({
    redraw: draw,
    toggleCollapsed: actions.toggleCollapsed,
  });

  const onPointerDownAnywhere = (event: PointerEvent): void => {
    if (state.openPopover === null) {
      return;
    }
    const target = event.target as Node;
    if (!container.contains(target)) {
      state.openPopover = null;
      draw();
    }
  };
  document.addEventListener('pointerdown', onPointerDownAnywhere, true);

  const onResize = (): void => {
    clampToViewport();
    paint();
    fit.resized();
  };
  window.addEventListener('resize', onResize);

  // docs/bugs/10-clipboard-auto.md #2: the mandatory indicator this window
  // owes the guest now that the host's clipboard can arrive without a press
  // on either side. `clipboard_pull` hands back the text; this callback is
  // the only place that ever sees it, and it only ever checks it is not
  // `null` — the text itself is never assigned to anything (§15).
  const clipboardPollTimer = window.setInterval(() => {
    void commands
      .clipboardPull(peer)
      .then((text) => {
        if (text !== null) {
          state.clipboardSyncedAt = Date.now();
          draw();
        }
      })
      .catch(() => {
        // The session ended between polls; the next tick, or the window
        // closing, is what stops this rather than an error here.
      });
  }, clipboardPollIntervalMs);

  // The monitor list is what turns the opening preset into a percentage, so
  // it is asked for here rather than only when a popover opens: the answer
  // decides what the host is told to hold the picture at, and a preset the
  // host never hears is a preset that does nothing.
  void commands
    .monitorsList(peer)
    .then((monitors) => {
      state.monitors = monitors;
      draw();
    })
    .catch(() => {
      // The host refused or speaks an older protocol. The preset still goes
      // out — on an unknown screen it is the uncapped picture, which is what
      // a session with no preset at all already looked like.
    })
    .finally(sendQuality);

  draw();

  return () => {
    document.removeEventListener('pointerdown', onPointerDownAnywhere, true);
    window.removeEventListener('resize', onResize);
    window.clearInterval(clipboardPollTimer);
    fit.stop();
  };
}
