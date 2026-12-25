// Fingers on the remote picture (ADR 0196).
//
// A recognizer that turns `pointerType === 'touch'` events into the pointer
// and wheel messages the host has always taken: nothing new goes on the wire.
// Mouse and pen never come through here, and touch never goes through
// `ViewInput`.
//
// Like the rest of the view window this decides nothing about authority. The
// recognizer keeps running while the `input` grant is withdrawn, because
// pinching and panning are local, but it sends nothing then.

import {
  clampPan,
  effectiveScale,
  logicalOfButton,
  MAX_SCALE,
  pictureBox,
  remotePointer,
  type Box,
  type InputSink,
  type ViewLayout,
} from './view-window';

/**
 * How a finger drives the host's pointer.
 *
 * - `trackpad`: the picture is a touchpad. One finger moves the cursor by as
 *   much as it moved, from wherever the cursor is, so the finger never covers
 *   what it points at. The one for a computer seen on a phone.
 * - `direct`: the cursor goes to where the finger touches, as on a tablet of
 *   the host's own. The one for a phone seen on anything.
 */
export type TouchMode = 'trackpad' | 'direct';

/** Farthest a finger may wander, in CSS pixels, and still be a tap. */
export const TAP_SLOP_PX = 10;
/** Longest a finger may rest and still be a tap. */
export const TAP_MAX_MS = 300;
/** How long a still finger rests before it holds the left button down. */
export const HOLD_MS = 450;
/** Change of the distance between two fingers that makes a pinch. */
export const PINCH_SLOP_PX = 16;

/** Slowest and fastest a trackpad cursor moves for each finger pixel. */
const ACCELERATION_MIN = 1;
const ACCELERATION_MAX = 3;
/** Finger speed, in CSS pixels a millisecond, at which it is fastest. */
const ACCELERATION_FULL_SPEED = 1.5;

/**
 * Wheel units sent for each CSS pixel the fingers scroll. A wheel notch is 120
 * units and moves a page by about 100 host pixels, and the picture on a phone
 * is drawn at roughly half its size, so 2 keeps the page near the finger.
 */
const SCROLL_GAIN = 2;

/** How far from the window's edge a zoomed picture starts following the cursor. */
const FOLLOW_MARGIN_PX = 48;

/** How many times faster than a slow finger a trackpad cursor moves at `speed`. */
export function trackpadGain(speed: number): number {
  const share = Math.min(1, Math.max(0, speed / ACCELERATION_FULL_SPEED));
  return ACCELERATION_MIN + (ACCELERATION_MAX - ACCELERATION_MIN) * share;
}

/**
 * The layout after a pinch by `factor` about `focus`, a point in client
 * coordinates: whatever is under the fingers stays under them.
 *
 * Pinched back to the size that fits or below, the picture returns to `fit`,
 * so a rotated phone or a resized window lays it out again by itself.
 */
export function pinchZoom(
  layout: ViewLayout,
  factor: number,
  focus: { x: number; y: number },
  frame: { width: number; height: number },
  viewport: Box,
  devicePixelRatio: number,
): ViewLayout {
  const from = effectiveScale(layout, frame, viewport, devicePixelRatio);
  const fitted: ViewLayout = { ...layout, mode: 'fit', offsetX: 0, offsetY: 0 };
  const fit = effectiveScale(fitted, frame, viewport, devicePixelRatio);
  const wanted = Math.min(from * factor, MAX_SCALE);
  if (!(wanted > fit)) {
    return fitted;
  }
  const before = pictureBox(layout, frame, viewport, devicePixelRatio);
  const zoomed: ViewLayout = { ...layout, mode: 'scaled', scale: wanted };
  const grown = effectiveScale(zoomed, frame, viewport, devicePixelRatio) / from;
  const centreX = viewport.left + viewport.width / 2;
  const centreY = viewport.top + viewport.height / 2;
  const beforeX = before.left + before.width / 2;
  const beforeY = before.top + before.height / 2;
  return clampPan(
    {
      ...zoomed,
      offsetX: focus.x + (beforeX - focus.x) * grown - centreX,
      offsetY: focus.y + (beforeY - focus.y) * grown - centreY,
    },
    frame,
    viewport,
    devicePixelRatio,
  );
}

