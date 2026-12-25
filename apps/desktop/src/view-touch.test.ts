// Fingers on the remote picture (ADR 0196), driven with synthetic pointer
// events: what each gesture puts on the wire, and what stays local.
import { afterEach, beforeEach, describe, expect, it, vi, type Mock } from 'vitest';

import {
  HOLD_MS,
  hostKindOf,
  onMobileData,
  panToShow,
  pinchZoom,
  TAP_MAX_MS,
  TouchInput,
  TouchModePick,
  trackpadGain,
  type TouchHost,
  type TouchMode,
} from './view-touch';
import {
  defaultLayout,
  keepPictureSize,
  logicalOfButton,
  MAX_SCALE,
  pictureBox,
  ViewInput,
  type Box,
} from './view-window';

const LEFT = logicalOfButton(0);
const RIGHT = logicalOfButton(2);
/** A picture of 1000x500 CSS pixels at the window's corner. */
const PICTURE: Box = { left: 0, top: 0, width: 1000, height: 500 };

let surface: HTMLElement;
let sent: string[];
let moves: { x: number; y: number }[];
let wheels: { dx: number; dy: number }[];
let host: TouchHost & {
  touchMode: TouchMode;
  isLive: boolean;
  larger: boolean;
  held: number;
  panBy: Mock<TouchHost['panBy']>;
  zoomAbout: Mock<TouchHost['zoomAbout']>;
  clicked: Mock<TouchHost['clicked']>;
  cursorMoved: Mock<TouchHost['cursorMoved']>;
};
let touch: TouchInput;
let detach: () => void;
let now: number;
let picture: Box;

const sink = {
  pointerMove(x: number, y: number): void {
    moves.push({ x, y });
    sent.push('move');
  },
  press(logical: number, _scancode: number, modifiers: number, pressed: boolean): void {
    const button = logical === LEFT ? 'left' : logical === RIGHT ? 'right' : String(logical);
    sent.push(`${button}${pressed ? '+' : '-'}${modifiers ? `:${modifiers}` : ''}`);
  },
  wheel(dx: number, dy: number): void {
    wheels.push({ dx, dy });
    sent.push('wheel');
  },
};

function fire(type: string, id: number, x: number, y: number, pointerType = 'touch'): Event {
  const event = new MouseEvent(type, { bubbles: true, cancelable: true, clientX: x, clientY: y });
  Object.defineProperties(event, {
    pointerId: { value: id },
    pointerType: { value: pointerType },
    timeStamp: { value: now },
  });
  surface.dispatchEvent(event);
  return event;
}

/** Lets `ms` pass, for the timers and for the events' own clock alike. */
function wait(ms: number): void {
  now += ms;
  vi.advanceTimersByTime(ms);
}

/** The buttons only: every action is preceded by a move, asserted once below. */
const buttons = (): string[] => sent.filter((entry) => /^(left|right)/.test(entry));

beforeEach(() => {
  vi.useFakeTimers();
  now = 1000;
  picture = PICTURE;
  sent = [];
  moves = [];
  wheels = [];
  surface = document.createElement('div');
  document.body.appendChild(surface);
  host = {
    touchMode: 'trackpad',
    isLive: true,
    larger: false,
    held: 0,
    mode: () => host.touchMode,
    owns: (target) => target === surface,
    live: () => host.isLive,
    picture: () => picture,
    viewport: () => PICTURE,
    overflows: () => host.larger,
    modifiers: () => host.held,
    panBy: vi.fn(),
    zoomAbout: vi.fn(),
    clicked: vi.fn(),
    cursorMoved: vi.fn(),
  };
  touch = new TouchInput(surface, sink, host);
  detach = touch.attach();
});

afterEach(() => {
  detach();
  surface.remove();
  vi.useRealTimers();
});

