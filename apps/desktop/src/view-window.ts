// Remote-view window logic (design doc §11, §13).
//
// Split from the `view.ts` entry point so every piece here is testable in
// jsdom: the decode of the binary IPC frame, the canvas paint, the overlay
// markup, and — the part that actually matters for §2.2 — the rule that
// pointer and keyboard listeners exist only while the session's `input` grant
// is live.
//
// Nothing here decides anything. `input` arrives on every frame from the Rust
// core and the host re-checks each event it receives; this module only stops
// sending events the guest already knows are not permitted.

import { html, type TemplateResult } from 'lit-html';

import type { Locale } from './i18n';
import { t } from './i18n';

/// Pipeline health as reported in the first byte of a `view_next_frame`
/// response.
///
/// `no-capture` and `no-encoder` are the host saying it cannot produce a
/// picture at all — a different thing from `failed`, which is a connection
/// that was lost. Nothing was lost in those two, and nothing is worth
/// retrying, so the window says so instead of blaming the network.
/// `capture-denied` is the same kind of answer from a host whose operating
/// system refused it screen capture (ADR 0110), and `encoder-failed` from a
/// host whose encoder refused every frame it was given (ADR 0135).
export type ViewStatus =
  | 'waiting'
  | 'live'
  | 'reconnecting'
  | 'failed'
  | 'no-capture'
  | 'no-encoder'
  | 'secure-desktop'
  | 'capture-denied'
  | 'encoder-failed';

// Append-only: this array's index is the byte the Rust side's `ViewStatus::code`
// writes into the IPC response (`apps/desktop/src-tauri/src/view.rs`).
const STATUS_BY_CODE: readonly ViewStatus[] = [
  'waiting',
  'live',
  'reconnecting',
  'failed',
  'no-capture',
  'no-encoder',
  'secure-desktop',
  'capture-denied',
  'encoder-failed',
];

/** Bytes of the fixed header every `view_next_frame` response carries. */
export const VIEW_RESPONSE_HEADER_BYTES = 18;

/** Flags byte bit: the session's `input` grant is live right now. */
export const VIEW_FLAG_INPUT = 0b01;
/** Flags byte bit: the host says it is recording this session (§17). */
export const VIEW_FLAG_RECORDING = 0b10;
/** Flags byte bit: the host's sound has reached this window (ADR 0171). */
export const VIEW_FLAG_AUDIO = 0b1000;

/** Logical identifiers at or above this value are pointer buttons, not keys. */
export const POINTER_BUTTON_LOGICAL_BASE = 0xf0000000;

/** Normalized pointer coordinate space of the protocol: 0..=65535. */
const POINTER_RANGE = 65535;

/**
 * How the remote picture is laid out inside the window (§11).
 *
 * - `fit` scales the picture to the window, preserving its aspect ratio.
 * - `actual` is one frame pixel to one *device* pixel, which is what makes
 *   "1:1" mean the same thing on a HiDPI screen as on any other.
 * - `scaled` is whatever the operator asked for, with the same device-pixel
 *   unit as `actual`.
 */
export type DisplayMode = 'fit' | 'actual' | 'scaled';

/** The display modes in the order the cycle hotkey walks them. */
export const DISPLAY_MODES: readonly DisplayMode[] = ['fit', 'actual', 'scaled'];

/** Narrowest and widest zoom the operator may ask for. */
export const MIN_SCALE = 0.25;
export const MAX_SCALE = 4;

/** How much one wheel notch or one zoom press moves the scale. */
export const SCALE_STEP = 0.25;

/**
 * Scale at or above which the picture is blitted without smoothing.
 *
 * One frame pixel to one device pixel, or bigger. At exactly one there is
 * nothing to interpolate and smoothing only costs time; above it, nearest
 * neighbour is what keeps a magnified screenshot crisp instead of turning
 * text into a smear.
 *
 * Below it the opposite holds and it is not a close call: minifying with
 * nearest neighbour *drops* pixels, so the thin strokes of a glyph fall out
 * whole and the picture comes apart. The default mode is `fit`, which is
 * almost always below one — a 1920×1080 host in a 960×640 window is 0.5 —
 * so this threshold is the difference between readable remote text and not.
 */
export const PIXELATED_MIN_SCALE = 1;

/**
 * Mirrors `crates/core/src/constants.rs::STREAM_SIZE_MIN_PX` (ADR 0060). Not
 * importable across the IPC boundary, so restated here the way
 * `MIN_SCALE_PERCENT` is in `toolbar.ts`, with the same reasoning: below this
 * a desktop is not a picture of anything, and the host refuses it as
 * malformed rather than encoding it.
 */
export const STREAM_SIZE_MIN_PX = 160;

/**
 * The largest picture a window that decodes in its own `WebView` may ask the
 * host for - `crates/core/src/constants.rs::MAX_STREAM_PIXELS`, as the axes
 * that pixel count is (ADR 0060).
 */
export const NATIVE_PICTURE_CEILING = { width: 3840, height: 2160 } as const;

/**
 * The largest picture a window on the RGBA fallback decoder may ask for -
 * `MAX_PICTURE_PIXELS`, which is the size of the shared-memory slot the
 * sandboxed worker of §11.3 returns pictures through (ADR 0018).
 *
 * A window on that path must keep asking for no more than this: the ceiling
 * is not the host being cautious, it is the only picture that fits.
 */
export const FALLBACK_PICTURE_CEILING = { width: 1920, height: 1080 } as const;

/**
 * The picture size to ask the host to encode, in this window's own device
 * pixels, or `null` while there is no viewport to measure (ADR 0060).
 *
 * The whole point is that one frame pixel should land on one device pixel.
 * `StreamScaleRequest` could only name a percentage of the *host's* screen,
 * which is a number this side cannot compute anything useful from - the host
 * knows its own screen and this window knows its own, and every disagreement
 * between the two was paid for twice: once in the host's box filter, once in
 * the canvas's bilinear one.
 *
 * `fit` asks for the viewport, because that is the whole area the picture is
 * about to be drawn into; the host fits its capture inside that box keeping
 * its own aspect ratio, so the letterboxed axis costs nothing. `actual` and
 * `scaled` ask for the ceiling instead: both draw at one frame pixel per
 * device pixel or larger, so the sharpest picture that exists is the most
 * pixels the host is willing to send, and the host clamps that to its own
 * screen anyway.
 *
 * Deliberately blind to the current frame size. The answer feeding back into
 * the frame it was computed from is how a resize loop starts, and this
 * function is called from the same place that reacts to a resized frame.
 */