/** How far to pan a zoomed picture so `point` is not at the window's edge. */
export function panToShow(
  point: { x: number; y: number },
  viewport: Box,
): { dx: number; dy: number } {
  const axis = (at: number, start: number, length: number): number => {
    const margin = Math.min(FOLLOW_MARGIN_PX, length / 4);
    if (at < start + margin) {
      return start + margin - at;
    }
    if (at > start + length - margin) {
      return start + length - margin - at;
    }
    return 0;
  };
  return {
    dx: axis(point.x, viewport.left, viewport.width),
    dy: axis(point.y, viewport.top, viewport.height),
  };
}

/** What the recognizer needs from the window, and what it hands back. */
export interface TouchHost {
  mode(): TouchMode;
  /**
   * Whether a finger put down on `target` is on the picture: the chat, the
   * toolbar and the keys sit inside the same surface and keep their touches.
   */
  owns(target: EventTarget | null): boolean;
  /** Whether the session's `input` grant is live. Read before every send. */
  live(): boolean;
  /** Where the picture is on screen right now, in client coordinates. */
  picture(): Box;
  /** The part of the window the picture is shown in, in client coordinates. */
  viewport(): Box;
  /** Whether the picture is larger than the window. */
  overflows(): boolean;
  /** Pans the picture locally. */
  panBy(dx: number, dy: number): void;
  /** Zooms the picture locally about a point in client coordinates. */
  zoomAbout(factor: number, focus: { x: number; y: number }): void;
  /** The modifier bits the on-screen keys are holding. */
  modifiers(): number;
  /** Called after a click, so keys armed for one action can let go. */
  clicked(): void;
  /** The cursor moved to this client position, or there is none to draw. */
  cursorMoved(at: { x: number; y: number } | null): void;
}

interface Finger {
  x: number;
  y: number;
  startX: number;
  startY: number;
  at: number;
}

type Gesture =
  /** No finger is down. */
  | 'idle'
  /** One finger, not yet known to be anything. */
  | 'press'
  /** One finger moving: the cursor in `trackpad`, pan or scroll in `direct`. */
  | 'move'
  /** One finger holding the left button. */
  | 'drag'
  /** Two fingers, not yet known to be anything. */
  | 'pair'
  | 'scroll'
  | 'pinch'
  /** Over, but fingers are still down: nothing more until they all lift. */
  | 'spent';

/**
 * The touch recognizer of one view window.
 *
 * One gesture at a time, and once two fingers have become a scroll or a pinch
 * they stay that until every finger lifts: a scroll that turns into a zoom
 * halfway is worse than having to start again.
 */
export class TouchInput {
  private readonly fingers = new Map<number, Finger>();
  private gesture: Gesture = 'idle';
  private startedAt = 0;
  private holdTimer: ReturnType<typeof setTimeout> | undefined;
  private buttonHeld = false;
  /** The centre of the two fingers and their distance, at the last move. */
  private pair = { x: 0, y: 0, distance: 0 };
  private pairStart = { x: 0, y: 0, distance: 0 };
  /** Wheel units too small to send yet: the wire carries whole ones. */
  private owed = { x: 0, y: 0 };
  /**
   * The cursor, as a share of the picture, so that it stays on the same
   * remote pixel when the picture is zoomed, panned or laid out again.
   */
  private cursor = { x: 0.5, y: 0.5 };

  constructor(
    private readonly surface: HTMLElement,
    private readonly sink: InputSink,
    private readonly host: TouchHost,
  ) {}

  /** Attaches the listeners; returns what takes them away again. */
  attach(): () => void {
    const down = this.onDown as EventListener;
    const move = this.onMove as EventListener;
    const up = this.onUp as EventListener;
    const cancel = this.onCancel as EventListener;
    this.surface.addEventListener('pointerdown', down);
    this.surface.addEventListener('pointermove', move);
    this.surface.addEventListener('pointerup', up);
    this.surface.addEventListener('pointercancel', cancel);
    return () => {
      this.surface.removeEventListener('pointerdown', down);
      this.surface.removeEventListener('pointermove', move);
      this.surface.removeEventListener('pointerup', up);
      this.surface.removeEventListener('pointercancel', cancel);
      this.abandon();
    };
  }

