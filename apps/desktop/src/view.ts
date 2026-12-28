// Remote-view window entry point (design doc §11, §13).
//
// One window per watched host, labelled `view-{peer}`; the peer label and the
// grant it opened with arrive as query-string parameters set by the Rust actor
// that created the window. The label is the pseudonym of §15, never a NodeId.
//
// This file is only wiring: everything with a decision in it lives in
// `view-window.ts` and `view-hotkeys.ts`, which the tests drive directly.

import { html, render } from 'lit-html';

// The emulator's own stylesheet, imported statically so the bundler emits it
// as a file this page links: a dynamic CSS import would arrive as an inline
// `<style>`, which §13's `style-src 'self'` refuses (ADR 0079, ADR 0081).
import '@xterm/xterm/css/xterm.css';

import {
  ChatState,
  startChatPolling,
  tauriChatCommands,
  type ChatCommands,
  type ChatRow,
} from './chat';
import { tauriFileCommands } from './file-transfers';
import { detectLocale, dirOf, t, type Locale } from './i18n';
import { InputOrder } from './input-order';
import { rememberThumbnail, thumbnailFrom } from './peer-thumbnails';
import { mountTerminal, type TerminalControls } from './terminal';
import { followTheme } from './theme';
import {
  ECONOMY_PICTURE_CEILING,
  mountToolbar,
  type PhoneButton,
  tauriToolbarCommands,
  type ToolbarControls,
} from './toolbar';
import {
  decodeViewChunk,
  NativeDecoder,
  nativeDecodingAvailable,
  needsWorker,
  supportedOptionalCodecs,
  type ViewChunk,
  WireCodec,
} from './view-decoder';
import { installHotkeys, loadBindings, localChords, onBindingsChange } from './view-hotkeys';
import { KeyBar } from './view-keys';
import { DecodeMeter, statsOverlay, statsRows, type MediaStats } from './view-stats';
import {
  hostKindOf,
  onMobileData,
  pinchZoom,
  TouchInput,
  TouchModePick,
  type ConnectionInfo,
  type HostKind,
} from './view-touch';
import {
  clampPan,
  cursorCssFor,
  cursorPlacement,
  decodeCursorShape,
  decodeViewFrame,
  defaultLayout,
  effectiveScale,
  evdevOfCode,
  FALLBACK_PICTURE_CEILING,
  frameResized,
  imageRenderingFor,
  installPan,
  isLocalTextTarget,
  isTouch,
  keepPictureSize,
  logicalOfKey,
  NATIVE_PICTURE_CEILING,
  nextDisplayMode,
  paintCursor,
  paintFrame,
  pictureBox,
  pictureOverflows,
  pointerDot,
  recordingBadge,
  shapeChanged,
  streamSizeFor,
  suppressContextMenu,
  terminalWindowStatus,
  ViewInput,
  viewOverlay,
  zoomBy,
  type Box,
  type CursorShape,
  type DisplayMode,
  type InputSink,
  type ViewLayout,
  type ViewStatus,
} from './view-window';
import { displaySizeFor } from './virtual-display';

/**
 * How often the window asks whether the host's cursor changed.
 *
 * Not a frame rate: the *position* is local and instant, and only the bitmap
 * comes from the host. A quarter of a second is well under the time it takes
 * to notice a shape is wrong, and two orders of magnitude cheaper than asking
 * with every frame.
 */
const CURSOR_POLL_INTERVAL_MS = 250;

/**
 * How often the desktop on screen is kept as this host's picture for the
 * connection list.
 *
 * Rare on purpose: it costs a downscale and a JPEG encode, and what it feeds
 * is a thumbnail somebody looks at between sessions, not anything live.
 */
const THUMBNAIL_INTERVAL_MS = 15_000;

/**
 * How often the statistics overlay asks for fresh numbers while it is shown.
 * It is not asked at all while hidden.
 */
const STATS_POLL_INTERVAL_MS = 500;

/**
 * How often the window asks what system the host runs, until it is told: the
 * host names it in a message of its own shortly after the session opens.
 */
const HOST_OS_POLL_MS = 250;
/** How many times it asks. A host too old to say never will. */
const HOST_OS_TRIES = 40;

/** Narrower than this, a window opens with its toolbar folded, in CSS pixels. */
const NARROW_WINDOW_PX = 600;

const params = new URLSearchParams(window.location.search);
const peer = params.get('peer') ?? '';
/**
 * The same host under the name the remembered-hosts list knows it by.
 *
 * `peer` is re-salted every run and is what every IPC command here names;
 * this one survives restarts and is what the picture below is filed under, so
 * the connection list can find it tomorrow.
 */
const host = params.get('host') ?? '';
/**
 * Whether this window is a shell and nothing else (ADR 0101).
 *
 * Set by the actor when the connect asked for a terminal: such a guest never
 * dialled `rd/media/1`, so there is no picture on the way and the host builds
 * no encoder for it. Everything below that is about a picture — the frame loops, the
 * cursor, the thumbnail, the pan and zoom, the overlay that would otherwise
 * sit at "waiting for the host's picture" forever — is left unstarted rather
 * than started and ignored.
 */
const terminalOnly = params.get('terminal') === '1';
const canvas = document.querySelector<HTMLCanvasElement>('#screen');
const cursorLayer = document.querySelector<HTMLCanvasElement>('#cursor');
const surface = document.querySelector<HTMLElement>('#view');
const toolbarRootElement = document.querySelector<HTMLElement>('#toolbar-root');
const overlay = document.querySelector<HTMLElement>('#overlay');
const recordingIndicator = document.querySelector<HTMLElement>('#recording-indicator');
const statsElement = document.querySelector<HTMLElement>('#stats-overlay');
const chatPanel = document.querySelector<HTMLElement>('#chat-panel');
const watchOnlyNote = document.querySelector<HTMLElement>('#watch-only');
const keysPanel = document.querySelector<HTMLElement>('#keys-panel');
const terminalPanel = document.querySelector<HTMLElement>('#terminal-panel');
const terminalChrome = document.querySelector<HTMLElement>('#terminal-chrome');
const terminalScreen = document.querySelector<HTMLElement>('#terminal-screen');
const locale: Locale = detectLocale(navigator);

document.documentElement.lang = locale;
document.documentElement.dir = dirOf(locale);
followTheme();
canvas?.setAttribute('role', 'img');
canvas?.setAttribute('aria-label', t(locale, 'view.canvasLabel'));

async function invoker(): Promise<(cmd: string, args?: unknown) => Promise<unknown>> {
  const { invoke } = await import('@tauri-apps/api/core');
  return invoke as (cmd: string, args?: unknown) => Promise<unknown>;
}

/// Ends the session. Closing this window and revoking are one switch, not two.
async function endSession(): Promise<void> {
  const invoke = await invoker();
  await invoke('session_revoke', { args: { peer } });
}

// Pointer motion is sent at most once per frame, newest position only. A
// high-rate mouse otherwise floods the host's single input queue, and a click
// waits behind every move sent before it. A press and a wheel first send the
// pending move, so both still land where the pointer is.
let pendingMove: { x: number; y: number; modifiers: number } | null = null;
let moveFrame = 0;
// One at a time: commands under way together may overtake each other.
const inputOrder = new InputOrder();