export function streamSizeFor(
  layout: ViewLayout,
  viewport: { width: number; height: number },
  devicePixelRatio: number,
  ceiling: { width: number; height: number },
): { width: number; height: number } | null {
  if (layout.mode !== 'fit') {
    return { width: ceiling.width, height: ceiling.height };
  }
  const ratio = devicePixelRatio > 0 ? devicePixelRatio : 1;
  // Down to an even number, which is what the host's own 4:2:0 rounding will
  // do to it regardless; asking for the odd pixel only guarantees a one-pixel
  // disagreement between what was asked for and what arrives.
  const even = (value: number): number => Math.floor(value) & ~1;
  const width = even(viewport.width * ratio);
  const height = even(viewport.height * ratio);
  if (width < STREAM_SIZE_MIN_PX || height < STREAM_SIZE_MIN_PX) {
    // A window this small is one that has not been laid out yet. Asking for
    // the floor would spend a keyframe on a size about to change.
    return null;
  }
  return {
    width: Math.min(width, ceiling.width),
    height: Math.min(height, ceiling.height),
  };
}

/** Everything about where the picture is and how big it is drawn. */
export interface ViewLayout {
  mode: DisplayMode;
  /**
   * Device pixels per frame pixel, used by `scaled`.
   *
   * Deliberately *not* CSS pixels: at `1` on a 2x screen the picture would be
   * drawn at half its real resolution and "1:1" would be a lie.
   */
  scale: number;
  /** Pan, in CSS pixels, away from the centred position. */
  offsetX: number;
  offsetY: number;
}

/** A rectangle in the same coordinates `MouseEvent.clientX/Y` use. */
export interface Box {
  left: number;
  top: number;
  width: number;
  height: number;
}

/** The layout a freshly opened window starts in. */
export function defaultLayout(): ViewLayout {
  return { mode: 'fit', scale: 1, offsetX: 0, offsetY: 0 };
}

/**
 * A host screen made to fit this window (ADR 0197) is up to this many pixels
 * smaller: a display's width comes in cells of eight.
 */
const DISPLAY_CELL_PX = 8;

/**
 * Device pixels per frame pixel for this layout.
 *
 * `fit` is computed from the window; the other two are the operator's own
 * number, and `actual` is the special case of it being exactly one.
 */
export function effectiveScale(
  layout: ViewLayout,
  frame: { width: number; height: number },
  viewport: { width: number; height: number },
  devicePixelRatio: number,
): number {
  if (frame.width <= 0 || frame.height <= 0) {
    return 1;
  }
  if (layout.mode === 'actual') {
    return 1;
  }
  if (layout.mode === 'scaled') {
    return clamp(layout.scale, MIN_SCALE, MAX_SCALE);
  }
  const scale = Math.min(
    (viewport.width * devicePixelRatio) / frame.width,
    (viewport.height * devicePixelRatio) / frame.height,
  );
  if (
    // Drawn pixel for pixel rather than blurred to win those few pixels.
    scale > 1 &&
    viewport.width * devicePixelRatio - frame.width < DISPLAY_CELL_PX &&
    viewport.height * devicePixelRatio - frame.height < DISPLAY_CELL_PX
  ) {
    return 1;
  }
  return scale > 0 && Number.isFinite(scale) ? scale : 1;
}

/**
 * How the canvas should be resampled at this layout: `pixelated` at
 * {@link PIXELATED_MIN_SCALE} and above, `auto` below it.
 *
 * Not a CSS rule, because CSS cannot see the scale: the picture's size comes
 * from the frame, the window and the display mode, all of which change at
 * runtime. The stylesheet's `pixelated` is the starting value, for the moment
 * before the first frame arrives, and this overrides it from then on.
 */
export function imageRenderingFor(
  layout: ViewLayout,
  frame: { width: number; height: number },
  viewport: { width: number; height: number },
  devicePixelRatio: number,
): 'pixelated' | 'auto' {
  const scale = effectiveScale(layout, frame, viewport, devicePixelRatio);
  return scale >= PIXELATED_MIN_SCALE ? 'pixelated' : 'auto';
}

/**
 * Whether a newly painted frame makes the layout stale.
 *
 * The layout is a function of the frame's size, the window's size and the
 * display mode, and of nothing that changes from one frame to the next — so
 * laying out on every painted frame spent a `getBoundingClientRect` and a full
 * recompute thirty times a second on an answer that was the same every time.
 * The window's own size is covered by the `resize` listener, and a mode or
 * zoom change lays out where it happens; this is the third and last thing that
 * can move the picture, and it moves rarely.
 */
export function frameResized(
  frame: { width: number; height: number },
  previous: { width: number; height: number },
): boolean {
  return frame.width !== previous.width || frame.height !== previous.height;
}

/**
 * The CSS size the canvas *element* must be given.
 *
 * The element's size, never `canvas.width`/`canvas.height`: the backing buffer
 * has to stay at the frame's own resolution, or `putImageData` — which cannot
 * scale — would have to be replaced by a per-frame manual resample.
 */
export function displaySize(
  layout: ViewLayout,
  frame: { width: number; height: number },
  viewport: { width: number; height: number },
  devicePixelRatio: number,
): { width: number; height: number } {
  const scale = effectiveScale(layout, frame, viewport, devicePixelRatio);
  return {
    width: (frame.width * scale) / devicePixelRatio,
    height: (frame.height * scale) / devicePixelRatio,
  };
}

/**
 * Where the picture actually sits on screen: centred in the viewport, then
 * moved by the pan.
 *
 * This is the geometry {@link remotePointer} needs, and computing it here
 * rather than reading it back off the DOM is what makes every display mode
 * testable in jsdom, which has no layout at all.
 */
export function pictureBox(
  layout: ViewLayout,
  frame: { width: number; height: number },
  viewport: Box,
  devicePixelRatio: number,
): Box {
  const { width, height } = displaySize(layout, frame, viewport, devicePixelRatio);
  return {
    left: viewport.left + (viewport.width - width) / 2 + layout.offsetX,
    top: viewport.top + (viewport.height - height) / 2 + layout.offsetY,
    width,
    height,
  };
}