describe('trackpad mode', () => {
  it('clicks at the cursor on a tap, wherever the finger was', () => {
    fire('pointerdown', 1, 900, 40);
    wait(80);
    fire('pointerup', 1, 902, 41);
    expect(sent).toEqual(['move', 'left+', 'left-']);
    // The middle of the picture, where the cursor starts, and not the finger.
    expect(moves).toEqual([{ x: 32768, y: 32768 }]);
    expect(host.clicked).toHaveBeenCalledTimes(1);
  });

  it('sends two taps as two whole clicks, which is what a double click is', () => {
    for (let count = 0; count < 2; count += 1) {
      fire('pointerdown', 1, 100, 100);
      wait(60);
      fire('pointerup', 1, 100, 100);
      wait(60);
    }
    expect(buttons()).toEqual(['left+', 'left-', 'left+', 'left-']);
  });

  it('moves the cursor by as much as a slow finger moved, and presses nothing', () => {
    fire('pointerdown', 1, 100, 100);
    wait(100);
    // Slow enough that the acceleration stays at its floor of one.
    now += 1_000_000;
    fire('pointermove', 1, 200, 150);
    expect(buttons()).toEqual([]);
    const at = moves.at(-1);
    // From (500, 250) to (600, 300) of a 1000x500 picture.
    expect(at?.x).toBeCloseTo(0.6 * 65535, -2);
    expect(at?.y).toBeCloseTo(0.6 * 65535, -2);
    expect(host.cursorMoved).toHaveBeenLastCalledWith({
      x: expect.closeTo(600, 0) as number,
      y: expect.closeTo(300, 0) as number,
    });
  });

  it('keeps the cursor inside the picture', () => {
    fire('pointerdown', 1, 0, 0);
    now += 1;
    fire('pointermove', 1, 5000, 5000);
    expect(moves.at(-1)).toEqual({ x: 65535, y: 65535 });
  });

  it('right-clicks on a two-finger tap, once', () => {
    fire('pointerdown', 1, 100, 100);
    wait(20);
    fire('pointerdown', 2, 160, 100);
    wait(60);
    fire('pointerup', 1, 100, 100);
    wait(10);
    fire('pointerup', 2, 160, 100);
    expect(buttons()).toEqual(['right+', 'right-']);
  });

  it('holds the button for a finger that rests first, until it lifts', () => {
    fire('pointerdown', 1, 100, 100);
    wait(HOLD_MS);
    expect(buttons()).toEqual(['left+']);
    now += 16;
    fire('pointermove', 1, 180, 100);
    // A palm put down in the middle does not drop what is being dragged.
    fire('pointerdown', 2, 700, 400);
    fire('pointerup', 2, 700, 400);
    expect(buttons()).toEqual(['left+']);
    fire('pointerup', 1, 180, 100);
    expect(buttons()).toEqual(['left+', 'left-']);
  });

  it('does nothing for a finger that rested past a tap and lifted before the hold', () => {
    fire('pointerdown', 1, 100, 100);
    wait(TAP_MAX_MS + 50);
    fire('pointerup', 1, 100, 100);
    expect(sent).toEqual([]);
  });

  it('scrolls with two fingers, the page following them', () => {
    fire('pointerdown', 1, 100, 100);
    fire('pointerdown', 2, 160, 100);
    for (const y of [120, 140, 160]) {
      now += 16;
      fire('pointermove', 1, 100, y);
      fire('pointermove', 2, 160, y);
    }
    const total = wheels.reduce((sum, wheel) => sum + wheel.dy, 0);
    // Fingers down is a page pulled down, which is a wheel turned up.
    expect(total).toBeGreaterThan(0);
    expect(buttons()).toEqual([]);
    expect(host.zoomAbout).not.toHaveBeenCalled();
  });

  it('zooms the picture here for a pinch, and tells the host nothing', () => {
    fire('pointerdown', 1, 400, 200);
    fire('pointerdown', 2, 500, 200);
    for (const step of [20, 40, 60]) {
      now += 16;
      fire('pointermove', 1, 400 - step, 200);
      fire('pointermove', 2, 500 + step, 200);
    }
    expect(host.zoomAbout).toHaveBeenCalled();
    const grown = host.zoomAbout.mock.calls.reduce(
      (product, [factor]) => product * factor,
      1,
    );
    expect(grown).toBeGreaterThan(1.2);
    expect(sent).toEqual([]);
  });

  it('stays a scroll when the fingers later spread', () => {
    fire('pointerdown', 1, 100, 100);
    fire('pointerdown', 2, 160, 100);
    fire('pointermove', 1, 100, 140);
    fire('pointermove', 2, 160, 140);
    fire('pointermove', 2, 400, 140);
    expect(host.zoomAbout).not.toHaveBeenCalled();
  });

  it('starts nothing from the finger left behind by a two-finger gesture', () => {
    fire('pointerdown', 1, 100, 100);
    fire('pointerdown', 2, 160, 100);
    fire('pointermove', 1, 100, 160);
    fire('pointermove', 2, 160, 160);
    fire('pointerup', 2, 160, 160);
    sent.length = 0;
    wait(HOLD_MS * 2);
    fire('pointermove', 1, 300, 300);
    fire('pointerup', 1, 300, 300);
    expect(sent).toEqual([]);
  });

  it('pans a zoomed picture so the cursor stays in sight', () => {
    host.larger = true;
    fire('pointerdown', 1, 100, 100);
    now += 1;
    fire('pointermove', 1, 600, 100);
    expect(host.panBy).toHaveBeenCalled();
    expect(host.panBy.mock.lastCall?.[0]).toBeLessThan(0);
  });
});