function flushMove(): void {
  if (moveFrame) {
    cancelAnimationFrame(moveFrame);
    moveFrame = 0;
  }
  const move = pendingMove;
  pendingMove = null;
  if (move) {
    inputOrder.putMove(async () => {
      const invoke = await invoker();
      await invoke('input_pointer_move', { args: { peer, ...move } });
    });
  }
}

const sink: InputSink = {
  pointerMove(x, y, modifiers) {
    pendingMove = { x, y, modifiers };
    moveFrame ||= requestAnimationFrame(() => {
      moveFrame = 0;
      flushMove();
    });
  },
  press(logical, scancode, modifiers, pressed) {
    flushMove();
    inputOrder.put(async () => {
      const invoke = await invoker();
      await invoke('input_press', { args: { peer, logical, scancode, modifiers, pressed } });
    });
  },
  wheel(dx, dy, modifiers) {
    flushMove();
    inputOrder.put(async () => {
      const invoke = await invoker();
      await invoke('input_wheel', { args: { peer, dx, dy, modifiers } });
    });
  },
};

// How the picture is laid out, and the size of the last frame it was laid out
// for. Both live here rather than in `view-window.ts` because they are window
// state, not a decision: every rule about them is a pure function over there.
let layout: ViewLayout = defaultLayout();
let frameSize = { width: 0, height: 0 };
let fullscreen = false;
// Whether this machine's own system chords (`Win+D`, `Alt+Tab`, `Ctrl+Esc`,
// `Alt+F4`, `PrintScreen`) are going to the host rather than to this desktop
// (ADR 0090). The Rust side owns the truth — it is what holds the hook — and
// this mirrors it only so its hotkey knows which way to flip. It
// starts at the Rust side's own default, and the first flip reads back what
// actually happened, so a mirror that ever drifts corrects itself.
let keyboardGrab = true;
let toolbar: ToolbarControls | null = null;
// The terminal, once somebody has opened it. Mounted on first use rather than
// with the window: this window's job is the picture, and a session that never
// asks for a shell should not pay for an emulator (ADR 0079).
let terminal: TerminalControls | null = null;
// The host's cursor, once it has announced one. A host that still draws the
// cursor into the picture announces none, and this stays null — which is what
// keeps the overlay off rather than putting a second cursor on screen (§11).
let cursor: CursorShape | null = null;
// Whether the overlay is drawn at all. Only meaningful once a shape has
// arrived: without one there is nothing to turn off, and the toolbar says so
// by disabling the switch.
let localCursor = true;
// The chat panel opens closed (§11), so a message from the host would arrive
// with nothing on screen to show it. This is the whole of the indication: one
// flag, marked on the toolbar's chat button and cleared when the panel opens.
let chatUnread = false;
// Incoming rows already on screen. Compared against the transcript rather than
// counted from an event, because the actor's transcript is the only thing that
// knows what arrived.
let chatSeenIncoming = 0;
const chatState = new ChatState();
// Whether the host has offered this guest a file nobody here has answered
// yet (ADR 0124). Offers are answered in the file manager, a window of its
// own; this is what marks its button until somebody opens it and does.
let filesPending = false;
// The last pointer position inside the window, which is where the cursor is
// drawn. Local by design: a cursor that moved with the video would lag by the
// round trip, and removing that lag is the whole reason for the channel.
let pointerAt: { x: number; y: number } | null = null;

function incomingCount(rows: readonly ChatRow[]): number {
  return rows.reduce((total, row) => (row.outgoing ? total : total + 1), 0);
}

/** Clears the unread mark: everything in the transcript is now on screen. */
function markChatRead(): void {
  chatSeenIncoming = incomingCount(chatState.transcript);
  chatUnread = false;
}

/**
 * The transcript poll, wrapped rather than replaced.
 *
 * `startChatPolling` already re-reads the authoritative transcript once a
 * second and owns the panel's markup; the only thing missing is that nobody
 * notices a message that arrived while the panel was closed. Wrapping the
 * command it polls through is where that fits without the panel having to know
 * anything about the toolbar.
 */
const chatCommands: ChatCommands = {
  async chatTranscript(label) {
    const rows = await tauriChatCommands.chatTranscript(label);
    const incoming = incomingCount(rows);
    if (chatPanel && !chatPanel.hidden) {
      chatSeenIncoming = incoming;
    } else if (incoming > chatSeenIncoming) {
      chatSeenIncoming = incoming;
      if (!chatUnread) {
        chatUnread = true;
        toolbar?.redraw();
      }
    }
    return rows;
  },
  chatSend(label, text) {
    return tauriChatCommands.chatSend(label, text);
  },
};

/** How often the window checks for a file the host offered, in milliseconds. */
const FILE_OFFER_POLL_MS = 1500;

/** Re-reads whether an offer is waiting, and redraws the toolbar if that changed. */
async function pollFileOffers(): Promise<void> {
  let pending: boolean;
  try {
    const files = await tauriFileCommands.list();
    pending = files.offers.some((offer) => offer.peer_label === peer);
  } catch {
    // The session ended, or the actor is gone: the window closes through its
    // own path, and nothing here claims otherwise.
    return;
  }
  if (pending !== filesPending) {
    filesPending = pending;
    toolbar?.redraw();
  }
}

/**
 * Opens the file manager beside this window, or raises it (ADR 0124).
 *
 * A window of its own now rather than a panel over the picture, so there is
 * nothing here to show or hide: the file manager polls its own session and
 * explains a refusal itself.
 */
function openFileManager(): void {
  void invoker()
    .then((invoke) => invoke('files_window_open', { peer }))
    .catch((error: unknown) => {
      console.error('the file manager could not be opened:', error);
    });
}

/**
 * Mounts the terminal the first time the panel is opened, and asks the host
 * for a shell (ADR 0079).
 *
 * Nothing is granted by asking. The answer — an id or one of the four
 * refusals of §18 — arrives on the panel's own poll and is drawn there.
 */
async function openTerminal(): Promise<void> {
  if (!terminalScreen || !terminalChrome) {
    return;
  }
  try {
    terminal ??= await mountTerminal(terminalScreen, terminalChrome, locale, peer, closeTerminal);
    await terminal.start();
  } catch (error) {
    console.error('the terminal could not be opened:', error);
  }
}

/**
 * What the panel's Close button does once the shell has been ended for it.
 *
 * Which of the two this is depends on what the window is, which is why the
 * panel asks rather than deciding (ADR 0101). A window that is a shell and
 * nothing else has nothing left to show, so it goes; a window with a picture
 * in it keeps the picture and loses the strip along the bottom — exactly what
 * the toolbar's own terminal button does in this direction, redraw included,
 * so the button stops claiming the panel is open. Opening it again raises a
 * fresh shell through `openTerminal`.
 */
function closeTerminal(): void {
  if (terminalOnly) {
    void import('@tauri-apps/api/window')
      .then(({ getCurrentWindow }) => getCurrentWindow().close())
      .catch((error: unknown) => {
        console.error('the terminal window could not be closed:', error);
      });
    return;
  }
  if (terminalPanel) {
    terminalPanel.hidden = true;
    toolbar?.redraw();
  }
}

function viewportBox(): Box {
  if (!surface) {
    return { left: 0, top: 0, width: 0, height: 0 };
  }
  const rect = surface.getBoundingClientRect();
  return { left: rect.left, top: rect.top, width: rect.width, height: rect.height };
}