/**
 * Maps a pointer position in window coordinates onto the protocol's
 * normalized remote coordinate space.
 *
 * The one place the conversion happens, and the reason it is a function of an
 * explicit box rather than of the canvas: the moment the picture can be zoomed
 * and panned, "the canvas fills the window" stops being true, and a mapping
 * that assumed it would send the host coordinates that are wrong by exactly
 * the pan — silently, with no error anywhere.
 *
 * `null` for a point outside the picture: there is no remote pixel under it,
 * and clamping to the edge would report a click the operator did not make.
 */
export function remotePointer(
  clientX: number,
  clientY: number,
  picture: Box,
): { x: number; y: number } | null {
  if (picture.width <= 0 || picture.height <= 0) {
    return null;
  }
  const x = ((clientX - picture.left) / picture.width) * POINTER_RANGE;
  const y = ((clientY - picture.top) / picture.height) * POINTER_RANGE;
  if (x < 0 || y < 0 || x > POINTER_RANGE || y > POINTER_RANGE) {
    return null;
  }
  return { x: clampCoordinate(x), y: clampCoordinate(y) };
}

/**
 * The pan needed to keep the picture reachable: never so far that none of it
 * is on screen.
 *
 * A picture smaller than the window cannot be panned at all — there is
 * nothing off-screen to bring into view, and letting it drift would only lose
 * it.
 */
export function clampPan(
  layout: ViewLayout,
  frame: { width: number; height: number },
  viewport: { width: number; height: number },
  devicePixelRatio: number,
): ViewLayout {
  const { width, height } = displaySize(layout, frame, viewport, devicePixelRatio);
  const limitX = Math.max(0, (width - viewport.width) / 2);
  const limitY = Math.max(0, (height - viewport.height) / 2);
  return {
    ...layout,
    offsetX: clamp(layout.offsetX, -limitX, limitX),
    offsetY: clamp(layout.offsetY, -limitY, limitY),
  };
}

/**
 * Whether the picture is larger than the window, so a pan has somewhere to go.
 *
 * Half a CSS pixel of slack: `fit` computes its scale from the window and can
 * land a rounding error past the edge, which is not a picture anyone can pan.
 */
export function pictureOverflows(
  layout: ViewLayout,
  frame: { width: number; height: number },
  viewport: { width: number; height: number },
  devicePixelRatio: number,
): boolean {
  const { width, height } = displaySize(layout, frame, viewport, devicePixelRatio);
  return width > viewport.width + 0.5 || height > viewport.height + 0.5;
}

/**
 * Applies a zoom step, switching the layout into `scaled` and keeping the
 * scale the operator was already looking at as the starting point.
 *
 * Zooming out of `fit` from `fit`'s own scale is what makes the first press
 * feel like a nudge rather than a jump.
 */
export function zoomBy(
  layout: ViewLayout,
  steps: number,
  frame: { width: number; height: number },
  viewport: { width: number; height: number },
  devicePixelRatio: number,
): ViewLayout {
  const from = effectiveScale(layout, frame, viewport, devicePixelRatio);
  return {
    ...layout,
    mode: 'scaled',
    scale: clamp(from + steps * SCALE_STEP, MIN_SCALE, MAX_SCALE),
  };
}

/**
 * How much the sides of a picture may shift against each other before it is
 * one of another shape. The host rounds each size it sends to even pixels,
 * which on a small picture is over a hundredth.
 */
const SHAPE_TOLERANCE = 0.05;

/**
 * Whether a picture of `next` has another shape than one of `before`: the
 * phone was turned or unfolded. The same picture in another size has not.
 */
export function shapeChanged(
  before: { width: number; height: number } | null,
  next: { width: number; height: number },
): boolean {
  if (before === null) {
    return true;
  }
  const ratio = (before.width * next.height) / (before.height * next.width);
  return Math.abs(ratio - 1) > SHAPE_TOLERANCE;
}

/**
 * The layout for a frame of a new size that keeps the picture as large on
 * screen as it was.
 *
 * Only `scaled` needs it: its scale counts device pixels for each *frame*
 * pixel, and leaving `fit` is itself what makes the host send a larger frame
 * ({@link streamSizeFor}), so without this the picture jumps a moment after
 * every zoom that starts from a fitted window (ADR 0196).
 */
export function keepPictureSize(
  layout: ViewLayout,
  previous: { width: number; height: number },
  next: { width: number; height: number },
): ViewLayout {
  if (layout.mode !== 'scaled' || previous.width <= 0 || next.width <= 0) {
    return layout;
  }
  // By the longer side, which is the same one unless the host was turned: its
  // width is then another side, and nothing about the zoom has changed.
  const longer = Math.max(previous.width, previous.height) / Math.max(next.width, next.height);
  const scale = clamp(layout.scale * longer, MIN_SCALE, MAX_SCALE);
  return { ...layout, scale };
}

/** The next mode in {@link DISPLAY_MODES}, wrapping round. */
export function nextDisplayMode(mode: DisplayMode): DisplayMode {
  const index = DISPLAY_MODES.indexOf(mode);
  return DISPLAY_MODES[(index + 1) % DISPLAY_MODES.length] ?? 'fit';
}

function clamp(value: number, low: number, high: number): number {
  return Math.max(low, Math.min(high, value));
}

export interface ViewFrame {
  status: ViewStatus;
  /** Whether the session's `input` grant is live right now. */
  input: boolean;
  /**
   * Whether the host says it is recording this session (§17).
   *
   * The host's own statement, arriving on every frame like `input` does.
   * Nothing on this side infers it, and nothing on this side can turn the
   * indicator off while the host still says otherwise — "no hidden capture"
   * is the rule the badge exists for (§2.2).
   */
  recording: boolean;
  /**
   * Whether the host's sound has reached this window, which is what shows
   * its Sound button (ADR 0171).
   */
  audio: boolean;
  width: number;
  height: number;
  timestampUs: number;
  /** RGBA8 pixels; empty until the first picture is decoded. */
  pixels: Uint8ClampedArray;
}

/**
 * Parses the binary response of `view_next_frame`.
 *
 * Layout, little endian:
 * `status:u8 | flags:u8 | width:u32 | height:u32 | timestamp_us:u64 | RGBA8`.
 */
