import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

import {
  RESIZE_SETTLE_MS,
  STATUS_POLL_MS,
  WindowFit,
  displaySizeFor,
  type VirtualDisplayStatus,
  type WindowSize,
} from './virtual-display';

const READY: VirtualDisplayStatus = { state: 'ready', monitor_id: 1, width: 1280, height: 720 };

/** A host that answers `status`, and a window of `size`. */
function harness(first: VirtualDisplayStatus | null = { state: 'offered' }) {
  const host = {
    status: first,
    size: { width: 1280, height: 720, scalePercent: 100 } as WindowSize,
    screens: 0,
  };
  const commands = {
    hostVirtualDisplay: vi.fn(() => Promise.resolve(host.status)),
    hostVirtualDisplayRequest: vi.fn(() => {
      host.status = { state: 'starting' };
      return Promise.resolve();
    }),
    hostVirtualDisplayRemove: vi.fn(() => Promise.resolve()),
  };
  const fit = new WindowFit(
    'peer',
    commands,
    () => host.size,
    (screensChanged) => {
      host.screens += screensChanged ? 1 : 0;
    },
  );
  return { host, commands, fit };
}

const poll = (): Promise<unknown> => vi.advanceTimersByTimeAsync(STATUS_POLL_MS);

describe('the size asked for', () => {
  it('is the window in its own device pixels, within what a host may be asked for', () => {
    expect(displaySizeFor({ width: 1000.4, height: 700 }, 1.5)).toEqual({
      width: 1500,
      height: 1050,
      scalePercent: 150,
    });
    expect(displaySizeFor({ width: 200, height: 100 }, 0)).toEqual({
      width: 480,
      height: 480,
      scalePercent: 100,
    });
    const huge = displaySizeFor({ width: 7680, height: 4320 }, 1);
    expect(huge.width * huge.height).toBeLessThanOrEqual(5120 * 2880);
    expect(huge.width / huge.height).toBeCloseTo(16 / 9, 2);
  });
});

describe('a host screen that follows the window', () => {
  beforeEach(() => {
    vi.useFakeTimers();
  });
  afterEach(() => {
    vi.useRealTimers();
  });

  it('is asked for once, watched until it is there, and resized when the window settles', async () => {
    const { host, commands, fit } = harness();
    await fit.refresh();
    fit.set(true);
    expect(commands.hostVirtualDisplayRequest).toHaveBeenCalledWith('peer', host.size);
    await poll();
    expect(fit.status).toEqual({ state: 'starting' });
    host.status = READY;
    await poll();
    expect(fit.status).toEqual(READY);
    expect(host.screens).toBe(1);

    // A drag is one request, and only for a size that is not the one there.
    fit.resized();
    host.size = { ...host.size, width: 900 };
    await vi.advanceTimersByTimeAsync(RESIZE_SETTLE_MS / 2);
    fit.resized();
    await vi.advanceTimersByTimeAsync(RESIZE_SETTLE_MS - 1);
    expect(commands.hostVirtualDisplayRequest).toHaveBeenCalledTimes(1);
    await vi.advanceTimersByTimeAsync(1);
    expect(commands.hostVirtualDisplayRequest).toHaveBeenCalledTimes(2);
    fit.resized();
    await vi.advanceTimersByTimeAsync(RESIZE_SETTLE_MS);
    expect(commands.hostVirtualDisplayRequest).toHaveBeenCalledTimes(2);
  });

  it('goes when it is switched off, and stays off when the window changes', async () => {
    const { host, commands, fit } = harness(READY);
    await fit.refresh();
    expect(fit.on).toBe(true);
    fit.set(false);
    expect(commands.hostVirtualDisplayRemove).toHaveBeenCalledWith('peer');
    await poll();
    host.status = { state: 'offered' };
    await poll();
    expect(fit.status).toEqual({ state: 'offered' });
    expect(fit.on).toBe(false);
    expect(host.screens).toBe(2);
    fit.resized();
    await vi.advanceTimersByTimeAsync(RESIZE_SETTLE_MS);
    expect(commands.hostVirtualDisplayRequest).not.toHaveBeenCalled();
  });

  it('switches itself off when the host refuses, and never polls a host that is done', async () => {
    const { host, commands, fit } = harness();
    await fit.refresh();
    fit.set(true);
    host.status = { state: 'unavailable', reason: 'refused' };
    await poll();
    expect(fit.on).toBe(false);
    const looks = commands.hostVirtualDisplay.mock.calls.length;
    await vi.advanceTimersByTimeAsync(STATUS_POLL_MS * 4);
    expect(commands.hostVirtualDisplay).toHaveBeenCalledTimes(looks);
    expect(host.screens).toBe(0);
  });

  it('does not take the answer to an earlier switch-off for a refusal', async () => {
    const { host, fit } = harness(READY);
    await fit.refresh();
    fit.set(false);
    fit.set(true);
    host.status = { state: 'offered' };
    await poll();
    expect(fit.on).toBe(true);
    host.status = READY;
    await poll();
    expect(fit.on).toBe(true);
    expect(fit.status).toEqual(READY);
  });
});