  /** Where the cursor is on screen now. For after the picture moved under it. */
  cursorAt(): { x: number; y: number } {
    const picture = this.host.picture();
    return {
      x: picture.left + this.cursor.x * picture.width,
      y: picture.top + this.cursor.y * picture.height,
    };
  }

  /**
   * Drops whatever is going on, letting go of a held button first: the host
   * cannot work out for itself that the finger is not coming back.
   */
  abandon(): void {
    clearTimeout(this.holdTimer);
    this.release();
    this.fingers.clear();
    this.gesture = 'idle';
  }

  private readonly onDown = (event: PointerEvent): void => {
    if (event.pointerType !== 'touch' || !this.host.owns(event.target)) {
      return;
    }
    // Also what keeps the on-screen keyboard open: without it the tap would go
    // on to take the focus from the field the keyboard types into.
    event.preventDefault();
    this.surface.setPointerCapture?.(event.pointerId);
    this.fingers.set(event.pointerId, {
      x: event.clientX,
      y: event.clientY,
      startX: event.clientX,
      startY: event.clientY,
      at: event.timeStamp,
    });
    if (this.fingers.size === 1) {
      this.gesture = 'press';
      this.startedAt = event.timeStamp;
      this.holdTimer = setTimeout(() => this.beginDrag(), HOLD_MS);
      return;
    }
    clearTimeout(this.holdTimer);
    // A second finger laid down in the middle of a drag is a palm or a slip:
    // letting go of what is being dragged would drop it somewhere nobody chose.
    if (this.gesture === 'drag') {
      return;
    }
    if (this.fingers.size === 2 && this.gesture !== 'spent') {
      this.gesture = 'pair';
      this.pairStart = this.measure();
      this.pair = this.pairStart;
      return;
    }
    this.gesture = 'spent';
  };

  private readonly onMove = (event: PointerEvent): void => {
    const finger = this.fingers.get(event.pointerId);
    if (event.pointerType !== 'touch' || !finger) {
      return;
    }
    event.preventDefault();
    const dx = event.clientX - finger.x;
    const dy = event.clientY - finger.y;
    const elapsed = event.timeStamp - finger.at;
    finger.x = event.clientX;
    finger.y = event.clientY;
    finger.at = event.timeStamp;

    if (this.gesture === 'press') {
      if (Math.hypot(finger.x - finger.startX, finger.y - finger.startY) <= TAP_SLOP_PX) {
        return;
      }
      clearTimeout(this.holdTimer);
      this.gesture = 'move';
      this.beginScrollAt(finger.startX, finger.startY);
    }
    if (this.gesture === 'move') {
      if (this.host.mode() === 'trackpad') {
        this.nudgeCursor(dx, dy, elapsed);
      } else if (this.host.overflows()) {
        this.host.panBy(dx, dy);
      } else {
        this.scroll(dx, dy);
      }
      return;
    }
    if (this.gesture === 'drag') {
      // Only the finger that started it: a resting second one moves nothing.
      if (event.pointerId !== this.fingers.keys().next().value) {
        return;
      }
      if (this.host.mode() === 'trackpad') {
        this.nudgeCursor(dx, dy, elapsed);
      } else {
        this.putCursor(finger.x, finger.y);
      }
      return;
    }
    if (this.gesture === 'pair' || this.gesture === 'scroll' || this.gesture === 'pinch') {
      this.movePair();
    }
  };

  private readonly onUp = (event: PointerEvent): void => {
    const finger = this.fingers.get(event.pointerId);
    if (event.pointerType !== 'touch' || !finger) {
      return;
    }
    event.preventDefault();
    const first = this.fingers.keys().next().value === event.pointerId;
    clearTimeout(this.holdTimer);
    const quick = event.timeStamp - this.startedAt <= TAP_MAX_MS;
    if (this.gesture === 'press') {
      // Past the tap but short of the hold: nothing was meant clearly enough
      // to click on somebody else's computer for it.
      if (quick) {
        this.click(0, finger);
      }
    } else if (this.gesture === 'pair' && quick) {
      const centre = this.measure();
      this.click(2, centre);
      this.gesture = 'spent';
    } else if (this.gesture === 'drag' && first) {
      this.release();
      this.gesture = 'spent';
    }
    this.fingers.delete(event.pointerId);
    if (this.fingers.size === 0) {
      this.gesture = 'idle';
    } else if (this.gesture !== 'drag') {
      this.gesture = 'spent';
    }
  };