/**
 * Where the picture is on screen right now, as the page actually drew it: the
 * box every pointer position is mapped against and the host's cursor is drawn
 * over (ADR 0154).
 *
 * Measured, not computed from the layout. The two used to be the same number
 * only by assumption, and the assumption failed exactly where the picture is
 * larger than the window (1:1 or zoomed in): the stylesheet put the canvas at
 * the window's corner while the mapping had it centred, so every click and
 * the drawn cursor were off by half of what did not fit.
 */
function pictureOnScreen(): Box {
  if (!canvas) {
    return { left: 0, top: 0, width: 0, height: 0 };
  }
  const rect = canvas.getBoundingClientRect();
  return { left: rect.left, top: rect.top, width: rect.width, height: rect.height };
}

/** Whether this session carries the host's cursor on its own channel. */
function cursorChannelLive(): boolean {
  return cursor !== null;
}

/**
 * Moves the cursor layer to the pointer, or hides it, and keeps the canvas's
 * own `cursor` in step with it.
 *
 * Hidden whenever there is nothing honest to draw: no shape from the host, the
 * operator turned the overlay off, or the pointer is not over the picture.
 */
function placeCursor(): void {
  const shape = cursor ?? touchDot();
  const visible = shape !== null && localCursor && pointerAt !== null;
  if (canvas) {
    // The shape on the layer *is* the pointer while it is drawn, so the
    // system one underneath has to go — and has to come back the moment it
    // stops being drawn, or the toolbar becomes unusable.
    canvas.style.cursor = cursorCssFor(cursor !== null, localCursor, pointerAt !== null);
  }
  if (!cursorLayer) {
    return;
  }
  cursorLayer.hidden = !visible;
  if (!visible || !shape || !pointerAt) {
    return;
  }
  const box = cursorPlacement(pointerAt, shape, pictureOnScreen(), frameSize);
  const viewport = viewportBox();
  cursorLayer.style.left = `${box.left - viewport.left}px`;
  cursorLayer.style.top = `${box.top - viewport.top}px`;
  cursorLayer.style.width = `${box.width}px`;
  cursorLayer.style.height = `${box.height}px`;
}

/** The dot a finger moves over a phone as on a trackpad, once it was drawn. */
let dot: CursorShape | null = null;

/** That dot while it is needed: a phone has no cursor to announce (ADR 0214). */
function touchDot(): CursorShape | null {
  if (!cursorLayer || !touchCursor || hostKind !== 'phone' || touchPick.mode !== 'trackpad') {
    return null;
  }
  if (dot === null) {
    const drawn = pointerDot();
    dot = paintCursor(cursorLayer, drawn) ? drawn : null;
  }
  return dot;
}

/**
 * Asks the actor whether the host has announced a different cursor.
 *
 * Polled on its own interval rather than with every frame: a cursor changes
 * when a pointer crosses a text field, not thirty times a second, and the
 * sequence number means an unchanged one costs a header and nothing else.
 */
async function pollCursor(): Promise<void> {
  if (stopped || !cursorLayer) {
    return;
  }
  try {
    const invoke = await invoker();
    const response = await invoke('view_cursor', {
      args: { peer, since_seq: cursor?.seq ?? 0 },
    });
    const next = decodeCursorShape(response as ArrayBuffer);
    // A sequence of 0 is a host that announces no cursor: it is still drawing
    // one into the picture, and drawing a second here would be worse than the
    // latency this channel exists to remove.
    if (next.seq === 0) {
      cursor = null;
      placeCursor();
      toolbar?.redraw();
      return;
    }
    if (next.seq !== cursor?.seq && paintCursor(cursorLayer, next)) {
      const arrived = cursor === null;
      cursor = next;
      if (arrived) {
        toolbar?.redraw();
      }
    }
    placeCursor();
  } catch {
    // The view is gone, or this host has no cursor channel: nothing to draw
    // and nothing to say about it.
  }
}

/**
 * Pushes the layout onto the canvas element.
 *
 * The element's CSS size and a translate, never `canvas.width`/`canvas.height`:
 * the backing buffer stays at the frame's own resolution so `putImageData`,
 * which cannot scale, keeps working unchanged.
 */
function applyLayout(): void {
  if (!canvas) {
    return;
  }
  const viewport = viewportBox();
  const ratio = window.devicePixelRatio || 1;
  layout = clampPan(layout, frameSize, viewport, ratio);
  const box = pictureBox(layout, frameSize, viewport, ratio);
  canvas.style.width = `${box.width}px`;
  canvas.style.height = `${box.height}px`;
  canvas.style.maxWidth = 'none';
  canvas.style.maxHeight = 'none';
  // Put where the layout says, not left to the stylesheet to centre: a grid
  // centres only what fits, and a picture larger than the window went to its
  // corner instead, out of reach of half the pan (ADR 0154).
  canvas.style.transform = `translate(${box.left - viewport.left}px, ${box.top - viewport.top}px)`;
  // Only CSS knows how the picture is resampled, and only this knows the
  // scale it is being drawn at — the stylesheet's `pixelated` is right at 1:1
  // and above and wrong for every fitted window below it.
  canvas.style.imageRendering = imageRenderingFor(layout, frameSize, viewport, ratio);
  if (touchCursor) {
    // The picture moved under a cursor no finger is holding: it stays on the
    // same pixel of the host's screen. After the move, which this measures.
    pointerAt = touch?.cursorAt() ?? null;
  }
  placeCursor();
  // Every reason this runs - a resize, a zoom, a display-mode change, a frame
  // that arrived at a new size - is a reason the host's idea of the picture
  // size may now be wrong. `streamSizeFor` deliberately does not read
  // `frameSize`, so answering a resized frame here cannot feed back into
  // another request (ADR 0060).
  syncStreamSize();
}

/**
 * How long a window has to stop changing size before the host is told about
 * it (ADR 0060).
 *
 * A drag across the screen produces a `resize` per animation frame, and each
 * distinct size the host accepts costs an encoder type renegotiation and the
 * keyframe that follows it - the most expensive frame in the stream. Waiting
 * for the gesture to end turns a drag into one request. Short enough that
 * letting go of the window edge and seeing it sharpen reads as immediate.
 */
const STREAM_SIZE_SETTLE_MS = 250;

/**
 * The largest picture this window may ask for.
 *
 * Starts at the fallback ceiling and is raised once the `WebView` has proved
 * it decodes the bitstream itself: until that is known, the RGBA slot of
 * §11.3 is the path the picture might take, and that slot is what the
 * smaller ceiling measures (ADR 0018, ADR 0060).
 */
let pictureCeiling: { width: number; height: number } = FALLBACK_PICTURE_CEILING;
/** Whether the data saver is on, which has a smaller ceiling of its own (ADR 0196). */
let economy = false;

/** The picture size to ask for now, or `null` while there is none to measure. */
function wantedStreamSize(): { width: number; height: number } | null {
  const ceiling = economy ? ECONOMY_PICTURE_CEILING : pictureCeiling;
  return streamSizeFor(layout, viewportBox(), window.devicePixelRatio || 1, ceiling);
}

/** The size the host was last told about, so a repeat costs nothing. */
let sentStreamSize: { width: number; height: number } | null = null;
let streamSizeTimer: ReturnType<typeof setTimeout> | undefined;

/**
 * Tells the host the picture size this window is drawing, once the size has
 * settled (§11; ADR 0060).
 *
 * Debounced rather than rate-limited: what matters is the size the window
 * ends up at, and every value on the way there is one nobody will look at.
 */
