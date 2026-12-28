// The view window as a whole while it shows a phone (ADR 0214): what
// `view.ts` wires together, over a host that is answered for here.
import { afterEach, beforeEach, expect, it, vi } from 'vitest';

import viewMarkup from '../view.html?raw';
import { t } from './i18n';
import { logicalOfButton, VIEW_FLAG_INPUT, VIEW_RESPONSE_HEADER_BYTES } from './view-window';

const { setFullscreen } = vi.hoisted(() => ({ setFullscreen: vi.fn(async () => undefined) }));
/** Behind `@tauri-apps/api/core`, which two calls at once import side by side. */
const invoke = vi.fn<(command: string, params?: unknown) => Promise<unknown>>();
vi.mock('@tauri-apps/api/window', () => ({
  getCurrentWindow: () => ({ setFullscreen, close: vi.fn(), onCloseRequested: vi.fn() }),
}));

/** The host: what it runs, what it shows, and what it lets this guest do. */
let host: { os: string | null; width: number; height: number; input: boolean; status: number };
/** `ViewStatus::code`. */
const LIVE = 1;
const RECONNECTING = 2;
const SECURE_DESKTOP = 6;
/** What `view_window_fit` answers: whether the window is done with that shape. */
let settled: boolean;
let shown = 0;

function frame(): ArrayBuffer {
  const { width, height, input, status } = host;
  shown += 1;
  const answer = new ArrayBuffer(VIEW_RESPONSE_HEADER_BYTES + width * height * 4);
  const header = new DataView(answer);
  header.setUint8(0, status);
  header.setUint8(1, input ? VIEW_FLAG_INPUT : 0);
  header.setUint32(2, width, true);
  header.setUint32(6, height, true);
  header.setBigUint64(10, BigInt(shown), true);
  return answer;
}

/** Opens the window where the main pointer is a finger, or a mouse. */
async function open(coarse: boolean, width = 1280, height = 720): Promise<void> {
  Object.defineProperty(window, 'innerWidth', { value: width, configurable: true });
  Object.defineProperty(window, 'innerHeight', { value: height, configurable: true });
  Object.defineProperty(navigator, 'maxTouchPoints', { value: coarse ? 5 : 0, configurable: true });
  vi.stubGlobal('matchMedia', (query: string) => ({
    matches: coarse && query.includes('coarse'),
    addEventListener: () => undefined,
  }));
  vi.resetModules();
  await import('./view');
}

const button = (name: string) => document.querySelector(`[data-testid="toolbar-${name}"]`);
const asked = (command: string) =>
  invoke.mock.calls.filter(([name]) => name === command).map(([, params]) => params);

beforeEach(() => {
  host = { os: 'android', width: 9, height: 20, input: true, status: LIVE };
  settled = true;
  localStorage.clear();
  document.body.innerHTML = /<body>([\s\S]*)<script/.exec(viewMarkup)?.[1] ?? '';
  invoke.mockReset();
  setFullscreen.mockClear();
  invoke.mockImplementation(async (command) => {
    switch (command) {
      case 'view_host_os':
        return host.os;
      case 'view_next_frame':
        return frame();
      case 'view_window_fit':
        return settled;
      case 'view_cursor':
        // An answer would redraw the toolbar four times a second, and hide a
        // button that waits for somebody else's redraw.
        throw new Error('no cursor');
      case 'monitors_list':
      case 'chat_transcript':
        return [];
      case 'file_transfers':
        return { offers: [], transfers: [] };
      default:
        return null;
    }
  });
  vi.stubGlobal('__TAURI_INTERNALS__', { invoke });
  vi.stubGlobal('ImageData', class {});
  vi.spyOn(HTMLCanvasElement.prototype, 'getContext').mockReturnValue({
    putImageData: () => undefined,
    clearRect: () => undefined,
  } as unknown as null);
});

afterEach(async () => {
  // The session ends, and with it everything this window was still doing.
  invoke.mockRejectedValue(new Error('the session is over'));
  await new Promise((resolve) => setTimeout(resolve, 50));
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
});

it('takes the buttons of a phone away with the control, and gives them back with it', async () => {
  await open(false);
  await vi.waitFor(() => expect(button('phone-back')).not.toBeNull());
  host.input = false;
  await vi.waitFor(() => expect(button('phone-back')).toBeNull());
  expect(button('phone-home')).toBeNull();
  expect(button('phone-recents')).toBeNull();
  host.input = true;
  await vi.waitFor(() => expect(button('phone-back')).not.toBeNull());
});

it('has no such buttons for a computer, whose window stays as it is', async () => {
  host.os = 'windows';
  await open(false);
  await vi.waitFor(() => expect(asked('view_host_os')).toHaveLength(1));
  await vi.waitFor(() => expect(asked('view_next_frame').length).toBeGreaterThan(5));
  expect(button('phone-back')).toBeNull();
  expect(asked('view_window_fit')).toEqual([]);
  expect(setFullscreen).not.toHaveBeenCalled();
});