export function decodeViewFrame(buffer: ArrayBuffer): ViewFrame {
  if (buffer.byteLength < VIEW_RESPONSE_HEADER_BYTES) {
    throw new Error(`view frame is ${buffer.byteLength} bytes, expected at least ${VIEW_RESPONSE_HEADER_BYTES}`);
  }
  const header = new DataView(buffer, 0, VIEW_RESPONSE_HEADER_BYTES);
  const status = STATUS_BY_CODE[header.getUint8(0)];
  if (!status) {
    throw new Error(`unknown view status ${header.getUint8(0)}`);
  }
  const flags = header.getUint8(1);
  return {
    status,
    input: (flags & VIEW_FLAG_INPUT) !== 0,
    recording: (flags & VIEW_FLAG_RECORDING) !== 0,
    audio: (flags & VIEW_FLAG_AUDIO) !== 0,
    width: header.getUint32(2, true),
    height: header.getUint32(6, true),
    // The timestamp only ever orders frames; Number is exact well past any
    // realistic session length in microseconds.
    timestampUs: Number(header.getBigUint64(10, true)),
    pixels: new Uint8ClampedArray(buffer, VIEW_RESPONSE_HEADER_BYTES),
  };
}

/**
 * Paints a decoded picture onto the canvas, resizing it when the remote screen
 * changes resolution. Returns whether anything was painted.
 */
export function paintFrame(canvas: HTMLCanvasElement, frame: ViewFrame): boolean {
  if (frame.width === 0 || frame.height === 0 || frame.pixels.length < frame.width * frame.height * 4) {
    return false;
  }
  const context = canvas.getContext('2d');
  if (!context) {
    return false;
  }
  if (canvas.width !== frame.width || canvas.height !== frame.height) {
    canvas.width = frame.width;
    canvas.height = frame.height;
  }
  // `pixels` is a view onto the IPC buffer and may be longer than one picture
  // if the host ever pads; ImageData needs exactly width*height*4. The buffer
  // always comes from an IPC response, i.e. a plain (never shared) ArrayBuffer,
  // which is the only thing the cast asserts — no copy per frame.
  const exact = new Uint8ClampedArray(
    frame.pixels.buffer as ArrayBuffer,
    frame.pixels.byteOffset,
    frame.width * frame.height * 4,
  );
  context.putImageData(new ImageData(exact, frame.width, frame.height), 0, 0);
  return true;
}

/** Bytes of the fixed header every `view_cursor` response carries. */
export const CURSOR_RESPONSE_HEADER_BYTES = 12;

/**
 * The host's cursor, as the `view_cursor` IPC call describes it.
 *
 * `seq` is 0 when the host has announced no cursor at all — it is still
 * drawing one into the picture — and the overlay must stay empty, because two
 * cursors are worse than one that lags (§11).
 */
export interface CursorShape {
  seq: number;
  width: number;
  height: number;
  hotspotX: number;
  hotspotY: number;
  /** Premultiplied BGRA, or empty when this poll carried no new pixels. */
  pixels: Uint8ClampedArray;
}

/**
 * Parses the binary response of `view_cursor`.
 *
 * Layout, little endian:
 * `seq:u32 | width:u16 | height:u16 | hotspot_x:u16 | hotspot_y:u16 | BGRA8`.
 */
export function decodeCursorShape(buffer: ArrayBuffer): CursorShape {
  if (buffer.byteLength < CURSOR_RESPONSE_HEADER_BYTES) {
    throw new Error(
      `cursor response is ${buffer.byteLength} bytes, expected at least ${CURSOR_RESPONSE_HEADER_BYTES}`,
    );
  }
  const header = new DataView(buffer, 0, CURSOR_RESPONSE_HEADER_BYTES);
  return {
    seq: header.getUint32(0, true),
    width: header.getUint16(4, true),
    height: header.getUint16(6, true),
    hotspotX: header.getUint16(8, true),
    hotspotY: header.getUint16(10, true),
    pixels: new Uint8ClampedArray(buffer, CURSOR_RESPONSE_HEADER_BYTES),
  };
}

/**
 * Paints the host's cursor onto its own layer, at its own size.
 *
 * A separate canvas rather than the video one: drawn into the same context it
 * would have to be erased by hand on every frame, and the picture underneath
 * repaints thirty times a second while the cursor changes when someone crosses
 * a text field.
 *
 * The bytes arrive as premultiplied BGRA (see `CursorShapeData::rgba`); the
 * canvas wants straight RGBA, so the channels are swapped and the colour is
 * divided back out by the alpha. Skipping the un-premultiply leaves every
 * antialiased edge too dark against a light background.
 *
 * Returns whether anything was painted.
 */
export function paintCursor(canvas: HTMLCanvasElement, cursor: CursorShape): boolean {
  const pixelCount = cursor.width * cursor.height;
  if (pixelCount === 0 || cursor.pixels.length < pixelCount * 4) {
    return false;
  }
  const context = canvas.getContext('2d');
  if (!context) {
    return false;
  }
  if (canvas.width !== cursor.width || canvas.height !== cursor.height) {
    canvas.width = cursor.width;
    canvas.height = cursor.height;
  }
  const rgba = new Uint8ClampedArray(pixelCount * 4);
  for (let index = 0; index < pixelCount; index += 1) {
    const at = index * 4;
    const alpha = cursor.pixels[at + 3] ?? 0;
    const scale = alpha === 0 ? 0 : 255 / alpha;
    rgba[at] = Math.min(255, (cursor.pixels[at + 2] ?? 0) * scale);
    rgba[at + 1] = Math.min(255, (cursor.pixels[at + 1] ?? 0) * scale);
    rgba[at + 2] = Math.min(255, (cursor.pixels[at] ?? 0) * scale);
    rgba[at + 3] = alpha;
  }
  context.clearRect(0, 0, canvas.width, canvas.height);
  context.putImageData(new ImageData(rgba, cursor.width, cursor.height), 0, 0);
  return true;
}

/** Across the dot of {@link pointerDot}, in the host's pixels. */
const POINTER_DOT_PX = 48;

/**
 * A light dot with a dark rim: the cursor of a host that has none of its own.
 *
 * A phone draws no cursor and announces none, so a finger that moves one as on
 * a trackpad would move something nobody sees (ADR 0214).
 */
export function pointerDot(): CursorShape {
  const middle = (POINTER_DOT_PX - 1) / 2;
  const pixels = new Uint8ClampedArray(POINTER_DOT_PX * POINTER_DOT_PX * 4);
  for (let at = 0; at < POINTER_DOT_PX * POINTER_DOT_PX; at += 1) {
    const away = Math.hypot((at % POINTER_DOT_PX) - middle, Math.floor(at / POINTER_DOT_PX) - middle);
    if (away <= middle) {
      const alpha = 200;
      const light = away > middle * 0.75 ? 0 : alpha;
      pixels.set([light, light, light, alpha], at * 4);
    }
  }
  const half = POINTER_DOT_PX / 2;
  return {
    seq: 0,
    width: POINTER_DOT_PX,
    height: POINTER_DOT_PX,
    hotspotX: half,
    hotspotY: half,
    pixels,
  };
}