function syncStreamSize(): void {
  // A window with no picture in it has no size to ask the host to encode at
  // (ADR 0101), and the host it is talking to is not encoding anything.
  if (terminalOnly) {
    return;
  }
  const wanted = wantedStreamSize();
  if (
    !wanted ||
    (sentStreamSize?.width === wanted.width && sentStreamSize.height === wanted.height)
  ) {
    return;
  }
  clearTimeout(streamSizeTimer);
  streamSizeTimer = setTimeout(() => {
    if (stopped) {
      return;
    }
    // Recomputed rather than captured: the window may have moved again while
    // this was waiting, and the point of waiting is to send where it landed.
    const now = wantedStreamSize();
    if (!now || (sentStreamSize?.width === now.width && sentStreamSize.height === now.height)) {
      return;
    }
    sentStreamSize = now;
    void tauriToolbarCommands.viewSetSize(peer, now.width, now.height).catch(() => {
      // An older host that never advertised the feature, or a session that
      // just ended. Neither is worth a message: the picture keeps arriving
      // at whatever size that host already chose.
      sentStreamSize = null;
    });
  }, STREAM_SIZE_SETTLE_MS);
}

function setDisplayMode(mode: DisplayMode): void {
  // Switching *into* `scaled` had nothing to switch to: `scale` starts at 1
  // and only Ctrl+wheel ever moved it, so picking "Zoom" from the settings
  // list landed on exactly what "Actual size" does and the two entries were
  // indistinguishable. Seeding it with the scale already on screen makes the
  // switch continuous — from a fitted 0.5 the picture stays where it was —
  // and the zoom row in the popover is what moves it from there.
  const scale =
    mode === 'scaled'
      ? effectiveScale(layout, frameSize, viewportBox(), window.devicePixelRatio || 1)
      : layout.scale;
  // A mode change re-centres: the pan that made sense at one size is an
  // arbitrary offset at another.
  layout = { ...layout, mode, scale, offsetX: 0, offsetY: 0 };
  applyLayout();
  toolbar?.redraw();
}

/** One zoom notch, from wherever the picture is now (§11). */
function zoomView(steps: number): void {
  layout = zoomBy(layout, steps, frameSize, viewportBox(), window.devicePixelRatio || 1);
  applyLayout();
  toolbar?.redraw();
}

function resetView(): void {
  layout = defaultLayout();
  applyLayout();
  placeCursor();
  toolbar?.redraw();
}

async function setFullscreen(on: boolean): Promise<void> {
  const { getCurrentWindow } = await import('@tauri-apps/api/window');
  await getCurrentWindow().setFullscreen(on);
  fullscreenIs(on);
}

/** Lays the window out for full screen, or for being out of it. */
function fullscreenIs(on: boolean): void {
  fullscreen = on;
  // The toolbar is the only way back out with a pointer, so in full screen it
  // hides itself and comes back on hover or focus rather than disappearing.
  toolbarRootElement?.classList.toggle('is-autohide', on);
  applyLayout();
  toolbar?.redraw();
}

// A browser leaves full screen by itself, at Escape or a swipe (ADR 0203).
document.addEventListener('fullscreenchange', () => {
  const on = document.fullscreenElement !== null;
  if (on !== fullscreen) {
    fullscreenIs(on);
  }
});

const input = canvas ? new ViewInput(canvas, sink, document, pictureOnScreen) : undefined;

/** Whether a finger is this device's main pointer: a phone or a tablet. */
const coarse = window.matchMedia('(pointer: coarse)').matches;
const touchPick = new TouchModePick(localStorage, coarse);
/**
 * Whether there is a touch screen to offer the touch controls for. A WebView
 * that does not say so has it proved by the first finger.
 */
let touchSeen = navigator.maxTouchPoints > 0;
/** Whether the cursor on screen is the one fingers move, not a mouse's. */
let touchCursor = false;
const keys = keysPanel
  ? new KeyBar(keysPanel, sink, locale, () => input?.enabled ?? false)
  : undefined;

const touch =
  surface && !terminalOnly
    ? new TouchInput(surface, sink, {
        mode: () => touchPick.mode,
        owns: (target) => target === surface || target === canvas,
        live: () => input?.enabled ?? false,
        picture: pictureOnScreen,
        viewport: viewportBox,
        overflows: () =>
          pictureOverflows(layout, frameSize, viewportBox(), window.devicePixelRatio || 1),
        panBy: panView,
        zoomAbout(factor, focus): void {
          const mode = layout.mode;
          layout = pinchZoom(
            layout,
            factor,
            focus,
            frameSize,
            viewportBox(),
            window.devicePixelRatio || 1,
          );
          applyLayout();
          if (layout.mode !== mode) {
            toolbar?.redraw();
          }
        },
        modifiers: () => keys?.modifiers() ?? 0,
        clicked: () => keys?.used(),
        cursorMoved(at): void {
          touchCursor = at !== null;
          pointerAt = at;
          placeCursor();
        },
      })
    : undefined;

/** The host says whether the last click landed in a text field (ADR 0211). */
export function hostTextField(focused: boolean): void {
  keys?.hostTextField(focused);
  toolbar?.redraw();
}

/** Moves the picture by this many CSS pixels, as far as it goes. */
function panView(dx: number, dy: number): void {
  layout = { ...layout, offsetX: layout.offsetX + dx, offsetY: layout.offsetY + dy };
  applyLayout();
}

/** Takes the size of the frame now being painted, and lays the picture out for it. */
function frameArrived(width: number, height: number): void {
  layout = keepPictureSize(layout, frameSize, { width, height });
  frameSize = { width, height };
  applyLayout();
  void shapeWindow();
}

/** The system the host runs, once it has said. */
let hostOs: string | null = null;
/** What the host is, once it has said or has had the time to. */
let hostKind: HostKind | null = null;

/** The picture this window was last made for, and whether it is being made. */
let shapedFor: { width: number; height: number } | null = null;
let shaping = false;

/**
 * Has the window made in the shape of a phone's screen, and again whenever the
 * phone is turned (ADR 0214). A computer's picture leaves the window alone.
 *
 * Whether a person has sized the window themself is known on the Rust side,
 * which then leaves it as it is.
 */
async function shapeWindow(): Promise<void> {
  const picture = frameSize;
  if (
    hostKind !== 'phone' ||
    stopped ||
    shaping ||
    picture.width <= 0 ||
    !shapeChanged(shapedFor, picture)
  ) {
    return;
  }
  shaping = true;
  try {
    const invoke = await invoker();
    const done = await invoke('view_window_fit', { args: { peer, ...picture } });
    // Full screen or maximized it is not touched. It is asked about again when
    // it changes its size, which leaving either does.
    if (done === true) {
      shapedFor = picture;
    }
  } catch {
    // A page has no window of its own to shape, and a session that ended none.
    shapedFor = picture;
  } finally {
    shaping = false;
  }
}

/** How long the note of {@link explainWatching} stays on the picture. */
const WATCH_ONLY_NOTE_MS = 10_000;
/** Whether the host lets this session act, or `null` before its first word. */
let mayAct: boolean | null = null;
let watchOnlyTimer: ReturnType<typeof setTimeout> | undefined;