describe('direct mode', () => {
  beforeEach(() => {
    host.touchMode = 'direct';
  });

  it('clicks where the finger is', () => {
    fire('pointerdown', 1, 250, 125);
    wait(60);
    fire('pointerup', 1, 250, 125);
    expect(buttons()).toEqual(['left+', 'left-']);
    expect(moves.at(-1)).toEqual({ x: 16384, y: 16384 });
  });

  it('clicks nothing beside the picture', () => {
    fire('pointerdown', 1, 250, 900);
    wait(60);
    fire('pointerup', 1, 250, 900);
    expect(sent).toEqual([]);
  });

  it('drags from where the finger rested to where it lifts', () => {
    fire('pointerdown', 1, 100, 50);
    wait(HOLD_MS);
    fire('pointermove', 1, 500, 250);
    fire('pointerup', 1, 500, 250);
    expect(moves[0]).toEqual({ x: 6554, y: 6554 });
    expect(moves.at(-1)).toEqual({ x: 32768, y: 32768 });
    expect(buttons()).toEqual(['left+', 'left-']);
  });

  it('scrolls what is under one swiping finger, or pans a zoomed picture', () => {
    fire('pointerdown', 1, 250, 125);
    fire('pointermove', 1, 250, 105);
    expect(wheels.at(-1)?.dy).toBeLessThan(0);
    expect(moves[0]).toEqual({ x: 16384, y: 16384 });
    fire('pointerup', 1, 250, 105);
    wheels.length = 0;
    host.larger = true;
    fire('pointerdown', 1, 250, 125);
    fire('pointermove', 1, 250, 105);
    expect(wheels).toEqual([]);
    expect(host.panBy).toHaveBeenLastCalledWith(0, -20);
  });
});