/**
 * Where the cursor layer belongs on screen, in client coordinates.
 *
 * The hotspot is the point that has to sit under the pointer, not the shape's
 * top-left: an arrow's hotspot is its tip and an I-beam's is its middle, so
 * placing the bitmap by its corner puts every cursor a few pixels off in a
 * direction that changes with the cursor.
 *
 * The shape is drawn at the picture's own scale, so it grows and shrinks with
 * the display mode rather than staying a fixed size over a zoomed screen.
 */
export function cursorPlacement(
  pointer: { x: number; y: number },
  cursor: CursorShape,
  picture: Box,
  frame: { width: number; height: number },
): { left: number; top: number; width: number; height: number } {
  const scale = frame.width > 0 ? picture.width / frame.width : 1;
  return {
    left: pointer.x - cursor.hotspotX * scale,
    top: pointer.y - cursor.hotspotY * scale,
    width: cursor.width * scale,
    height: cursor.height * scale,
  };
}

/**
 * The `cursor` the picture canvas should carry right now.
 *
 * `none` in exactly one state: the host announced a shape, the operator left
 * the overlay on, and the pointer is over the picture — the layer is already
 * showing where the pointer is, and the system arrow underneath it would be a
 * second cursor. Everything else is the ordinary arrow, including the moment
 * the pointer leaves the picture: `none` left behind there would take the
 * pointer away over the toolbar and the chat panel too.
 *
 * Never `crosshair`. That was for hosts that composite their own cursor into
 * the frame, from before the shape had a channel of its own (ADR 0038); those
 * hosts announce no shape and get the arrow here.
 */
export function cursorCssFor(
  hasShape: boolean,
  localCursor: boolean,
  overPicture: boolean,
): 'none' | 'default' {
  return hasShape && localCursor && overPicture ? 'none' : 'default';
}

/** Where forwarded input events go. The entry point wires this to Tauri IPC. */
export interface InputSink {
  pointerMove(x: number, y: number, modifiers: number): void;
  press(logical: number, scancode: number, modifiers: number, pressed: boolean): void;
  wheel(dx: number, dy: number, modifiers: number): void;
}

/** Modifier bits, matching the order the host reads them back out. */
export const MODIFIER_SHIFT = 1;
export const MODIFIER_CTRL = 2;
export const MODIFIER_ALT = 4;
export const MODIFIER_META = 8;

function modifiersOf(event: MouseEvent | KeyboardEvent | WheelEvent): number {
  return (
    (event.shiftKey ? MODIFIER_SHIFT : 0) |
    (event.ctrlKey ? MODIFIER_CTRL : 0) |
    (event.altKey ? MODIFIER_ALT : 0) |
    (event.metaKey ? MODIFIER_META : 0)
  );
}

// A webview reports `KeyboardEvent.key`/`.code`, never a physical scancode, so
// `scancode` is sent as 0 and the host resolves the logical identifier. Single
// characters travel as their code point; named keys get a stable id from this
// table rather than a hash, so the mapping stays reviewable.
const NAMED_KEYS: Readonly<Record<string, number>> = {
  Backspace: 0x08,
  Tab: 0x09,
  Enter: 0x0d,
  Escape: 0x1b,
  Delete: 0x7f,
  ArrowLeft: 0xe000,
  ArrowUp: 0xe001,
  ArrowRight: 0xe002,
  ArrowDown: 0xe003,
  Home: 0xe004,
  End: 0xe005,
  PageUp: 0xe006,
  PageDown: 0xe007,
  Insert: 0xe008,
  Shift: 0xe010,
  Control: 0xe011,
  Alt: 0xe012,
  Meta: 0xe013,
  CapsLock: 0xe014,
  ContextMenu: 0xe015,
  PrintScreen: 0xe016,
  ScrollLock: 0xe017,
  Pause: 0xe018,
  NumLock: 0xe019,
};

/**
 * Physical keys, as evdev codes, keyed by `KeyboardEvent.code`.
 *
 * A character is not enough to press a key with. `event.key` under a chord is
 * whatever the *guest's* layout puts on that key — 'c' on a US layout, 'с' on
 * a Russian one — and a host asked for a character types it, rather than
 * pressing the key an accelerator is listening for. That is why Ctrl+C copied
 * nothing: the host injected the letter through `KEYEVENTF_UNICODE`, which
 * carries no virtual key at all, so the application saw a stray character
 * arrive while Ctrl was held and no copy command ever fired
 * (ADR 0065; docs/bugs/17-remote-hotkeys.md).
 *
 * evdev rather than a Windows scancode or a macOS key code, because
 * `InputEventPayload::scancode` already meant an evdev code — the X11
 * injector reads it as `keycode - 8` — and one physical encoding on the wire
 * is what keeps the three host platforms translating from the same thing.
 *
 * `code` is the position on the keyboard, which is exactly what this needs to
 * be: it does not move when the operator switches layouts on either side.
 */
