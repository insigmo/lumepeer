import { describe, expect, it, vi } from 'vitest';

import { deviceOf } from './device';
import { type Bridge, connect, readEvent, readPictures, type Wanted } from './guest';

const bytes = (...values: number[]) => new Uint8Array(values).buffer;

function bridge(answers: Record<string, unknown> = {}) {
  let hear: (wanted: Wanted) => void = () => {};
  const invoke = vi.fn(async (command: string, _args?: Record<string, unknown>) => answers[command]);
  return {
    invoke,
    ask: (wanted: Wanted) => hear(wanted),
    bridge: {
      invoke: invoke as unknown as Bridge['invoke'],
      channel: (next) => {
        hear = next;
        return 'channel';
      },
    } satisfies Bridge,
  };
}

describe('what Rust answers', () => {
  it('is read as the pictures it wrote', () => {
    // The bytes of `a_picture_is_its_kind_its_time_its_length_and_itself`.
    expect(readPictures(bytes(0, 1, 2, 1, 0, 0, 0, 0, 0, 0, 2, 0, 0, 0, 7, 8))).toEqual([
      [0],
      [1, 258, new Uint8Array([7, 8])],
    ]);
  });

  it('is read as an event, with and without bytes beside it', () => {
    expect(readEvent(bytes(2, 0, 0, 0, 0x7b, 0x7d))).toEqual(['{}', undefined]);
    expect(readEvent(bytes(2, 0, 0, 0, 0x7b, 0x7d, 9))).toEqual(['{}', new Uint8Array([9])]);
  });

  it('is the end of the session when it is empty', async () => {
    const { bridge: here } = bridge({
      next_event: bytes(),
      next_pictures: bytes(),
      next_sound: bytes(),
    });
    const guest = await connect(here, 'code', []);
    expect(await guest.next_event()).toBeUndefined();
    expect(await guest.next_pictures()).toBeUndefined();
    expect(await guest.next_sound()).toBeUndefined();
  });

  it('keeps a lost packet of sound apart from the end', async () => {
    const { bridge: here } = bridge({ next_sound: bytes(5, 0, 0, 0, 0, 0, 0, 0) });
    const guest = await connect(here, 'code', []);
    expect(await guest.next_sound()).toEqual([5, new Uint8Array()]);
  });
});

describe('what is said to the host', () => {
  it('goes in its order, and together once it piles up', async () => {
    const through: (() => void)[] = [];
    const said: unknown[] = [];
    const invoke = (command: string, args?: Record<string, unknown>) => {
      if (command === 'connect') {
        return Promise.resolve();
      }
      said.push([command, structuredClone(args)]);
      return new Promise<void>((resolve) => through.push(resolve));
    };
    const guest = await connect(
      { invoke: invoke as Bridge['invoke'], channel: () => 'channel' },
      'code',
      [],
    );
    const all = [
      guest.send('press'),
      guest.send('move'),
      guest.send('release'),
      guest.clipboard('copied'),
      guest.send('paste'),
    ];
    const rest = [
      ['send', { messages: ['press', 'move', 'release'] }],
      ['clipboard', { content: 'copied' }],
      ['send', { messages: ['paste'] }],
    ];
    for (let step = 1; step <= rest.length; step += 1) {
      await vi.waitFor(() => expect(said).toEqual(rest.slice(0, step)));
      through[step - 1]?.();
    }
    await Promise.all(all);
  });

  it('goes on after something the host never got', async () => {
    const invoke = vi.fn(async (command: string) => {
      if (command === 'chat') {
        throw new Error('the session is over');
      }
    });
    const guest = await connect(
      { invoke: invoke as unknown as Bridge['invoke'], channel: () => 'channel' },
      'code',
      [],
    );
    await expect(guest.chat('hello')).rejects.toThrow();
    await guest.send('move');
    expect(invoke).toHaveBeenLastCalledWith('send', { messages: ['move'] });
  });
});

describe('a file on its way to the host', () => {
  async function part(file: File, wanted: Wanted): Promise<unknown> {
    const { bridge: here, invoke, ask } = bridge({ offer_file: 3 });
    const guest = await connect(here, 'code', []);
    expect(await guest.offer_file(file)).toBe(3);
    ask(wanted);
    await vi.waitFor(() => expect(invoke).toHaveBeenLastCalledWith('file_part', expect.anything()));
    return invoke.mock.lastCall?.[1];
  }

  it('is handed over in the parts Rust asks for', async () => {
    const file = new File(['0123456789'], 'note.txt');
    expect(await part(file, { ticket: 7, offset: 4, max: 3 })).toEqual({
      ticket: 7,
      part: btoa('456'),
    });
  });

  it('ends with an empty part, not with an unreadable one', async () => {
    const file = new File(['0123456789'], 'note.txt');
    expect(await part(file, { ticket: 8, offset: 10, max: 3 })).toEqual({ ticket: 8, part: '' });
  });
});

describe('the device a host sees', () => {
  it.each([
    ['Mozilla/5.0 (Linux; Android 14; Pixel 7 Build/UQ1A.240205.002; wv) AppleWebKit', 'Pixel 7'],
    ['Mozilla/5.0 (Linux; Android 10; K) AppleWebKit', 'Android'],
  ])('is the phone by its model where there is one', (agent, name) => {
    expect(deviceOf(agent)).toEqual({ name, os: 'android' });
  });

  it('is an iPad even where it calls itself a Mac', () => {
    expect(deviceOf('Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit')).toEqual({
      name: 'iPad',
      os: 'ios',
    });
  });
});
