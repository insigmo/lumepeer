// The host's virtual display, fitted to this window (ADR 0197): a screen the
// host makes for this guest alone, as large as the window that looks at it,
// while the host's own monitors stay as they are.

/** What `host_virtual_display` hands back; `null` from a host too old to say. */
export type VirtualDisplayStatus =
  | { state: 'offered' }
  | { state: 'starting' }
  | { state: 'ready'; monitor_id: number; width: number; height: number }
  | { state: 'unavailable'; reason: VirtualDisplayUnavailableReason };

export type VirtualDisplayUnavailableReason =
  | 'not_granted'
  | 'platform_unsupported'
  | 'in_use'
  | 'refused';

/** A window's picture area in its own device pixels, and its scale. */
export interface WindowSize {
  width: number;
  height: number;
  scalePercent: number;
}

/** How the fit talks to Tauri; injectable for tests. */
export interface VirtualDisplayCommands {
  hostVirtualDisplay(peer: string): Promise<VirtualDisplayStatus | null>;
  hostVirtualDisplayRequest(peer: string, size: WindowSize): Promise<void>;
  hostVirtualDisplayRemove(peer: string): Promise<void>;
}

export const tauriVirtualDisplayCommands: VirtualDisplayCommands = {
  async hostVirtualDisplay(peer) {
    const { invoke } = await import('@tauri-apps/api/core');
    return (await invoke('host_virtual_display', { peer })) as VirtualDisplayStatus | null;
  },
  async hostVirtualDisplayRequest(peer, size) {
    const { invoke } = await import('@tauri-apps/api/core');
    return invoke('host_virtual_display_request', {
      args: { peer, width: size.width, height: size.height, scale_percent: size.scalePercent },
    });
  },
  async hostVirtualDisplayRemove(peer) {
    const { invoke } = await import('@tauri-apps/api/core');
    return invoke('host_virtual_display_remove', { args: { peer } });
  },
};

// `VIRTUAL_DISPLAY_MIN_PX`, `VIRTUAL_DISPLAY_MAX_SCALE_PERCENT` and
// `MAX_STREAM_PIXELS` of `crates/core/src/constants.rs`, restated because they
// cannot be imported across the IPC boundary.
const MIN_PX = 480;
const MAX_SCALE_PERCENT = 400;
const MAX_PIXELS = 5120 * 2880;

/** How long the window has to keep its size before the host's screen follows. */
export const RESIZE_SETTLE_MS = 1000;
/** Pause between two looks at a display the host is making. */
export const STATUS_POLL_MS = 500;

/**
 * The display to ask for in a window with this picture area: the window's own
 * pixels, held to what a host may be asked for.
 */
export function displaySizeFor(
  viewport: { width: number; height: number },
  devicePixelRatio: number,
): WindowSize {
  const ratio = devicePixelRatio > 0 ? devicePixelRatio : 1;
  const width = Math.max(MIN_PX, Math.floor(viewport.width * ratio));
  const height = Math.max(MIN_PX, Math.floor(viewport.height * ratio));
  // Shrunk as a whole, so a window larger than any host may be asked for
  // still gets a screen of its own shape.
  const shrink = Math.min(1, Math.sqrt(MAX_PIXELS / (width * height)));
  return {
    width: Math.floor(width * shrink),
    height: Math.floor(height * shrink),
    scalePercent: Math.min(MAX_SCALE_PERCENT, Math.max(100, Math.round(ratio * 100))),
  };
}

/**
 * Keeps the host's virtual display as large as this window while the switch
 * is on, and knows how it stands.
 */
export class WindowFit {
  /** As the host last said; `undefined` until it has been asked. */
  status: VirtualDisplayStatus | null | undefined;
  /** Whether the switch is on. */
  on = false;

  private sent: WindowSize | null = null;
  /** The display as last seen ready, while there is one. */
  private shown: string | null = null;
  private resizeTimer: ReturnType<typeof setTimeout> | undefined;
  private pollTimer: ReturnType<typeof setTimeout> | undefined;
  private stopped = false;

  constructor(
    private readonly peer: string,
    private readonly commands: VirtualDisplayCommands,
    private readonly windowSize: () => WindowSize,
    /** `screensChanged` is set when the display came, changed or went. */
    private readonly changed: (screensChanged: boolean) => void,
  ) {}

  set(on: boolean): void {
    clearTimeout(this.resizeTimer);
    if (on) {
      this.on = true;
      this.request();
      return;
    }
    this.on = false;
    this.sent = null;
    this.changed(false);
    void this.commands.hostVirtualDisplayRemove(this.peer).then(
      () => this.poll(),
      () => this.refresh(),
    );
  }

  /** The window has another size: the display follows once it settles. */
  resized(): void {
    if (!this.on) {
      return;
    }
    clearTimeout(this.resizeTimer);
    this.resizeTimer = setTimeout(() => {
      const size = this.windowSize();
      if (this.on && (size.width !== this.sent?.width || size.height !== this.sent.height)) {
        this.request();
      }
    }, RESIZE_SETTLE_MS);
  }

  /** Asks how the display stands, and keeps asking while it is being made. */
  async refresh(): Promise<void> {
    clearTimeout(this.pollTimer);
    const before = this.status;
    try {
      this.status = await this.commands.hostVirtualDisplay(this.peer);
    } catch {
      // The session is over, or between two connections.
      return;
    }
    if (this.stopped) {
      return;
    }
    const state = this.status?.state;
    if (before === undefined && (state === 'starting' || state === 'ready')) {
      // A window opened on a session that has its display already.
      this.on = true;
    }
    // The answer to an earlier switch-off can still arrive after the switch
    // went on again, so a display that is only on offer is believed twice.
    const gone = state === 'offered' && before?.state === 'offered';
    if (gone || state === 'unavailable' || this.status === null) {
      this.on = false;
      this.sent = null;
    }
    if (
      state === 'starting' ||
      (state === 'ready' && !this.on) ||
      (state === 'offered' && this.on)
    ) {
      this.poll();
    }
    // A display being resized is still the one shown before.
    const shown =
      this.status?.state === 'ready'
        ? JSON.stringify(this.status)
        : state === 'starting'
          ? this.shown
          : null;
    const screensChanged = shown !== this.shown;
    this.shown = shown;
    this.changed(screensChanged);
  }

  stop(): void {
    this.stopped = true;
    clearTimeout(this.resizeTimer);
    clearTimeout(this.pollTimer);
  }

  private request(): void {
    this.sent = this.windowSize();
    this.status = { state: 'starting' };
    this.changed(false);
    void this.commands.hostVirtualDisplayRequest(this.peer, this.sent).then(
      () => this.poll(),
      () => {
        this.on = false;
        this.sent = null;
        return this.refresh();
      },
    );
  }

  private poll(): void {
    clearTimeout(this.pollTimer);
    if (!this.stopped) {
      this.pollTimer = setTimeout(() => void this.refresh(), STATUS_POLL_MS);
    }
  }
}