const EVDEV_CODES: Readonly<Record<string, number>> = {
  Escape: 1,
  Digit1: 2,
  Digit2: 3,
  Digit3: 4,
  Digit4: 5,
  Digit5: 6,
  Digit6: 7,
  Digit7: 8,
  Digit8: 9,
  Digit9: 10,
  Digit0: 11,
  Minus: 12,
  Equal: 13,
  Backspace: 14,
  Tab: 15,
  KeyQ: 16,
  KeyW: 17,
  KeyE: 18,
  KeyR: 19,
  KeyT: 20,
  KeyY: 21,
  KeyU: 22,
  KeyI: 23,
  KeyO: 24,
  KeyP: 25,
  BracketLeft: 26,
  BracketRight: 27,
  Enter: 28,
  ControlLeft: 29,
  KeyA: 30,
  KeyS: 31,
  KeyD: 32,
  KeyF: 33,
  KeyG: 34,
  KeyH: 35,
  KeyJ: 36,
  KeyK: 37,
  KeyL: 38,
  Semicolon: 39,
  Quote: 40,
  Backquote: 41,
  ShiftLeft: 42,
  Backslash: 43,
  KeyZ: 44,
  KeyX: 45,
  KeyC: 46,
  KeyV: 47,
  KeyB: 48,
  KeyN: 49,
  KeyM: 50,
  Comma: 51,
  Period: 52,
  Slash: 53,
  ShiftRight: 54,
  NumpadMultiply: 55,
  AltLeft: 56,
  Space: 57,
  CapsLock: 58,
  F1: 59,
  F2: 60,
  F3: 61,
  F4: 62,
  F5: 63,
  F6: 64,
  F7: 65,
  F8: 66,
  F9: 67,
  F10: 68,
  NumLock: 69,
  ScrollLock: 70,
  Numpad7: 71,
  Numpad8: 72,
  Numpad9: 73,
  NumpadSubtract: 74,
  Numpad4: 75,
  Numpad5: 76,
  Numpad6: 77,
  NumpadAdd: 78,
  Numpad1: 79,
  Numpad2: 80,
  Numpad3: 81,
  Numpad0: 82,
  NumpadDecimal: 83,
  IntlBackslash: 86,
  F11: 87,
  F12: 88,
  IntlRo: 89,
  IntlYen: 124,
  NumpadEnter: 96,
  ControlRight: 97,
  NumpadDivide: 98,
  PrintScreen: 99,
  AltRight: 100,
  Home: 102,
  ArrowUp: 103,
  PageUp: 104,
  ArrowLeft: 105,
  ArrowRight: 106,
  End: 107,
  ArrowDown: 108,
  PageDown: 109,
  Insert: 110,
  Delete: 111,
  AudioVolumeMute: 113,
  AudioVolumeDown: 114,
  AudioVolumeUp: 115,
  Pause: 119,
  MetaLeft: 125,
  MetaRight: 126,
  ContextMenu: 127,
  F13: 183,
  F14: 184,
  F15: 185,
  F16: 186,
  F17: 187,
  F18: 188,
  F19: 189,
  F20: 190,
  F21: 191,
  F22: 192,
  F23: 193,
  F24: 194,
};

/**
 * The physical key `code` names, as an evdev code, or 0 when this window does
 * not recognize it.
 *
 * 0 is the "no physical key" the wire has always carried, so a `code` outside
 * the table degrades to exactly the behaviour every key had before this
 * existed: the character travels and the host types it.
 */
export function evdevOfCode(code: string): number {
  return EVDEV_CODES[code] ?? 0;
}

/**
 * Logical identifier of a keyboard event, or `undefined` if unmappable.
 *
 * `undefined` no longer means the key is unforwardable: {@link evdevOfCode}
 * may still know where it sits, and a key with a position and no character
 * — `AltGraph`, a dead key, a `code` the layout leaves unlabelled — is one
 * the host can press by position. `ViewInput` sends 0 in that case, which is
 * the "no character" the host already reads as "use the physical key".
 */
export function logicalOfKey(key: string): number | undefined {
  const named = NAMED_KEYS[key];
  if (named !== undefined) {
    return named;
  }
  if (key.length === 1 || (key.length === 2 && key.codePointAt(0)! > 0xffff)) {
    return key.codePointAt(0);
  }
  if (/^F([1-9]|1[0-9]|2[0-4])$/.test(key)) {
    return 0xe100 + Number(key.slice(1));
  }
  return undefined;
}

/** Logical identifier of a pointer button. */
export function logicalOfButton(button: number): number {
  return POINTER_BUTTON_LOGICAL_BASE + button;
}

/**
 * Stops the local WebView's native context menu from popping up over the
 * remote picture. A right click already reaches the host as an ordinary
 * pointer-button press/release through {@link ViewInput} regardless of this
 * — this only removes the local popup that would otherwise sit on top of
 * whatever the host's own right-click menu shows.
 */
export function suppressContextMenu(target: EventTarget): void {
  target.addEventListener('contextmenu', (event) => event.preventDefault());
}

/**
 * Whether `target` is a local text field this window must not type over.
 *
 * The keyboard listeners sit on the *document*, not on the canvas, because a
 * canvas cannot hold focus and a window that only forwarded what the picture
 * was focused on would forward nothing at all. The cost of that is this
 * function: everything typed anywhere in the window reaches the forwarder,
 * including what is typed into the window's own chat box, and without a guard
 * the chat box receives no characters at all — every one of them is consumed
 * here and sent to the other machine.
 *
 * `event.target` rather than `document.activeElement`: the two agree in a
 * browser but not in every test, and the event's own target is the one that
 * actually produced the keystroke.
 */
export function isLocalTextTarget(target: EventTarget | null): boolean {
  if (!(target instanceof Element)) {
    return false;
  }
  if ((target as HTMLElement).isContentEditable) {
    return true;
  }
  const tag = target.tagName;
  return tag === 'INPUT' || tag === 'TEXTAREA' || tag === 'SELECT';
}

/**
 * Whether a finger made this event. Those are gestures, read as a whole by
 * `TouchInput` (`view-touch.ts`, ADR 0196); a mouse and a pen point at one
 * pixel and are forwarded as they come.
 */
export function isTouch(event: PointerEvent): boolean {
  return event.pointerType === 'touch';
}

/**
 * Owner of the view window's pointer and keyboard listeners.
 *
 * Listeners are attached on `setEnabled(true)` and fully removed on
 * `setEnabled(false)`: a session whose role was lowered mid-flight must stop
 * *producing* events, not merely have them rejected further down (§8.1).
 *
 * Where the picture is on screen comes from `geometry`, not from the element:
 * the mapping has to agree with whatever the display mode and the pan did, and
 * reading it back off the DOM would tie the one piece of arithmetic that can go
 * silently wrong to a layout engine no test has.
 */
export class ViewInput {
  private attached = false;

  /**
   * Every key this window has told the host to hold down and not yet told it
   * to let go of.
   *
   * Keyed by `code` so the release matches the press even when the character
   * changed underneath it: holding Shift and letting go of it mid-chord makes
   * the browser report a different `key` for the *same* physical key, and a
   * release matched by character then names a key nobody pressed.
   */
  private readonly held = new Map<string, { logical: number; scancode: number }>();

  private readonly onPointerMove = (event: PointerEvent): void => {
    if (isTouch(event)) {
      return;
    }
    const remote = remotePointer(event.clientX, event.clientY, this.geometry());
    // Outside the picture: there is no remote pixel under the pointer, and
    // reporting the nearest edge would be a move the operator did not make.
    if (!remote) {
      return;
    }
    this.sink.pointerMove(remote.x, remote.y, modifiersOf(event));
  };