/**
 * Why nothing here moves the host, or `null` while something does or the host
 * has not said what it is.
 *
 * An Android phone names no reason, so its note has both (ADR 0214): the person
 * let this guest only look, or the service that touches for it is off. A
 * computer has one, and the note says where on it that is changed (ADR 0217).
 */
function whyWatching(): string | null {
  // While the link is being made again the grant is only away with it.
  if (mayAct !== false || status === 'reconnecting') {
    return null;
  }
  if (hostKind === 'computer') {
    const path = (['unattended.heading', 'unattended.role.label', 'status.role.fullControl'] as const)
      .map((key) => t(locale, key))
      .join(' → ');
    return t(locale, 'view.watchOnly.computer', path);
  }
  return hostOs === 'android' ? t(locale, 'view.watchOnly.phone') : null;
}

/** Says {@link whyWatching} for a while, or takes it back. */
function explainWatching(): void {
  if (!watchOnlyNote) {
    return;
  }
  clearTimeout(watchOnlyTimer);
  const why = whyWatching();
  watchOnlyNote.hidden = why === null;
  if (why !== null) {
    watchOnlyNote.textContent = why;
    watchOnlyTimer = setTimeout(() => {
      watchOnlyNote.hidden = true;
    }, WATCH_ONLY_NOTE_MS);
  }
}

/** The host turned out to be a phone, or to be none. */
function hostLearned(kind: HostKind): void {
  hostKind = kind;
  touch?.abandon();
  touchPick.learned(kind);
  toolbar?.redraw();
  explainWatching();
  if (kind !== 'phone') {
    return;
  }
  void shapeWindow();
  if (coarse && Math.min(window.innerWidth, window.innerHeight) < NARROW_WINDOW_PX) {
    // One phone's screen on another's: the system's bars of this one are all
    // that would keep the picture from filling it.
    void setFullscreen(true).catch(() => {
      // A browser does this only at a click. The toolbar has the button.
    });
  }
}

/** The key that is each button of a phone (`orders.rs`, ADR 0212). */
const PHONE_KEYS: Readonly<Record<PhoneButton, { key: string; code: string }>> = {
  back: { key: 'Escape', code: 'Escape' },
  home: { key: 'Meta', code: 'MetaLeft' },
  recents: { key: 'ContextMenu', code: 'ContextMenu' },
};

function pressPhone(button: PhoneButton): void {
  const { key, code } = PHONE_KEYS[button];
  for (const pressed of [true, false]) {
    sink.press(logicalOfKey(key) ?? 0, evdevOfCode(code), 0, pressed);
  }
}

/** Asks what system the host runs: its keys are named after it, and a phone
    has buttons a computer has not. */
async function learnHostOs(): Promise<void> {
  for (let attempt = 0; attempt < HOST_OS_TRIES && !stopped; attempt += 1) {
    try {
      const invoke = await invoker();
      const os = (await invoke('view_host_os', { args: { peer } })) as string | null;
      if (os !== null) {
        keys?.setHostOs(os);
        hostOs = os;
        hostLearned(hostKindOf(os));
        return;
      }
    } catch {
      // The session ended; the window is on its way out.
      return;
    }
    await new Promise((resolve) => setTimeout(resolve, HOST_OS_POLL_MS));
  }
  if (!stopped) {
    hostLearned(hostKindOf(null));
  }
}
let status: ViewStatus = 'waiting';
// Whether the host says it is recording. Repainted only on a change, like the
// overlay: the badge is on every frame, the DOM work is not.
let recording = false;
// Whether the host's sound has reached this window. Its Sound button shows
// only from then on: on a host that sends none it would offer to mute
// nothing (ADR 0171).
let hostAudio = false;
let stopped = false;
// Timestamp of the picture already painted, or 0 for none — sent back as
// `since_us` so the actor can skip re-serializing pixels this window
// already has when it's polled faster than the video actually updates.
// Only the fallback path uses it; the bitstream path has no such round trip
// to save (ADR 0058).
let lastPaintedUs = 0;
// The window's own H.264 decoder, when this `WebView` has one. `null` is the
// fallback: the Rust side decodes into RGBA in the sandboxed worker of §11.3
// and this window polls for pixels, which is what it always did.
let nativeDecoder: NativeDecoder | null = null;
// The codecs beyond H.264 that decoder decodes, asked once when it is made —
// beside the first frames rather than ahead of them, since the answer can take
// a probe decode. A host's picture in any other goes to the worker instead
// (ADR 0162).
let nativeCodecs: Promise<WireCodec[]> = Promise.resolve([]);
// Whether this window has given up on H.265 (ADR 0190): its decoder failed on
// it, so H.265 frames are dropped and the host is asked for another codec until
// it sends one. The picture already on the canvas stays there meanwhile.
let h265Failed = false;
// When the host was last asked for another codec, so a host that has not
// offered one yet is asked again rather than on every chunk.
let leftH265At = 0;
// How often that ask is repeated while H.265 keeps arriving.
const LEAVE_H265_RETRY_MS = 1000;
// Whether the next chunk request also asks the host for an intra frame. Set
// on the very first request — nothing can be decoded before one — and again
// whenever the decoder loses its footing.
let needKeyframe = true;
// Decode timing for the statistics overlay; cheap enough to keep running.
const decodeMeter = new DecodeMeter();
// The codec the last chunk arrived in, for the statistics overlay.
let lastCodec: WireCodec | null = null;
// The overlay's poll, or `null` while it is hidden.
let statsTimer: ReturnType<typeof setInterval> | null = null;

/**
 * Redraws the statistics overlay from the media receiver's numbers and this
 * window's own decode timing.
 */
async function refreshStats(): Promise<void> {
  if (!statsElement || statsTimer === null) {
    return;
  }
  let media: MediaStats | null = null;
  try {
    const invoke = await invoker();
    media = (await invoke('view_media_stats', { args: { peer } })) as MediaStats;
  } catch {
    // The session ended, or the host is gone: what this window measured
    // itself is still worth showing.
  }
  if (statsTimer === null) {
    return;
  }
  render(
    statsOverlay(
      locale,
      statsRows(locale, media, decodeMeter.take(), {
        width: frameSize.width,
        height: frameSize.height,
        codec: lastCodec,
      }),
    ),
    statsElement,
  );
}

/** Shows or hides the statistics overlay (its hotkey, `Ctrl+Alt+S` by default). */
function toggleStats(): void {
  if (!statsElement) {
    return;
  }
  if (statsTimer === null) {
    // A fresh period, so the first reading is not an average since the
    // window opened.
    decodeMeter.take();
    statsElement.hidden = false;
    statsTimer = setInterval(() => {
      void refreshStats();
    }, STATS_POLL_INTERVAL_MS);
    void refreshStats();
    return;
  }
  clearInterval(statsTimer);
  statsTimer = null;
  statsElement.hidden = true;
}

/** How long a host may have nothing to show before this window says so. */
const NO_PICTURE_AFTER_MS = 3000;
let noPictureTimer: ReturnType<typeof setTimeout> | undefined;

/**
 * Says that there is no picture for now, if there was none for a while.
 *
 * A host behind a secure desktop sends a picture of it twice a second, and its
 * status goes back and forth with each: that is what a note at once would
 * flicker with (ADR 0063). One that has nothing to send stays silent, and so
 * did this window (ADR 0217).
 */
