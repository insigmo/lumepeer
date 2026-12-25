// The phone's own screen for a computer (ADR 0212): what the page asks the host
// and what it says of the answer.
import { render } from 'lit-html';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

import { t } from '../i18n';
import { Share, type Sharing } from './share';

let state: Sharing;
let asked: [string, unknown][];
let page: HTMLElement;
let share: Share;
let refuse: boolean;

const invoke = async (command: string, args?: Record<string, unknown>): Promise<unknown> => {
  asked.push([command, args]);
  if (command === 'share_state') {
    return structuredClone(state);
  }
  if (command === 'share') {
    if (refuse) {
      throw new Error('no keystore');
    }
    state.shown = true;
    return true;
  }
  if (command === 'share_stop') {
    state = { shown: false, touch: true, code: null, guest: null };
  }
  return null;
};
const copy = vi.fn(async () => undefined);

const find = (id: string): HTMLElement | null =>
  page.querySelector<HTMLElement>(`[data-testid="share-${id}"]`);

async function tap(id: string): Promise<void> {
  const button = find(id);
  if (!button) {
    throw new Error(`no ${id}`);
  }
  button.click();
  await vi.advanceTimersByTimeAsync(0);
}

beforeEach(() => {
  vi.useFakeTimers();
  state = { shown: false, touch: true, code: null, guest: null };
  asked = [];
  refuse = false;
  copy.mockClear();
  page = document.createElement('div');
  share = new Share(
    {
      invoke: invoke as <T>(command: string, args?: Record<string, unknown>) => Promise<T>,
      copy,
      draw: () => render(share.on ? share.panel() : share.offer(), page),
    },
    'en',
  );
  render(share.offer(), page);
});

afterEach(() => {
  vi.useRealTimers();
});

describe('showing this phone', () => {
  it('begins at a press, and hands over the invite when there is one', async () => {
    await tap('start');
    expect(share.on).toBe(true);
    expect(page.textContent).toContain(t('en', 'share.preparing'));
    state.code = 'lumepeer1:CODE';
    await vi.advanceTimersByTimeAsync(700);
    await tap('send');
    expect(asked).toContainEqual(['send_link', { link: 'lumepeer1:CODE' }]);
    await tap('copy');
    expect(copy).toHaveBeenCalledWith('lumepeer1:CODE');
    expect(find('copy')?.textContent).toContain(t('en', 'share.copied'));
  });

  it('says so when it could not begin', async () => {
    refuse = true;
    await tap('start');
    expect(share.on).toBe(false);
    expect(page.querySelector('[role="alert"]')?.textContent).toBe(t('en', 'share.failed'));
  });

  it('gives the notification a text for everything it says', async () => {
    await tap('start');
    const texts = asked.find(([command]) => command === 'share')?.[1] as {
      texts: Record<string, string>;
    };
    // The names `ScreenService.kt` asks for.
    expect(Object.keys(texts.texts).sort()).toEqual(
      ['allow', 'asked', 'deny', 'shown', 'somebody', 'stop', 'view', 'watched'].sort(),
    );
  });

  it('stops looking once it is over', async () => {
    await tap('start');
    await tap('stop');
    expect(share.on).toBe(false);
    asked = [];
    await vi.advanceTimersByTimeAsync(5000);
    expect(asked).toEqual([]);
  });
});

describe('who comes', () => {
  const guest = { label: 'a1b2', name: 'Desk', waiting: true, control: false };

  it.each([
    ['allow', 'control'],
    ['view', 'view'],
    ['deny', 'no'],
  ])('is answered with %s', async (button, answer) => {
    await tap('start');
    state.guest = guest;
    await vi.advanceTimersByTimeAsync(700);
    expect(find('asked')?.textContent).toContain('Desk');
    await tap(button);
    expect(asked).toContainEqual(['share_answer', { label: 'a1b2', answer }]);
  });

  it('is named while it is here, and can be sent away', async () => {
    await tap('start');
    state.guest = { ...guest, name: '', waiting: false, control: true };
    await vi.advanceTimersByTimeAsync(700);
    expect(find('guest')?.textContent).toContain(
      t('en', 'share.controlling', t('en', 'share.somebody')),
    );
    expect(find('send')).toBeNull();
    await tap('disconnect');
    expect(asked).toContainEqual(['share_answer', { label: 'a1b2', answer: 'no' }]);
  });
});

it('leads to the settings while the guest could only look', async () => {
  await tap('start');
  expect(find('no-touch')).toBeNull();
  state.touch = false;
  await vi.advanceTimersByTimeAsync(700);
  await tap('touch');
  expect(asked).toContainEqual(['touch_settings', { restricted: false }]);
  await tap('app');
  expect(asked).toContainEqual(['touch_settings', { restricted: true }]);
});