  private readonly onPointerDown = (event: PointerEvent): void => {
    // A pan gesture — the middle button over a picture larger than the
    // window, or space with the left button — is claimed by `installPan` in
    // the capture phase before this listener runs, and stays local.
    if (event.defaultPrevented || isTouch(event)) {
      return;
    }
    // A middle press that reaches the host must not also start the
    // browser's own middle-click autoscroll here.
    if (event.button === POINTER_BUTTON_PAN) {
      event.preventDefault();
    }
    this.sink.press(logicalOfButton(event.button), 0, modifiersOf(event), true);
  };

  private readonly onPointerUp = (event: PointerEvent): void => {
    if (event.defaultPrevented || isTouch(event)) {
      return;
    }
    this.sink.press(logicalOfButton(event.button), 0, modifiersOf(event), false);
  };

  private readonly onWheel = (event: WheelEvent): void => {
    event.preventDefault();
    // Ctrl+wheel zooms locally (§11) and is not scrolling the remote machine.
    if (event.ctrlKey) {
      return;
    }
    // The wire carries a wheel notch's sign — positive is up and right — while
    // the DOM reports the direction the content moves, positive down. Vertical
    // is flipped so a downward scroll here scrolls down on the host.
    this.sink.wheel(clampDelta(event.deltaX), clampDelta(-event.deltaY), modifiersOf(event));
  };

  private readonly onKeyDown = (event: KeyboardEvent): void => this.forwardKey(event, true);

  private readonly onKeyUp = (event: KeyboardEvent): void => this.forwardKey(event, false);

  private readonly onBlur = (): void => this.releaseHeld();

  constructor(
    private readonly surface: HTMLElement,
    private readonly sink: InputSink,
    private readonly keyboard: EventTarget = surface.ownerDocument ?? document,
    /**
     * Where the picture is right now, in client coordinates.
     *
     * Defaults to the element's own box, which is correct while the picture
     * fills it; a window that zooms and pans supplies {@link pictureBox}
     * instead.
     */
    private readonly geometry: () => Box = () => surface.getBoundingClientRect(),
  ) {}

  get enabled(): boolean {
    return this.attached;
  }

  setEnabled(enabled: boolean): void {
    if (enabled === this.attached) {
      return;
    }
    this.attached = enabled;
    if (enabled) {
      this.surface.addEventListener('pointermove', this.onPointerMove as EventListener);
      this.surface.addEventListener('pointerdown', this.onPointerDown as EventListener);
      this.surface.addEventListener('pointerup', this.onPointerUp as EventListener);
      this.surface.addEventListener('wheel', this.onWheel as EventListener, { passive: false });
      this.keyboard.addEventListener('keydown', this.onKeyDown as EventListener);
      this.keyboard.addEventListener('keyup', this.onKeyUp as EventListener);
      window.addEventListener('blur', this.onBlur);
      return;
    }
    this.surface.removeEventListener('pointermove', this.onPointerMove as EventListener);
    this.surface.removeEventListener('pointerdown', this.onPointerDown as EventListener);
    this.surface.removeEventListener('pointerup', this.onPointerUp as EventListener);
    this.surface.removeEventListener('wheel', this.onWheel as EventListener);
    this.keyboard.removeEventListener('keydown', this.onKeyDown as EventListener);
    this.keyboard.removeEventListener('keyup', this.onKeyUp as EventListener);
    window.removeEventListener('blur', this.onBlur);
    // A session whose role was lowered mid-flight stops producing events, and
    // anything it was mid-press on has to be let go of first: the host cannot
    // work out on its own that the key is never coming back up.
    this.releaseHeld();
  }

  private forwardKey(event: KeyboardEvent, pressed: boolean): void {
    // A client hotkey has already been handled and marked; forwarding it too
    // would deliver half a chord to the remote machine (§11).
    if (event.defaultPrevented) {
      return;
    }
    // Typed into one of this window's own fields — the chat box. Neither
    // forwarded nor cancelled: the field has to receive the character, and the
    // remote machine has no business seeing it.
    if (isLocalTextTarget(event.target)) {
      return;
    }
    const scancode = evdevOfCode(event.code);
    const logical = logicalOfKey(event.key) ?? 0;
    // Neither a character nor a position: nothing to press over there.
    if (logical === 0 && scancode === 0) {
      return;
    }
    event.preventDefault();
    if (pressed) {
      this.held.set(event.code, { logical, scancode });
    } else {
      this.held.delete(event.code);
    }
    this.sink.press(logical, scancode, modifiersOf(event), pressed);
  }


  /**
   * Lets go, over there, of everything this window is still holding down.
   *
   * The window stops receiving key events the moment it loses focus, so a
   * chord interrupted by Alt+Tab — or by the operator clicking away mid-press
   * — delivers its press and never its release, and the host goes on believing
   * Ctrl is down. Every later keystroke is then silently a chord: typing 'c'
   * copies, 'w' closes a window, and the session reads as "some combinations
   * just do not work" (docs/bugs/17-remote-hotkeys.md).
   */
  releaseHeld(): void {
    for (const [, key] of this.held) {
      this.sink.press(key.logical, key.scancode, 0, false);
    }
    this.held.clear();
  }
}

/**
 * Pointer button that pans locally when the picture is larger than the
 * window: middle. Over a picture that fits there is nothing to pan, and the
 * press reaches the host like any other button.
 */
export const POINTER_BUTTON_PAN = 1;

/** What a pan gesture needs to know and to change. */
export interface PanHost {
  /** The layout as it stands. */
  layout(): ViewLayout;
  /** Moves the picture by `dx`/`dy` CSS pixels. */
  panBy(dx: number, dy: number): void;
  /**
   * Whether the picture is larger than the window. Only then does the middle
   * button pan; otherwise it belongs to the host.
   */
  canPan(): boolean;
}

/**
 * Wires local panning onto `surface`: middle-button drag, or space held with
 * the left button.
 *
 * Never the plain left button. That one is the remote machine's, and a pan
 * gesture that stole it would make the picture unusable for the thing it is
 * there for.
 *
 * The pointer half takes nothing from the host it does not need: the middle
 * button is claimed only while the picture is larger than the window, and
 * otherwise reaches the host like any other button (a host's own middle
 * click — paste on X11, open in a new tab, close a tab — would be lost
 * otherwise). A space-drag is claimed in the capture phase so the left press
 * never reaches {@link ViewInput}. The space *key* is a different
 * matter — it is a real key the operator pressed and it still travels, which
 * is why the middle button is the gesture the help text names first.
 *
 * Returns a teardown for the listeners it installs.
 */