function watchForNoPicture(): void {
  clearTimeout(noPictureTimer);
  if (status !== 'secure-desktop') {
    return;
  }
  noPictureTimer = setTimeout(() => {
    if (overlay && !stopped) {
      render(
        html`<p class="view-banner" role="status">${t(locale, 'view.noPicture')}</p>`,
        overlay,
      );
    }
  }, NO_PICTURE_AFTER_MS);
}

function renderOverlay(): void {
  if (!overlay) {
    return;
  }
  render(
    viewOverlay(status, locale, () => {
      void closeWindow();
    }),
    overlay,
  );
}

function renderRecording(): void {
  if (!recordingIndicator) {
    return;
  }
  render(recordingBadge(recording, locale), recordingIndicator);
}

async function closeWindow(): Promise<void> {
  stopped = true;
  const { getCurrentWindow } = await import('@tauri-apps/api/window');
  await getCurrentWindow().close();
}

/**
 * `Date.now()` of the last picture kept for the connection list.
 *
 * Starts at the moment this window opened rather than at zero, so the first
 * capture happens one interval in — by which time the canvas has a desktop on
 * it, instead of the blank surface it is for the first few frames.
 */
let lastThumbnailAt = Date.now();

/**
 * Keeps what is on screen as this host's picture in the connection list, at
 * most once every [`THUMBNAIL_INTERVAL_MS`].
 *
 * Called from both frame loops rather than from one place inside them: the
 * canvas is painted by the RGBA path and by the native decoder, and which one
 * is running is decided at startup.
 */
function noteThumbnail(): void {
  if (!canvas || host === '') {
    return;
  }
  const now = Date.now();
  if (now - lastThumbnailAt < THUMBNAIL_INTERVAL_MS) {
    return;
  }
  lastThumbnailAt = now;
  rememberThumbnail(host, thumbnailFrom(canvas));
}

async function tick(): Promise<void> {
  if (stopped || !canvas) {
    return;
  }
  try {
    const invoke = await invoker();
    const response = await invoke('view_next_frame', { args: { peer, since_us: lastPaintedUs } });
    const frame = decodeViewFrame(response as ArrayBuffer);
    applySessionFlags(frame);
    if (paintFrame(canvas, frame)) {
      lastPaintedUs = frame.timestampUs;
      noteThumbnail();
      // The remote screen can change resolution mid-session, and every part
      // of the layout is a function of the frame's size — but only of that,
      // of the window's size and of the display mode, so this is the only
      // per-frame reason to lay out again. It used to run on every painted
      // frame, thirty times a second, for an answer that changed perhaps
      // twice a session.
      if (frameResized(frame, frameSize)) {
        frameArrived(frame.width, frame.height);
      }
    }
  } catch {
    // The view is gone (session ended, window closing): stop polling rather
    // than spinning on a command that will keep failing.
    stopped = true;
    input?.setEnabled(false);
  }
}

function loop(): void {
  void tick().finally(() => {
    if (!stopped) {
      requestAnimationFrame(loop);
    }
  });
}

/**
 * The things every answer from the host carries, whichever path the picture
 * itself took: how the pipeline is doing, whether this session may still send
 * input, whether the host says it is recording, and whether its sound has
 * arrived.
 */
function applySessionFlags(frame: {
  status: ViewStatus;
  input: boolean;
  recording: boolean;
  audio: boolean;
}): void {
  if (frame.status !== status) {
    status = frame.status;
    renderOverlay();
    watchForNoPicture();
  }
  // The grant is live: a host that lowered the role mid-session takes the
  // listeners away again on the very next answer (§8.1).
  const allowed = input?.enabled ?? false;
  if (allowed && !frame.input) {
    // Before the grant is gone on this side too: these are the releases of
    // what a finger and the extra keys are still holding down.
    touch?.abandon();
    keys?.releaseAll();
  }
  input?.setEnabled(frame.input);
  if (mayAct !== frame.input) {
    mayAct = frame.input;
    explainWatching();
  }
  if (allowed !== frame.input) {
    // The buttons of a phone are there only as long as they do something.
    toolbar?.redraw();
  }
  // The host is the only one who knows, and it says so every time: a
  // recording that started a moment ago is on screen a moment later (§17).
  if (frame.recording !== recording) {
    recording = frame.recording;
    renderRecording();
  }
  if (frame.audio !== hostAudio) {
    hostAudio = frame.audio;
    toolbar?.redraw();
  }
  // Nothing to point at while the input grant is withdrawn, so nothing to
  // draw a pointer for either.
  if (!frame.input && pointerAt !== null) {
    pointerAt = null;
    placeCursor();
  }
}

/**
 * One turn of the bitstream loop (ADR 0058).
 *
 * There is no pacing here on purpose. `view_next_chunk` does not answer until
 * a frame exists, so this loop is asleep exactly as long as the host has
 * nothing to show and wakes the moment it does — where the RGBA loop below
 * asks on every animation frame and pays a full round trip whether or not
 * anything changed. Everything that arrived since the last turn comes back in
 * one answer, in order, because an inter frame is meaningless without the
 * frames it references.
 */
async function nativeTick(): Promise<void> {
  if (stopped || !nativeDecoder) {
    return;
  }
  try {
    const invoke = await invoker();
    const response = await invoke('view_next_chunk', {
      args: { peer, need_keyframe: needKeyframe },
    });
    needKeyframe = false;
    const chunk: ViewChunk = decodeViewChunk(response as ArrayBuffer);
    if (needsWorker(chunk.codec, await nativeCodecs)) {
      // The host sends a codec this `WebView` cannot decode — AV1 from a host
      // with nothing but libaom (ADR 0162) — so the sandboxed worker of §11.3
      // decodes this window's picture from here on. These frames are dropped:
      // the worker starts on a keyframe it asks for itself.
      toWorkerPath();
      return;
    }
    if (chunk.codec === WireCodec.H265 && h265Failed) {
      applySessionFlags(chunk);
      leaveH265(invoke);
      return;
    }
    if (chunk.codec !== lastCodec) {
      lastCodec = chunk.codec;
      // The encoder row's "Automatic" names the codec it is on.
      toolbar?.redraw();
    }
    applySessionFlags(chunk);
    if (chunk.desync) {
      // Frames were lost or the media connection was redialled: everything
      // the decoder holds refers to pictures it will never see.
      nativeDecoder.reset();
      needKeyframe = true;
    }
    const outcome = nativeDecoder.push(chunk.frames, chunk.codec);
    if (outcome.needKeyframe) {
      needKeyframe = true;
    }
    if (outcome.failed && chunk.codec === WireCodec.H265) {
      // The probe said yes and the decoder says no, or cannot keep up: this
      // window cannot show the host's H.265 after all (ADR 0190).
      h265Failed = true;
      leaveH265(invoke);
    }
    noteThumbnail();
  } catch {
    // The view is gone (session ended, window closing).
    stopped = true;
    input?.setEnabled(false);
  }
}

/**
 * Asks the host for H.264 or AV1 instead of the H.265 this window cannot
 * decode (ADR 0190), at most once a second. The host restarts the picture in
 * the new codec and the session goes on; a host that has not offered another
 * codec yet is asked again on the next H.265 chunk.
 */
function leaveH265(invoke: (cmd: string, args?: unknown) => Promise<unknown>): void {
  const now = performance.now();
  if (now - leftH265At < LEAVE_H265_RETRY_MS) {
    return;
  }
  leftH265At = now;
  needKeyframe = true;
  invoke('view_h265_failed', { args: { peer } }).catch((error: unknown) => {
    console.warn('could not ask the host for another codec yet:', error);
  });
}