  private readonly onCancel = (event: PointerEvent): void => {
    if (event.pointerType === 'touch' && this.fingers.has(event.pointerId)) {
      this.abandon();
    }
  };

  private measure(): { x: number; y: number; distance: number } {
    const [a, b] = [...this.fingers.values()];
    if (!a || !b) {
      return this.pair;
    }
    return {
      x: (a.x + b.x) / 2,
      y: (a.y + b.y) / 2,
      distance: Math.hypot(a.x - b.x, a.y - b.y),
    };
  }

  private movePair(): void {
    const now = this.measure();
    if (this.gesture === 'pair') {
      const spread = Math.abs(now.distance - this.pairStart.distance);
      const moved = Math.hypot(now.x - this.pairStart.x, now.y - this.pairStart.y);
      // Spread first: fingers opening are never quite symmetrical, so a pinch
      // always moves the centre too, while a scroll keeps the distance.
      if (spread > PINCH_SLOP_PX && spread > moved) {
        this.gesture = 'pinch';
      } else if (moved > TAP_SLOP_PX) {
        this.gesture = 'scroll';
        this.beginScrollAt(this.pairStart.x, this.pairStart.y);
      } else {
        return;
      }
      this.pair = now;
      return;
    }
    if (this.gesture === 'pinch') {
      if (this.pair.distance > 0 && now.distance > 0) {
        this.host.zoomAbout(now.distance / this.pair.distance, this.pair);
      }
      this.host.panBy(now.x - this.pair.x, now.y - this.pair.y);
      this.showCursor();
    } else {
      this.scroll(now.x - this.pair.x, now.y - this.pair.y);
    }
    this.pair = now;
  }

  /** Starts a scroll; `direct` scrolls what is under the fingers. */
  private beginScrollAt(x: number, y: number): void {
    this.owed = { x: 0, y: 0 };
    if (this.host.mode() === 'direct') {
      this.putCursor(x, y);
    } else {
      this.assertCursor();
    }
  }

  /** Scrolls the host as if the finger held its page (the content follows). */
  private scroll(dx: number, dy: number): void {
    if (!this.host.live()) {
      return;
    }
    // The page under a finger moving down moves down, which is a wheel turned
    // up: positive on the wire. Right is a wheel turned left.
    this.owed.x -= dx * SCROLL_GAIN;
    this.owed.y += dy * SCROLL_GAIN;
    const x = Math.trunc(this.owed.x);
    const y = Math.trunc(this.owed.y);
    if (x === 0 && y === 0) {
      return;
    }
    this.owed.x -= x;
    this.owed.y -= y;
    this.sink.wheel(x, y, this.host.modifiers());
  }

  private beginDrag(): void {
    if (this.gesture !== 'press') {
      return;
    }
    const [finger] = this.fingers.values();
    this.gesture = 'drag';
    if (!finger || !this.host.live()) {
      return;
    }
    if (this.host.mode() === 'direct' && !this.putCursor(finger.x, finger.y)) {
      this.gesture = 'spent';
      return;
    }
    this.assertCursor();
    this.sink.press(logicalOfButton(0), 0, this.host.modifiers(), true);
    this.buttonHeld = true;
  }

  private release(): void {
    if (!this.buttonHeld) {
      return;
    }
    this.buttonHeld = false;
    this.sink.press(logicalOfButton(0), 0, this.host.modifiers(), false);
    this.host.clicked();
  }

  private click(button: number, at: { x: number; y: number }): void {
    if (!this.host.live()) {
      return;
    }
    // A finger beside the picture points at no pixel of it.
    if (this.host.mode() === 'direct' && !this.putCursor(at.x, at.y)) {
      return;
    }
    this.assertCursor();
    const modifiers = this.host.modifiers();
    this.sink.press(logicalOfButton(button), 0, modifiers, true);
    this.sink.press(logicalOfButton(button), 0, modifiers, false);
    this.host.clicked();
  }