export function installPan(surface: HTMLElement, host: PanHost, keyboard: EventTarget): () => void {
  let spaceHeld = false;
  let dragging: { x: number; y: number } | null = null;

  const isPanGesture = (event: PointerEvent): boolean =>
    (event.button === POINTER_BUTTON_PAN && host.canPan()) || (spaceHeld && event.button === 0);

  const onKeyDown = (event: Event): void => {
    if ((event as KeyboardEvent).code === 'Space') {
      spaceHeld = true;
    }
  };
  const onKeyUp = (event: Event): void => {
    if ((event as KeyboardEvent).code === 'Space') {
      spaceHeld = false;
    }
  };
  const onPointerDown = (event: Event): void => {
    const pointer = event as PointerEvent;
    if (!isPanGesture(pointer)) {
      return;
    }
    // Marks the event so the input forwarder skips it: a space-drag that also
    // clicked the remote machine would be worse than no pan at all.
    pointer.preventDefault();
    dragging = { x: pointer.clientX, y: pointer.clientY };
    surface.setPointerCapture?.(pointer.pointerId);
  };
  const onPointerMove = (event: Event): void => {
    if (!dragging) {
      return;
    }
    const pointer = event as PointerEvent;
    host.panBy(pointer.clientX - dragging.x, pointer.clientY - dragging.y);
    dragging = { x: pointer.clientX, y: pointer.clientY };
  };
  const onPointerUp = (event: Event): void => {
    if (!dragging) {
      return;
    }
    // The release that ends a pan is claimed too, or the host would get a
    // button release for a press it never saw.
    event.preventDefault();
    dragging = null;
  };

  // Capture phase for the two that have to beat the input forwarder attached
  // to the canvas underneath; the rest are ordinary.
  keyboard.addEventListener('keydown', onKeyDown);
  keyboard.addEventListener('keyup', onKeyUp);
  surface.addEventListener('pointerdown', onPointerDown, true);
  surface.addEventListener('pointermove', onPointerMove);
  surface.addEventListener('pointerup', onPointerUp, true);
  surface.addEventListener('pointercancel', onPointerUp, true);

  return () => {
    keyboard.removeEventListener('keydown', onKeyDown);
    keyboard.removeEventListener('keyup', onKeyUp);
    surface.removeEventListener('pointerdown', onPointerDown, true);
    surface.removeEventListener('pointermove', onPointerMove);
    surface.removeEventListener('pointerup', onPointerUp, true);
    surface.removeEventListener('pointercancel', onPointerUp, true);
  };
}

function clampCoordinate(value: number): number {
  return Math.max(0, Math.min(POINTER_RANGE, Math.round(value)));
}

function clampDelta(value: number): number {
  return Math.max(-32768, Math.min(32767, Math.round(value)));
}

/**
 * The part of `status` a terminal window (ADR 0101) has anything to say about.
 *
 * Only a dropped session: ADR 0105 keeps the window open while it waits for
 * the session to come back, and the guest has to know why the shell stopped
 * answering. Every other status is about a picture this window never asked
 * for — `waiting` in particular is what it reports for the whole session, and
 * what it goes back to on return — so they all read as `live`, which the
 * overlay draws as nothing.
 */
export function terminalWindowStatus(status: ViewStatus): ViewStatus {
  return status === 'reconnecting' ? 'reconnecting' : 'live';
}

/**
 * Status overlay of the view window.
 *
 * `waiting` and `reconnecting` are inline and non-blocking — the last picture
 * stays visible underneath, because neither is a revoke. The terminal states
 * are modals, which is what the connection-health policy calls for: the only
 * way out of one is ending the session, which is what closing the window
 * already means.
 *
 * The two "no picture" states get their own text rather than reusing
 * `failed`: telling someone the connection was lost when the host simply has
 * no capture backend sends them to debug a network that is working fine.
 */
export function viewOverlay(status: ViewStatus, locale: Locale, onDismiss: () => void): TemplateResult {
  if (status === 'live') {
    return html``;
  }
  if (status === 'failed') {
    return terminalModal(
      t(locale, 'view.failed.title'),
      t(locale, 'view.failed.body'),
      t(locale, 'view.failed.dismiss'),
      onDismiss,
    );
  }
  if (
    status === 'no-capture' ||
    status === 'no-encoder' ||
    status === 'capture-denied' ||
    status === 'encoder-failed'
  ) {
    const body = {
      'no-capture': 'view.unavailable.noCapture',
      'no-encoder': 'view.unavailable.noEncoder',
      'capture-denied': 'view.unavailable.captureDenied',
      'encoder-failed': 'view.unavailable.encoderFailed',
    } as const;
    return terminalModal(
      t(locale, 'view.unavailable.title'),
      t(locale, body[status]),
      t(locale, 'view.unavailable.dismiss'),
      onDismiss,
    );
  }
  if (status === 'secure-desktop') {
    // Nothing at all, deliberately (ADR 0063). The host's capture is
    // throttled behind a secure desktop, so this status alternates with
    // `live` several times a second (`apps/desktop/src-tauri/src/view.rs`)
    // and any banner keyed off it flickers at the top of the picture rather
    // than informing anybody. The picture underneath is the secure desktop
    // itself, which says what the sentence used to.
    return html``;
  }
  const key = status === 'waiting' ? 'view.waiting' : 'view.reconnecting';
  return html`<p class="view-banner" role="status" aria-live="polite">${t(locale, key)}</p>`;
}

/**
 * The recording badge of §17, shown while the host says it is recording.
 *
 * Separate from the toolbar on purpose: the toolbar collapses and can be
 * dragged out of the way, and an indicator someone can put away is not an
 * indicator. This one only goes away when the recording does.
 */
export function recordingBadge(recording: boolean, locale: Locale): TemplateResult {
  if (!recording) {
    return html``;
  }
  return html`
    <p class="view-recording" role="status" aria-live="polite" data-testid="view-recording">
      <span class="view-recording-dot" aria-hidden="true"></span>
      ${t(locale, 'view.recording')}
    </p>
  `;
}

function terminalModal(
  title: string,
  body: string,
  dismiss: string,
  onDismiss: () => void,
): TemplateResult {
  return html`
    <div class="view-modal" role="alertdialog" aria-modal="true" aria-labelledby="view-error-title">
      <h2 id="view-error-title">${title}</h2>
      <p>${body}</p>
      <button type="button" autofocus @click=${onDismiss}>${dismiss}</button>
    </div>
  `;
}