/**
 * Moves this window's picture from its own decoder to the worker's RGBA, for
 * good (ADR 0162). The worker's slot is the smaller ceiling again (ADR 0060).
 */
function toWorkerPath(): void {
  nativeDecoder?.close();
  nativeDecoder = null;
  pictureCeiling = FALLBACK_PICTURE_CEILING;
  syncStreamSize();
  loop();
}

function nativeLoop(): void {
  void nativeTick().finally(() => {
    // Not once the picture moved to the worker: its own loop runs then.
    if (!stopped && nativeDecoder) {
      // Straight back in, not through `requestAnimationFrame`: the wait is
      // already inside the call, and an animation frame would add a tick of
      // its own and stop the stream entirely whenever the window is hidden.
      nativeLoop();
    }
  });
}

/**
 * One turn of a terminal window's status loop (ADR 0101, ADR 0105).
 *
 * Neither frame loop runs here, and they were the only thing that carried
 * `status`, so a session that dropped under a shell went unannounced. The
 * chunk command reads the same feed and is the one of the two that starts
 * nothing: on a session with no media connection it holds the call for
 * `BITSTREAM_POLL_TIMEOUT_MS` and answers with the status alone, where the
 * frame command would start the decoder worker of §11.3 for a picture that
 * never comes.
 */
async function terminalStatusTick(): Promise<void> {
  if (stopped) {
    return;
  }
  try {
    const invoke = await invoker();
    const response = await invoke('view_next_chunk', { args: { peer, need_keyframe: false } });
    const shown = terminalWindowStatus(decodeViewChunk(response as ArrayBuffer).status);
    if (shown !== status) {
      status = shown;
      renderOverlay();
    }
  } catch {
    // The session is over and the window is on its way out; a banner saying
    // it is coming back would be the one wrong thing left on screen.
    stopped = true;
    status = 'live';
    renderOverlay();
  }
}

function terminalStatusLoop(): void {
  void terminalStatusTick().finally(() => {
    if (!stopped) {
      terminalStatusLoop();
    }
  });
}

/** What the device says of its connection, where the WebView says it at all. */
function connection(): ConnectionInfo | undefined {
  return (navigator as Navigator & { connection?: ConnectionInfo }).connection;
}