describe('what never reaches the host', () => {
  it('sends nothing while the input grant is withdrawn, and still pinches', () => {
    host.isLive = false;
    fire('pointerdown', 1, 100, 100);
    wait(60);
    fire('pointerup', 1, 100, 100);
    fire('pointerdown', 1, 100, 100);
    wait(HOLD_MS);
    fire('pointermove', 1, 300, 100);
    fire('pointerup', 1, 300, 100);
    fire('pointerdown', 1, 400, 200);
    fire('pointerdown', 2, 500, 200);
    fire('pointermove', 2, 560, 200);
    fire('pointermove', 2, 600, 200);
    expect(sent).toEqual([]);
    expect(host.zoomAbout).toHaveBeenCalled();
  });

  it('leaves a mouse, and a finger on the toolbar, alone', () => {
    fire('pointerdown', 1, 100, 100, 'mouse');
    fire('pointerup', 1, 100, 100, 'mouse');
    host.owns = () => false;
    const event = fire('pointerdown', 2, 100, 100);
    fire('pointerup', 2, 100, 100);
    expect(event.defaultPrevented).toBe(false);
    expect(sent).toEqual([]);
  });

  it('is not sent a second time by the mouse path', () => {
    const mouse = { pointerMove: vi.fn(), press: vi.fn(), wheel: vi.fn() };
    const input = new ViewInput(surface, mouse, document, () => PICTURE);
    input.setEnabled(true);
    fire('pointerdown', 1, 100, 100);
    fire('pointermove', 1, 140, 100);
    fire('pointerup', 1, 140, 100);
    expect(mouse.press).not.toHaveBeenCalled();
    expect(mouse.pointerMove).not.toHaveBeenCalled();
    fire('pointerdown', 2, 100, 100, 'mouse');
    expect(mouse.press).toHaveBeenCalledTimes(1);
    input.setEnabled(false);
  });
});

it('lets go of a held button when the system takes the touch away', () => {
  fire('pointerdown', 1, 100, 100);
  wait(HOLD_MS);
  fire('pointercancel', 1, 100, 100);
  expect(buttons()).toEqual(['left+', 'left-']);
});

it('carries the held modifiers with a click', () => {
  host.held = 2;
  fire('pointerdown', 1, 100, 100);
  wait(60);
  fire('pointerup', 1, 100, 100);
  expect(buttons()).toEqual(['left+:2', 'left-:2']);
});

it('points at the same place of the host after its screen was turned', () => {
  host.touchMode = 'direct';
  const window: Box = { left: 0, top: 0, width: 400, height: 900 };
  const tap = (x: number, y: number): void => {
    fire('pointerdown', 1, x, y);
    wait(60);
    fire('pointerup', 1, x, y);
  };
  for (const frame of [
    { width: 862, height: 1920 },
    { width: 1920, height: 862 },
  ]) {
    picture = pictureBox(defaultLayout(), frame, window, 3);
    moves = [];
    tap(picture.left + picture.width * 0.25, picture.top + picture.height * 0.75);
    // `clientX` is whole here, so the place is only as exact as one pixel.
    expect((moves.at(-1)?.x ?? 0) / 65535).toBeCloseTo(0.25, 1);
    expect((moves.at(-1)?.y ?? 0) / 65535).toBeCloseTo(0.75, 1);
  }
  // Above the picture that now lies across: the upright one was there.
  sent = [];
  tap(200, 40);
  expect(sent).toEqual([]);
});