  private nudgeCursor(dx: number, dy: number, elapsed: number): void {
    const picture = this.host.picture();
    if (picture.width <= 0 || picture.height <= 0) {
      return;
    }
    const speed = elapsed > 0 ? Math.hypot(dx, dy) / elapsed : 0;
    const gain = trackpadGain(speed);
    this.cursor = {
      x: unit(this.cursor.x + (dx * gain) / picture.width),
      y: unit(this.cursor.y + (dy * gain) / picture.height),
    };
    this.assertCursor();
    if (this.host.overflows()) {
      const pan = panToShow(this.cursorAt(), this.host.viewport());
      if (pan.dx !== 0 || pan.dy !== 0) {
        this.host.panBy(pan.dx, pan.dy);
      }
    }
    this.showCursor();
  }

  /** Puts the cursor under a client position; `false` when that is off the picture. */
  private putCursor(x: number, y: number): boolean {
    const picture = this.host.picture();
    if (!remotePointer(x, y, picture)) {
      return false;
    }
    this.cursor = {
      x: unit((x - picture.left) / picture.width),
      y: unit((y - picture.top) / picture.height),
    };
    this.assertCursor();
    this.showCursor();
    return true;
  }

  /**
   * Tells the host where the cursor is, before every action and not only when
   * it moved: the host never says where its own pointer is, and somebody at
   * its mouse, or this guest's own, may have moved it since.
   */
  private assertCursor(): void {
    if (!this.host.live()) {
      return;
    }
    const at = remotePointer(this.cursor.x, this.cursor.y, UNIT_BOX);
    if (at) {
      this.sink.pointerMove(at.x, at.y, this.host.modifiers());
    }
  }

  private showCursor(): void {
    this.host.cursorMoved(this.host.live() ? this.cursorAt() : null);
  }
}

const UNIT_BOX: Box = { left: 0, top: 0, width: 1, height: 1 };

function unit(value: number): number {
  return Math.min(1, Math.max(0, value));
}

/** What a host is to the one who watches it (ADR 0214). */
export type HostKind = 'phone' | 'computer';

/** The kind of host that names `os` as its system, or names none. */
export function hostKindOf(os: string | null): HostKind {
  return os === 'android' || os === 'ios' ? 'phone' : 'computer';
}

/** Where the pick for each kind of host is kept: neither changes the other. */
const TOUCH_MODE_KEYS: Readonly<Record<HostKind, string>> = {
  computer: 'lumepeer.view.touch-mode',
  phone: 'lumepeer.view.touch-mode.phone',
};

/**
 * How fingers drive this window: what was picked here last for a host of this
 * kind. Else a phone is touched where the finger is, as in the hand, and a
 * computer is driven as by a `trackpad` from a device whose main pointer is a
 * finger, and `direct` from one that has a touch screen besides its mouse.
 *
 * A host is taken for a computer until it has said what it is.
 */
export class TouchModePick {
  mode: TouchMode;
  private host: HostKind | null = null;
  private early = false;

  constructor(
    private readonly store: Storage,
    private readonly coarse: boolean,
  ) {
    this.mode = this.load('computer');
  }

  /** The host is of this kind. A pick made before that is one for this kind. */
  learned(host: HostKind): void {
    this.host = host;
    if (this.early) {
      this.save(host);
    } else {
      this.mode = this.load(host);
    }
  }

  /** The other mode from now on, and in the next window with such a host. */
  toggle(): void {
    this.mode = this.mode === 'trackpad' ? 'direct' : 'trackpad';
    if (this.host === null) {
      this.early = true;
    } else {
      this.save(this.host);
    }
  }

  private load(host: HostKind): TouchMode {
    try {
      const saved = this.store.getItem(TOUCH_MODE_KEYS[host]);
      if (saved === 'trackpad' || saved === 'direct') {
        return saved;
      }
    } catch {
      // No storage in this WebView: the default is as good every time.
    }
    return host === 'computer' && this.coarse ? 'trackpad' : 'direct';
  }

  private save(host: HostKind): void {
    try {
      this.store.setItem(TOUCH_MODE_KEYS[host], this.mode);
    } catch {
      // As above: it holds for this window and is asked again in the next.
    }
  }
}

/** What `navigator.connection` says, where a WebView has it at all. */
export interface ConnectionInfo {
  type?: string;
  saveData?: boolean;
}

/** Whether the picture should start on the data saver: metered, by its own word. */
export function onMobileData(connection: ConnectionInfo | undefined): boolean {
  return connection?.type === 'cellular' || connection?.saveData === true;
}