async function main(): Promise<void> {
  if (terminalOnly) {
    // The picture's own elements go, rather than being left behind empty: a
    // canvas at the size of the window would sit under the shell and take
    // the pointer events meant for it.
    if (canvas) {
      canvas.hidden = true;
    }
    if (cursorLayer) {
      cursorLayer.hidden = true;
    }
    // What the stylesheet keys the full-height terminal off.
    surface?.classList.add('is-terminal-only');
    if (terminalPanel) {
      terminalPanel.hidden = false;
      void openTerminal();
    }
  } else {
    renderOverlay();
    renderRecording();
  }
  // The chat panel polls the actor's transcript; it exists only while this
  // window does, so no explicit teardown beyond the poll's own stop. The
  // toolbar's chat button toggles exactly this panel.
  if (chatPanel) {
    // Closed on arrival: the picture is what this window is for, and the panel
    // sits on top of it. The poll still runs, so opening the panel shows the
    // history that is already there rather than a blank second of waiting.
    chatPanel.hidden = true;
    startChatPolling(chatPanel, chatState, locale, peer, chatCommands);
  }
  // The floating session toolbar (§11): drag handle, settings, monitor
  // picker, chat toggle, microphone, Ctrl+Alt+Del, full screen, collapse. It
  // stops with the window; nothing here outlives the session.
  //
  // Not on a terminal window (ADR 0130): what it had left there sat on top of
  // the shell's own lines, and the shell is the whole of that window.
  if (toolbarRootElement && chatPanel && !terminalOnly) {
    mountToolbar(toolbarRootElement, locale, peer, tauriToolbarCommands, {
      toggleChat(): boolean {
        chatPanel.hidden = !chatPanel.hidden;
        if (!chatPanel.hidden) {
          markChatRead();
        }
        // The button's own `is-active`, `aria-pressed` and unread mark are all
        // read off this, and none of them updates itself.
        toolbar?.redraw();
        return !chatPanel.hidden;
      },
      chatVisible(): boolean {
        return !chatPanel.hidden;
      },
      chatUnread(): boolean {
        return chatUnread;
      },
      hostAudio: () => hostAudio,
      openFiles(): void {
        openFileManager();
      },
      filesPending(): boolean {
        return filesPending;
      },
      toggleTerminal(): boolean {
        if (!terminalPanel) {
          return false;
        }
        terminalPanel.hidden = !terminalPanel.hidden;
        if (!terminalPanel.hidden) {
          void openTerminal();
        }
        toolbar?.redraw();
        return !terminalPanel.hidden;
      },
      terminalVisible(): boolean {
        return terminalPanel !== null && !terminalPanel.hidden;
      },
      displayMode: () => layout.mode,
      setDisplayMode,
      zoomPercent: () =>
        Math.round(
          effectiveScale(layout, frameSize, viewportBox(), window.devicePixelRatio || 1) * 100,
        ),
      zoomBy: zoomView,
      cursorChannel: cursorChannelLive,
      localCursor: () => localCursor,
      toggleLocalCursor(): void {
        localCursor = !localCursor;
        placeCursor();
      },
      fullscreen: () => fullscreen,
      toggleFullscreen(): void {
        void setFullscreen(!fullscreen);
      },
      touchMode: () => (touchSeen ? touchPick.mode : null),
      toggleTouchMode(): void {
        touchPick.toggle();
        placeCursor();
        toolbar?.redraw();
      },
      keysVisible: () => keys?.visible ?? false,
      toggleKeys(): void {
        keys?.toggle();
        toolbar?.redraw();
      },
      typing: () => keys?.typing ?? false,
      toggleKeyboard(): void {
        keys?.toggleKeyboard();
        toolbar?.redraw();
      },
      phone: () => (hostOs === 'android' && input?.enabled ? pressPhone : null),
      windowSize: () => displaySizeFor(viewportBox(), window.devicePixelRatio || 1),
      openingQuality: () => (coarse && onMobileData(connection()) ? 'economy' : 'quality'),
      qualityChanged(preset): void {
        economy = preset === 'economy';
        syncStreamSize();
      },
      bind(controls): void {
        toolbar = controls;
      },
    });
    if (coarse && window.innerWidth < NARROW_WINDOW_PX) {
      // On a phone the whole row would lie across the picture; the pill in
      // its place opens it.
      (toolbar as ToolbarControls | null)?.toggleCollapsed();
    }
  }
  // Panning and zooming are local: neither reaches the host, and both are
  // arranged so the plain left button — which does — is never taken.
  if (surface && !terminalOnly) {
    installPan(
      surface,
      {
        layout: () => layout,
        panBy: panView,
        canPan: () =>
          pictureOverflows(layout, frameSize, viewportBox(), window.devicePixelRatio || 1),
      },
      document,
    );
    surface.addEventListener(
      'wheel',
      (event) => {
        if (!event.ctrlKey) {
          return;
        }
        event.preventDefault();
        zoomView(event.deltaY < 0 ? 1 : -1);
      },
      { passive: false },
    );
  }
  if (!terminalOnly) {
    window.addEventListener('resize', () => {
      applyLayout();
      keys?.resized(window.innerWidth, window.innerHeight);
      toolbar?.redraw();
      void shapeWindow();
    });
    window.addEventListener('blur', () => {
      // The releases of what is held would go to a window no longer in front.
      touch?.abandon();
      keys?.releaseAll();
    });
    void learnHostOs();
  }
  // Where the local cursor is drawn. Tracked on the surface rather than on the
  // canvas so the pointer leaving the picture hides it instead of freezing it
  // at the edge.
  if (surface && !terminalOnly) {
    touch?.attach();
    canvas?.addEventListener('pointerdown', explainWatching);
    surface.addEventListener('pointerdown', (event) => {
      if (isTouch(event) && !touchSeen) {
        touchSeen = true;
        toolbar?.redraw();
      }
    });
    surface.addEventListener('pointermove', (event) => {
      if (isTouch(event)) {
        return;
      }
      touchCursor = false;
      pointerAt = { x: event.clientX, y: event.clientY };
      placeCursor();
    });
    surface.addEventListener('pointerleave', (event) => {
      // A finger leaves whenever it lifts, and the cursor it moved stays.
      if (isTouch(event)) {
        return;
      }
      pointerAt = null;
      placeCursor();
    });
  }
  if (!terminalOnly) {
    setInterval(() => {
      void pollCursor();
    }, CURSOR_POLL_INTERVAL_MS);
  }
  setInterval(() => {
    void pollFileOffers();
  }, FILE_OFFER_POLL_MS);
  // The operator's chords, as set in the main window's settings (ADR 0174).
  // The keyboard grab is told them too: it sends every other chord to the
  // host, and one it took would never reach this window — including the
  // chord that gives the system keys back.
  let bindings = loadBindings();
  const tellGrabTheChords = (): void => {
    void invoker()
      .then((invoke) =>
        invoke('view_keyboard_grab', { args: { peer, local_chords: localChords(bindings) } }),
      )
      .catch(() => {
        // The session ended, or this window is no longer the one it claims
        // to be. Either way the grab is not this window's to change.
      });
  };
  tellGrabTheChords();
  onBindingsChange((next) => {
    bindings = next;
    tellGrabTheChords();
  });
  // Installed before the input forwarder attaches, and in the capture phase,
  // so a matched chord is marked before it can be sent to the host (§11).
  installHotkeys(document, {
    // Left bound even on a terminal window: what they move is a hidden
    // canvas, nothing they touch reaches the host (`syncStreamSize` refuses
    // outright), and one set of chords in both kinds of window is one fewer
    // thing that behaves differently.
    'toggle-fullscreen': () => void setFullscreen(!fullscreen),
    'cycle-display-mode': () => setDisplayMode(nextDisplayMode(layout.mode)),
    'reset-view': resetView,
    'toggle-chat': () => {
      if (chatPanel) {
        chatPanel.hidden = !chatPanel.hidden;
        if (!chatPanel.hidden) {
          markChatRead();
        }
        toolbar?.redraw();
      }
    },
    'send-cad': () => {
      void tauriToolbarCommands.sasRequest(peer).catch(() => {
        // Refused by the host or the session ended; the log has it, and
        // nothing here claims the sequence was delivered.
      });
    },
    'toggle-toolbar': () => toolbar?.toggleCollapsed(),
    'toggle-stats': toggleStats,
    // While the grab is on, this machine's `Win+D` and `Alt+Tab` go to the
    // host instead of to this desktop (ADR 0090). This is the way back, and
    // it is deliberately a chord the grab never claims. The Rust side owns
    // the state; this only asks it to flip and remembers the answer, so two
    // presses in quick succession cannot end up fighting over it.
    'toggle-keyboard-grab': () => {
      void (async () => {
        const invoke = await invoker();
        keyboardGrab =
          (await invoke('view_keyboard_grab', { args: { peer, on: !keyboardGrab } })) === true;
      })().catch(() => {
        // The session ended, or this window is no longer the one it claims
        // to be. Either way the grab is not this window's to change.
      });
    },
  }, () => bindings);
  // The grab takes every chord (ADR 0107), so while one of this window's own
  // fields — the chat box, the terminal — has the focus it has to step aside,
  // or `Ctrl+V` into the chat box would paste on the host instead. Read once
  // the focus has settled: mid-`focusout` the element about to receive it is
  // not `activeElement` yet, and when the whole window loses focus
  // `activeElement` does not change at all, which is what keeps a chat box
  // that had it counted as typing when the window comes back.
  let typingHere = false;
  const syncTypingHere = (): void => {
    setTimeout(() => {
      const typing = isLocalTextTarget(document.activeElement);
      if (typing === typingHere) {
        return;
      }
      typingHere = typing;
      void invoker()
        .then((invoke) => invoke('view_keyboard_grab', { args: { peer, local_field: typing } }))
        .catch(() => {
          // The session ended, or this window is no longer the one it claims
          // to be. Either way the grab is not this window's to change.
        });
    }, 0);
  };
  document.addEventListener('focusin', syncTypingHere);
  document.addEventListener('focusout', syncTypingHere);
  // The remote host's own right-click menu is part of the picture; the
  // local WebView's native one has no business appearing on top of it.
  suppressContextMenu(document);
  const { getCurrentWindow } = await import('@tauri-apps/api/window');
  await getCurrentWindow().onCloseRequested(async () => {
    stopped = true;
    input?.setEnabled(false);
    nativeDecoder?.close();
    // The shell goes with the window that asked for it. The host kills it at
    // its own end of the session too, so this is belt and braces on purpose:
    // a process left running on somebody else's machine is the one outcome
    // ADR 0079 may not produce.
    terminal?.stop();
    // Awaited: Tauri destroys this window as soon as the handler returns, and
    // a revoke still on its way out of the page then never arrives — the
    // session stays up at both ends with no window to show it (ADR 0119).
    // Bounded, so an actor that does not answer cannot keep the window open.
    await Promise.race([
      endSession().catch(() => undefined),
      new Promise((resolve) => setTimeout(resolve, 2000)),
    ]);
  });
  if (terminalOnly) {
    // Neither frame loop starts, which is also what keeps the Rust side from
    // ever starting the decoder worker of §11.3: the first frame command is
    // what tells it which side decodes (ADR 0058, ADR 0101). Only the status
    // is still worth asking for.
    terminalStatusLoop();
    return;
  }
  // Which side decodes. The window is the only one that knows whether its own
  // `WebView` has a usable `VideoDecoder`, and the Rust side reads the answer
  // off whichever command the first call uses — so asking here, once, is also
  // what tells it whether to start the worker process at all (ADR 0058).
  if (canvas && (await nativeDecodingAvailable())) {
    // This window decodes for itself, so the RGBA slot of §11.3 is not on the
    // path and its ceiling does not apply: the host may send its own screen
    // at its own size (ADR 0058, ADR 0060).
    pictureCeiling = NATIVE_PICTURE_CEILING;
    syncStreamSize();
    // H.265 is decoded here or not at all, so it needs no probe of its own:
    // a decoder that fails on it moves the session to another codec.
    nativeCodecs = supportedOptionalCodecs({ h265: false });
    nativeDecoder = new NativeDecoder(
      canvas,
      frameArrived,
      decodeMeter,
    );
    nativeLoop();
  } else {
    loop();
  }
}

void main();