describe('the layout', () => {
  const frame = { width: 1920, height: 1080 };
  const phone: Box = { left: 0, top: 0, width: 390, height: 800 };

  it('keeps what is under the fingers there through a pinch', () => {
    const focus = { x: 300, y: 420 };
    const before = pictureBox(defaultLayout(), frame, phone, 3);
    const zoomed = pinchZoom(defaultLayout(), 4, focus, frame, phone, 3);
    const after = pictureBox(zoomed, frame, phone, 3);
    expect(zoomed.mode).toBe('scaled');
    expect((focus.x - after.left) / after.width).toBeCloseTo(
      (focus.x - before.left) / before.width,
      5,
    );
  });

  it('returns to the fitted picture when pinched back, and stops at the largest zoom', () => {
    const zoomed = pinchZoom(defaultLayout(), 3, { x: 195, y: 400 }, frame, phone, 3);
    const back = pinchZoom(zoomed, 0.1, { x: 195, y: 400 }, frame, phone, 3);
    expect(back).toMatchObject({ mode: 'fit', offsetX: 0, offsetY: 0 });
    const most = pinchZoom(zoomed, 1000, { x: 195, y: 400 }, frame, phone, 3);
    expect(most.scale).toBe(MAX_SCALE);
  });

  it('keeps a zoomed picture as large when the host sends a larger frame', () => {
    const layout = { ...defaultLayout(), mode: 'scaled' as const, scale: 1.5 };
    const next = keepPictureSize(layout, { width: 960, height: 540 }, frame);
    expect(pictureBox(next, frame, phone, 3).width).toBeCloseTo(
      pictureBox(layout, { width: 960, height: 540 }, phone, 3).width,
      5,
    );
    // A fitted picture follows the window and needs none of this.
    expect(keepPictureSize(defaultLayout(), { width: 960, height: 540 }, frame)).toEqual(
      defaultLayout(),
    );
  });

  it('keeps the zoom when the host is turned', () => {
    const layout = { ...defaultLayout(), mode: 'scaled' as const, scale: 1.5 };
    const upright = { width: 862, height: 1920 };
    expect(keepPictureSize(layout, upright, { width: 1920, height: 862 }).scale).toBe(1.5);
  });

  it('pans only for a point near the edge', () => {
    expect(panToShow({ x: 195, y: 400 }, phone)).toEqual({ dx: 0, dy: 0 });
    expect(panToShow({ x: 390, y: 400 }, phone).dx).toBeLessThan(0);
    expect(panToShow({ x: 195, y: 0 }, phone).dy).toBeGreaterThan(0);
  });
});

describe('the defaults', () => {
  it('is a trackpad on a phone and direct beside a mouse, until picked otherwise', () => {
    localStorage.clear();
    expect(new TouchModePick(localStorage, true).mode).toBe('trackpad');
    expect(new TouchModePick(localStorage, false).mode).toBe('direct');
    const pick = new TouchModePick(localStorage, true);
    pick.learned('computer');
    pick.toggle();
    expect(new TouchModePick(localStorage, true).mode).toBe('direct');
    localStorage.clear();
  });

  it('is direct for a host that is a phone, whatever was picked for computers', () => {
    localStorage.clear();
    const phone = (): TouchModePick => {
      const pick = new TouchModePick(localStorage, true);
      pick.learned('phone');
      return pick;
    };
    expect(phone().mode).toBe('direct');
    phone().toggle();
    expect(phone().mode).toBe('trackpad');
    // Neither pick is the other's: the computers' is still the default one.
    const computer = new TouchModePick(localStorage, true);
    computer.learned('computer');
    expect(computer.mode).toBe('trackpad');
    computer.toggle();
    expect(computer.mode).toBe('direct');
    expect(phone().mode).toBe('trackpad');
    localStorage.clear();
  });

  it('keeps a pick made before the host said what it is for what it turns out to be', () => {
    localStorage.clear();
    const early = new TouchModePick(localStorage, false);
    early.toggle();
    early.learned('phone');
    expect(early.mode).toBe('trackpad');
    const phone = new TouchModePick(localStorage, false);
    phone.learned('phone');
    expect(phone.mode).toBe('trackpad');
    expect(new TouchModePick(localStorage, false).mode).toBe('direct');
    localStorage.clear();
  });

  it('knows a phone by the system it names', () => {
    expect(['android', 'ios'].map(hostKindOf)).toEqual(['phone', 'phone']);
    expect(['windows', 'macos', 'linux', null].map(hostKindOf)).toEqual([
      'computer',
      'computer',
      'computer',
      'computer',
    ]);
  });

  it('takes only the connection’s own word for being metered', () => {
    expect(onMobileData(undefined)).toBe(false);
    expect(onMobileData({ type: 'wifi' })).toBe(false);
    expect(onMobileData({ type: 'cellular' })).toBe(true);
    expect(onMobileData({ saveData: true })).toBe(true);
  });

  it('accelerates a fast finger, within bounds', () => {
    expect(trackpadGain(0)).toBe(1);
    expect(trackpadGain(0.75)).toBeGreaterThan(1);
    expect(trackpadGain(100)).toBe(3);
  });
});