it('has the window made for the picture, and again when the phone is turned', async () => {
  await open(false);
  const fit = (width: number, height: number) => ({ args: { peer: '', width, height } });
  await vi.waitFor(() => expect(asked('view_window_fit')).toEqual([fit(9, 20)]));
  // The same picture in the window's own pixels is no reason to ask again:
  // the window would follow the picture and the picture the window.
  Object.assign(host, { width: 18, height: 41 });
  const before = asked('view_next_frame').length;
  await vi.waitFor(() => expect(asked('view_next_frame').length).toBeGreaterThan(before + 5));
  expect(asked('view_window_fit')).toHaveLength(1);
  Object.assign(host, { width: 20, height: 9 });
  await vi.waitFor(() => expect(asked('view_window_fit').at(-1)).toEqual(fit(20, 9)));
  expect(asked('view_window_fit')).toHaveLength(2);
  // A computer's window is not taken into full screen for it.
  expect(setFullscreen).not.toHaveBeenCalled();
});

it('asks again once a window that fills the screen changes its size', async () => {
  settled = false;
  await open(false);
  await vi.waitFor(() => expect(asked('view_window_fit')).toHaveLength(1));
  settled = true;
  window.dispatchEvent(new Event('resize'));
  await vi.waitFor(() => expect(asked('view_window_fit')).toHaveLength(2));
});

it('is full screen on a phone that shows a phone, with a finger that points', async () => {
  await open(true, 412, 915);
  await vi.waitFor(() => expect(setFullscreen).toHaveBeenCalledWith(true));
  await vi.waitFor(() => expect(button('phone-back')).not.toBeNull());
  const surface = document.querySelector<HTMLElement>('#view')!;
  const canvas = document.querySelector<HTMLElement>('#screen')!;
  const box = { left: 0, top: 0, width: 400, height: 900, right: 400, bottom: 900 };
  canvas.getBoundingClientRect = () => box as DOMRect;
  for (const type of ['pointerdown', 'pointerup']) {
    const event = new MouseEvent(type, { bubbles: true, clientX: 100, clientY: 225 });
    Object.defineProperties(event, {
      pointerId: { value: 1 },
      pointerType: { value: 'touch' },
      timeStamp: { value: 1000 },
    });
    surface.dispatchEvent(event);
  }
  const quarter = Math.round(65535 / 4);
  await vi.waitFor(() =>
    expect(asked('input_pointer_move').at(-1)).toMatchObject({
      args: { x: quarter, y: quarter },
    }),
  );
  await vi.waitFor(() =>
    expect(asked('input_press')).toMatchObject([
      { args: { logical: logicalOfButton(0), pressed: true } },
      { args: { logical: logicalOfButton(0), pressed: false } },
    ]),
  );
});

it('says why a phone does not obey, until it does', async () => {
  const note = () => document.querySelector<HTMLElement>('#watch-only')!;
  host.input = false;
  await open(false);
  await vi.waitFor(() => expect(note().hidden).toBe(false));
  expect(note().textContent).toBe(t('en', 'view.watchOnly.phone'));
  host.input = true;
  await vi.waitFor(() => expect(note().hidden).toBe(true));
  // The service was switched off on the phone in the middle of a session.
  host.input = false;
  await vi.waitFor(() => expect(note().hidden).toBe(false));
});

it('says it for a while, and again to whoever presses all the same', async () => {
  const note = () => document.querySelector<HTMLElement>('#watch-only')!;
  host.input = false;
  await open(false);
  await vi.waitFor(() => expect(note().hidden).toBe(false));
  const later = vi.spyOn(globalThis, 'setTimeout');
  const press = () =>
    document.querySelector('#screen')!.dispatchEvent(new MouseEvent('pointerdown', { bubbles: true }));
  press();
  const over = later.mock.calls.find(([, ms]) => ms === 10_000)?.[0] as () => void;
  over();
  expect(note().hidden).toBe(true);
  press();
  expect(note().hidden).toBe(false);
});

it('says over a computer where on it control is allowed', async () => {
  const note = () => document.querySelector<HTMLElement>('#watch-only')!;
  Object.assign(host, { os: 'windows', input: false });
  await open(true, 412, 915);
  await vi.waitFor(() => expect(note().hidden).toBe(false));
  expect(note().textContent).toContain('Unattended access → Access level → full control');
  host.input = true;
  await vi.waitFor(() => expect(note().hidden).toBe(true));
});

it('does not take a lost link for a computer that only shows itself', async () => {
  Object.assign(host, { os: 'windows', input: true });
  await open(false);
  await vi.waitFor(() => expect(asked('view_host_os')).toHaveLength(1));
  Object.assign(host, { status: RECONNECTING, input: false });
  const before = asked('view_next_frame').length;
  await vi.waitFor(() => expect(asked('view_next_frame').length).toBeGreaterThan(before + 5));
  expect(document.querySelector<HTMLElement>('#watch-only')!.hidden).toBe(true);
});

it('says that there is no picture once there was none for a while', async () => {
  const overlay = () => document.querySelector('#overlay')!.textContent;
  const later = vi.spyOn(globalThis, 'setTimeout');
  host.status = SECURE_DESKTOP;
  await open(false);
  const waits = () => later.mock.calls.filter(([, ms]) => ms === 3000);
  await vi.waitFor(() => expect(waits()).toHaveLength(1));
  expect(overlay()).not.toContain(t('en', 'view.noPicture'));
  (waits()[0]![0] as () => void)();
  expect(overlay()).toContain(t('en', 'view.noPicture'));
  host.status = LIVE;
  await vi.waitFor(() => expect(overlay()).not.toContain(t('en', 'view.noPicture')));
});
