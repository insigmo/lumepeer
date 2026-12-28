import type { Guest, Picture } from '#guest-core';
import { beforeEach, describe, expect, it, vi } from 'vitest';

import type { MediaStats } from '../view-stats';
import { decodeViewChunk, WireCodec } from '../view-decoder';
import { MODIFIER_CTRL } from '../view-window';
import messages from './messages.json';
import { type SessionHooks, type Surroundings, WebSession } from './session';

/** A queue the way the guest core has them: a read waits for the next entry. */
class Queue<T> {
  #entries: (T | undefined)[] = [];
  #waiting: ((entry: T | undefined) => void) | null = null;

  push(entry: T | undefined): void {
    if (this.#waiting) {
      this.#waiting(entry);
      this.#waiting = null;
    } else {
      this.#entries.push(entry);
    }
  }

  next(): Promise<T | undefined> {
    return this.#entries.length > 0
      ? Promise.resolve(this.#entries.shift())
      : new Promise((resolve) => {
          this.#waiting = resolve;
        });
  }
}

const settled = () => new Promise((resolve) => setTimeout(resolve, 0));

let events: Queue<[string, Uint8Array<ArrayBuffer> | undefined]>;
let pictures: Queue<Picture[]>;
let guest: { [name in keyof Guest]: ReturnType<typeof vi.fn> };
let hooks: { [name in keyof SessionHooks]: ReturnType<typeof vi.fn> };
let around: { [name in keyof Omit<Surroundings, 'device' | 'relay'>]: ReturnType<typeof vi.fn> };
let session: WebSession;
let done: string[];

async function hear(said: unknown, bytes?: Uint8Array<ArrayBuffer>): Promise<void> {
  events.push([JSON.stringify(said), bytes]);
  await settled();
}

function sent(): unknown[] {
  return guest.send.mock.calls.map(([json]) => JSON.parse(json as string));
}

async function chunk(): Promise<ReturnType<typeof decodeViewChunk>> {
  const answer = await session.invoke('view_next_chunk', { args: { need_keyframe: false } });
  return decodeViewChunk(answer as ArrayBuffer);
}

beforeEach(async () => {
  events = new Queue();
  pictures = new Queue();
  done = [];
  const say = (name: string) =>
    vi.fn(async () => {
      done.push(name);
    });
  guest = {
    next_event: vi.fn(() => events.next()),
    next_pictures: vi.fn(() => pictures.next()),
    next_sound: vi.fn(() => new Promise(() => {})),
    send: say('send'),
    chat: say('chat'),
    clipboard: say('clipboard'),
    password: say('password'),
    offer_file: vi.fn(async () => guest.offer_file.mock.calls.length - 1),
    answer_file: say('answer_file'),
    cancel_file: say('cancel_file'),
    leave: say('leave'),
  };
  hooks = {
    reached: vi.fn(),
    granted: vi.fn(),
    passwordAsked: vi.fn(),
    passwordRefused: vi.fn(),
    ended: vi.fn(),
    filesChanged: vi.fn(),
    toggleFiles: vi.fn(),
    save: vi.fn(),
    sound: vi.fn(),
    mute: vi.fn(),
    cannotDecode: vi.fn(),
    textField: vi.fn(),
    named: vi.fn(),
  };
  around = {
    readClipboard: vi.fn(async () => 'copied here'),
    writeClipboard: vi.fn(async () => undefined),
    grabKeys: vi.fn(),
    now: vi.fn(() => 0),
  };
  session = new WebSession(guest as unknown as Guest, hooks as unknown as SessionHooks, {
    ...(around as unknown as Omit<Surroundings, 'device' | 'relay'>),
    device: { name: 'Chrome', os: 'windows' },
    relay: true,
  });
  await hear({ type: 'reached', minor: 28 });
  await hear({ type: 'granted', role: 'FullControl' });
});

describe('what the page sends', () => {
  it('is exactly what the guest core was tested to take', async () => {
    const ask = (command: string, args: Record<string, unknown> = {}) =>
      session.invoke(command, { args });
    await hear({
      type: 'message',
      message: { EncoderOptions: { available: ['Auto', 'H264Hardware'], chosen: 'Auto' } },
    });
    await ask('input_pointer_move', { x: 10, y: 20, modifiers: 1 });
    await ask('input_press', { logical: 97, scancode: 30, modifiers: 0, pressed: true });
    await ask('input_press', { logical: 97, scancode: 30, modifiers: 0, pressed: false });
    await ask('input_wheel', { dx: 0, dy: -120, modifiers: 0 });
    await ask('view_set_scale', { scale_percent: 50, fps: 60, sharp: true, max_kbps: null });
    await ask('view_set_scale', { scale_percent: 50, fps: 30, sharp: false, max_kbps: 1500 });
    await ask('view_set_size', { width: 1280, height: 720 });
    await ask('view_h265_failed');
    await ask('monitor_select', { monitor_id: 1 });
    await ask('host_display_set_mode', { mode_id: 2 });
    await ask('host_virtual_display_request', { width: 1280, height: 720, scale_percent: 100 });
    await ask('host_virtual_display_remove');
    await ask('sas_request');
    await ask('record_request');
    await ask('reboot_request', { mode: 'reboot' });
    pictures.push([[0]]);
    await ask('view_next_chunk', { need_keyframe: true });

    const unique = [...new Set(sent().map((message) => JSON.stringify(message)))].sort();
    expect(unique).toEqual(messages.sent.map((message) => JSON.stringify(message)).sort());
  });

  it('leaves out what an older host cannot read', async () => {
    await hear({ type: 'reached', minor: 9 });
    guest.send.mockClear();
    await session.invoke('view_set_scale', {
      args: { scale_percent: 50, fps: 30, sharp: false, max_kbps: 1500 },
    });
    await session.invoke('view_set_size', { args: { width: 1280, height: 720 } });
    await expect(session.invoke('host_virtual_display_remove')).rejects.toThrow();
    expect(sent().map((message) => Object.keys(message as object)[0])).toEqual([
      'StreamScaleRequest',
      'QualityAdjust',
    ]);
  });

  it('is no input from a guest that may only watch', async () => {
    await hear({ type: 'granted', role: 'ViewOnly' });
    guest.send.mockClear();
    await session.invoke('input_wheel', { args: { dx: 0, dy: 1, modifiers: 0 } });
    expect(sent()).toEqual([]);
  });

  it('is said again to a host that took this guest back', async () => {
    await session.invoke('view_set_scale', {
      args: { scale_percent: 50, fps: 30, sharp: false, max_kbps: null },
    });
    await session.invoke('view_set_size', { args: { width: 1280, height: 720 } });
    guest.send.mockClear();
    await hear({ type: 'granted', role: 'FullControl' });
    expect(sent()).toEqual([]);
    await hear({ type: 'reconnecting' });
    await hear({ type: 'granted', role: 'FullControl' });
    expect(sent().map((message) => Object.keys(message as object)[0])).toEqual([
      'StreamScaleRequest',
      'BitrateCeiling',
      'QualityAdjust',
      'StreamSizeRequest',
    ]);
    expect(hooks.granted).toHaveBeenCalledOnce();
  });
});

describe('what the host says', () => {
  it('reaches the commands that ask for it', async () => {
    for (const message of messages.received) {
      await hear({ type: 'message', message });
    }
    expect(await session.invoke('monitors_list')).toEqual([
      { id: 0, width: 1920, height: 1080, primary: true },
    ]);
    expect(await session.invoke('host_display_modes')).toEqual({
      modes: [],
      reason: 'platform_unsupported',
    });
    expect(await session.invoke('host_virtual_display')).toEqual({
      state: 'unavailable',
      reason: 'not_granted',
    });
    expect(await session.invoke('view_host_os')).toBe('linux');
    expect(hooks.textField).toHaveBeenCalledExactlyOnceWith(true);
    const answer = await chunk();
    expect(answer).toMatchObject({
      status: 'secure-desktop',
      codec: WireCodec.Av1,
      recording: true,
      input: true,
    });
  });

  it('keeps the virtual display it was told of', async () => {
    await hear({
      type: 'message',
      message: { VirtualDisplayStatus: { Ready: { monitor_id: 3, width: 1280, height: 720 } } },
    });
    expect(await session.invoke('host_virtual_display')).toEqual({
      state: 'ready',
      monitor_id: 3,
      width: 1280,
      height: 720,
    });
  });

  it('gives the cursor once, and then only its header', async () => {
    const cursor = { type: 'cursor', width: 1, height: 1, hotspot_x: 2, hotspot_y: 3 };
    await hear(cursor, new Uint8Array([1, 2, 3, 4]));
    const first = (await session.invoke('view_cursor', { args: { since_seq: 0 } })) as ArrayBuffer;
    expect([...new Uint8Array(first)]).toEqual([1, 0, 0, 0, 1, 0, 1, 0, 2, 0, 3, 0, 1, 2, 3, 4]);
    const again = (await session.invoke('view_cursor', { args: { since_seq: 1 } })) as ArrayBuffer;
    expect(again.byteLength).toBe(12);
  });

  it('is a chat both sides can read', async () => {
    await hear({ type: 'chat', text: 'hello' });
    await session.invoke('chat_send', { args: { text: 'hi' } });
    expect(await session.invoke('chat_transcript')).toMatchObject([
      { outgoing: false, text: 'hello' },
      { outgoing: true, text: 'hi' },
    ]);
  });
});

describe('the picture', () => {
  const frame = (kind: 1 | 2, timestamp: number, ...data: number[]): Picture => [
    kind,
    timestamp,
    new Uint8Array(data),
  ];

  // The first answer only says how things stand.
  beforeEach(async () => {
    expect(await chunk()).toMatchObject({ status: 'waiting', frames: [] });
  });

  it('arrives as the view reads it', async () => {
    pictures.push([frame(1, 5, 9, 9, 9), frame(2, 6, 8)]);
    const first = await chunk();
    expect(first.status).toBe('live');
    expect(first.desync).toBe(false);
    expect(first.frames.map(({ keyframe, timestampUs, data }) => [keyframe, timestampUs, ...data]))
      .toEqual([
        [true, 5, 9, 9, 9],
        [false, 6, 8],
      ]);
    const stats = (await session.invoke('view_media_stats')) as MediaStats;
    expect(stats).toMatchObject({ frames: 2, keyframes: 1, frame_bytes_max: 3, relay: true });
  });

  it('forgets what came before a new stream', async () => {
    pictures.push([frame(2, 5, 1), [0], frame(1, 6, 2)]);
    const answer = await chunk();
    expect(answer.desync).toBe(true);
    expect(answer.frames.map(({ timestampUs }) => timestampUs)).toEqual([6]);
  });

  it('says that the link is gone at once, and loses no frame over it', async () => {
    const waiting = chunk();
    await hear({ type: 'reconnecting' });
    expect(await waiting).toMatchObject({ status: 'reconnecting', input: false, frames: [] });
    pictures.push([frame(1, 7, 1)]);
    expect((await chunk()).frames).toHaveLength(1);
    expect(guest.next_pictures).toHaveBeenCalledTimes(1);
  });

  it('ends with the session', async () => {
    const over = expect(chunk()).rejects.toThrow();
    await hear({ type: 'ended', reason: 'revoked' });
    await over;
    await expect(session.invoke('monitors_list')).rejects.toThrow();
    expect(hooks.ended).toHaveBeenCalledExactlyOnceWith('revoked');
  });
});

describe('the clipboard', () => {
  const paste = () =>
    session.invoke('input_press', {
      args: { logical: 118, scancode: 47, modifiers: MODIFIER_CTRL, pressed: true },
    });

  it('goes to the host before the keys that paste it', async () => {
    done.length = 0;
    const pressed = paste();
    const released = session.invoke('input_press', {
      args: { logical: 118, scancode: 47, modifiers: MODIFIER_CTRL, pressed: false },
    });
    await Promise.all([pressed, released]);
    expect(done).toEqual(['clipboard', 'send', 'send']);
    expect(sent().slice(-2)).toMatchObject([
      { InputEvent: { detail: 'Press' } },
      { InputEvent: { detail: 'Release' } },
    ]);
    await paste();
    expect(guest.clipboard).toHaveBeenCalledOnce();
  });

  it('is not asked for again after a no', async () => {
    around.readClipboard.mockRejectedValue(new Error('denied'));
    await paste();
    await paste();
    expect(around.readClipboard).toHaveBeenCalledOnce();
    expect(sent().filter((message) => 'InputEvent' in (message as object))).toHaveLength(2);
  });

  it('stays here when the host does not take it', async () => {
    await hear({
      type: 'message',
      message: { SessionGrants: { clipboard_write: false, file_transfer: false } },
    });
    await paste();
    expect(around.readClipboard).not.toHaveBeenCalled();
    expect(session.filesTaken).toBe(false);
  });

  it('waits for a gesture where the browser wants one', async () => {
    around.writeClipboard.mockRejectedValueOnce(new Error('no gesture'));
    await hear({ type: 'clipboard', text: 'from the host' });
    expect(await session.invoke('clipboard_pull')).toBeNull();
    await session.gesture();
    expect(around.writeClipboard).toHaveBeenLastCalledWith('from the host');
    expect(await session.invoke('clipboard_pull')).toBe('from the host');
    expect(await session.invoke('clipboard_pull')).toBeNull();
  });
});

describe('files', () => {
  const states = () => session.files().transfers.map(({ name, state }) => [name, state]);

  it('that the host offers are saved under the name they were offered by', async () => {
    await hear({ type: 'file_offered', name: 'a.txt', size: 4 });
    expect(session.files().offers).toMatchObject([{ name: 'a.txt', size: 4 }]);
    await session.invoke('file_accept', { args: { accept: true } });
    expect(session.files().offers).toEqual([]);
    await hear({ type: 'file_progress', id: 0, incoming: true, moved: 2 });
    expect(session.files().transfers).toMatchObject([{ name: 'a.txt', moved: 2, incoming: true }]);
    const kept = guest.answer_file.mock.calls[0]![0] as (file: Blob) => void;
    const file = new Blob(['abcd']);
    kept(file);
    expect(hooks.save).toHaveBeenCalledWith('a.txt', file);
    await hear({ type: 'file_ended', id: 0, incoming: true, completed: true });
    expect(session.files().transfers).toMatchObject([{ state: 'completed', moved: 4 }]);
  });

  it('that are declined leave nothing behind', async () => {
    await hear({ type: 'file_offered', name: 'a.txt', size: 4 });
    await session.invoke('file_accept', { args: { accept: false } });
    expect(guest.answer_file).toHaveBeenCalledWith(undefined);
    expect(session.files()).toEqual({ offers: [], transfers: [] });
  });

  it('are sent no more at once than a host takes', async () => {
    void session.sendFiles(['1', '2', '3', '4'].map((name) => new File([name], name)));
    await settled();
    expect(guest.offer_file).toHaveBeenCalledTimes(3);
    await hear({ type: 'file_ended', id: 1, incoming: false, completed: true });
    expect(guest.offer_file).toHaveBeenCalledTimes(4);
    await hear({ type: 'file_ended', id: 0, incoming: false, completed: false });
    expect(states()).toEqual([
      ['4', 'running'],
      ['3', 'running'],
      ['2', 'completed'],
      ['1', 'failed'],
    ]);
  });

  it('can be stopped, also while they still wait for their turn', async () => {
    void session.sendFiles(['1', '2', '3', '4'].map((name) => new File([name], name)));
    await settled();
    await session.invoke('file_abort', { args: { transfer_id: 3 } });
    expect(guest.cancel_file).not.toHaveBeenCalled();
    await session.invoke('file_abort', { args: { transfer_id: 0 } });
    await settled();
    expect(guest.cancel_file).toHaveBeenCalledExactlyOnceWith(0, false);
    expect(guest.offer_file).toHaveBeenCalledTimes(3);
  });
});

it('says no to what a page does not offer', async () => {
  await expect(session.invoke('terminal_open')).rejects.toThrow();
  await expect(session.invoke('view_next_frame')).rejects.toThrow();
  expect(hooks.cannotDecode).toHaveBeenCalledOnce();
});
