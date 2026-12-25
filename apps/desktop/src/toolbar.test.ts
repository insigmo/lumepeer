// apps/desktop/src/toolbar.test.ts
//
// The floating session toolbar (§11) in jsdom: collapse/expand, popover
// toggling, the monitor picker, the quality preset and the host-screen
// picker. Every command is a spy, so the state machine is tested without
// Tauri — the same shape `chat.test.ts` uses.
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

import { t } from './i18n';
import {
  fpsFor,
  hostResolutionKey,
  hostResolutionsFrom,
  mountToolbar,
  renderToolbar,
  scalePercentFor,
  ToolbarState,
  type MonitorDto,
  type ToolbarCommands,
  type ToolbarControls,
  type ToolbarHooks,
} from './toolbar';

import { DISPLAY_MODES, type DisplayMode } from './view-window';

vi.mock('@tauri-apps/api/core', () => ({ invoke: vi.fn() }));

let container: HTMLElement;

beforeEach(() => {
  container = document.createElement('div');
  document.body.appendChild(container);
});

afterEach(() => {
  container.remove();
});

const MONITORS: MonitorDto[] = [
  { id: 0, width: 1920, height: 1080, primary: true },
  { id: 1, width: 2560, height: 1440, primary: false },
];

function fakeCommands(): ToolbarCommands & {
  micToggle: ReturnType<typeof vi.fn>;
  viewAudioMute: ReturnType<typeof vi.fn>;
  sasRequest: ReturnType<typeof vi.fn>;
  recordRequest: ReturnType<typeof vi.fn>;
  monitorsList: ReturnType<typeof vi.fn>;
  monitorSelect: ReturnType<typeof vi.fn>;
  clipboardPull: ReturnType<typeof vi.fn>;
  viewSetScale: ReturnType<typeof vi.fn>;
  viewSetSize: ReturnType<typeof vi.fn>;
  hostDisplayModes: ReturnType<typeof vi.fn>;
  hostDisplaySetMode: ReturnType<typeof vi.fn>;
  hostVirtualDisplay: ReturnType<typeof vi.fn>;
} {
  const commands = {
    micToggle: vi.fn().mockResolvedValue(undefined),
    viewAudioMute: vi.fn().mockResolvedValue(undefined),
    clipboardPull: vi.fn().mockResolvedValue(null),
    sasRequest: vi.fn().mockResolvedValue(undefined),
    recordRequest: vi.fn().mockResolvedValue(undefined),
    rebootRequest: vi.fn().mockResolvedValue(undefined),
    monitorsList: vi.fn().mockResolvedValue(MONITORS),
    monitorSelect: vi.fn().mockResolvedValue(undefined),
    viewSetScale: vi.fn().mockResolvedValue(undefined),
    viewSetSize: vi.fn().mockResolvedValue(undefined),
    hostDisplayModes: vi.fn().mockResolvedValue({ modes: [], reason: null }),
    hostDisplaySetMode: vi.fn().mockResolvedValue(undefined),
    hostVirtualDisplay: vi.fn().mockResolvedValue({ state: 'offered' }),
    hostVirtualDisplayRequest: vi.fn().mockResolvedValue(undefined),
    hostVirtualDisplayRemove: vi.fn().mockResolvedValue(undefined),
  };
  return commands;
}

/**
 * The window state the toolbar reads but does not own: chat visibility, the
 * display mode and full screen. Held here so a test can assert on what the
 * toolbar asked for rather than on what it decided.
 */
type FakeHooks = ToolbarHooks & {
  mode: DisplayMode;
  isFullscreen: boolean;
  hasCursorChannel: boolean;
  drawsLocalCursor: boolean;
  controls: ToolbarControls | null;
};

function fakeHooks(overrides: Partial<ToolbarHooks> = {}): FakeHooks {
  const hooks: FakeHooks = {
    mode: 'fit',
    isFullscreen: false,
    hasCursorChannel: true,
    drawsLocalCursor: true,
    controls: null,
    toggleChat: () => true,
    chatVisible: () => true,
    chatUnread: () => false,
    hostAudio: () => false,
    openFiles: () => {},
    filesPending: () => false,
    toggleTerminal: () => false,
    terminalVisible: () => false,
    displayMode: () => hooks.mode,
    setDisplayMode: (mode) => {
      hooks.mode = mode;
    },
    zoomPercent: () => 100,
    zoomBy: () => {},
    fullscreen: () => hooks.isFullscreen,
    toggleFullscreen: () => {
      hooks.isFullscreen = !hooks.isFullscreen;
    },
    cursorChannel: () => hooks.hasCursorChannel,
    localCursor: () => hooks.drawsLocalCursor,
    toggleLocalCursor: () => {
      hooks.drawsLocalCursor = !hooks.drawsLocalCursor;
    },
    touchMode: () => null,
    toggleTouchMode: () => {},
    keysVisible: () => false,
    toggleKeys: () => {},
    typing: () => false,
    toggleKeyboard: () => {},
    phone: () => null,
    windowSize: () => ({ width: 1280, height: 720, scalePercent: 100 }),
    openingQuality: () => 'quality',
    qualityChanged: () => {},
    bind: (controls) => {
      hooks.controls = controls;
    },
    ...overrides,
  };
  return hooks;
}

function draw(
  state: Parameters<typeof renderToolbar>[1],
  commands: ToolbarCommands = fakeCommands(),
  hooks: ToolbarHooks = fakeHooks(),
): void {
  renderToolbar(container, state, 'en', hooks, {
    toggleCollapsed: () => {
      state.collapsed = !state.collapsed;
      draw(state, commands, hooks);
    },
    openPopover: (which) => {
      state.openPopover = which;
      draw(state, commands, hooks);
    },
    setDisplayMode: (mode) => {
      hooks.setDisplayMode(mode);
      draw(state, commands, hooks);
    },
    toggleFullscreen: () => {
      hooks.toggleFullscreen();
      draw(state, commands, hooks);
    },
    toggleLocalCursor: () => {
      hooks.toggleLocalCursor();
      draw(state, commands, hooks);
    },
    toggleMic: () => {},
    toggleSound: () => {},
    sendCad: () => {},
    askToRecord: () => {},
    askToPower: () => {},
    pickMonitor: () => {},
    pickQuality: (preset) => {
      state.quality = preset;
      draw(state, commands, hooks);
    },
    pickHostResolution: (key) => {
      state.hostResolution = key;
      draw(state, commands, hooks);
    },
    fitHostScreen: () => {},
    zoomBy: () => {},
    beginDrag: () => {},
    nudge: () => {},
  });
}

/** A real state, with only the fields a render test cares about moved. */
function stateWith(overrides: Partial<ToolbarState> = {}): ToolbarState {
  return Object.assign(new ToolbarState(), overrides);
}

/** Every action stubbed out, for a render-only test that presses nothing. */
function noopActions(): Parameters<typeof renderToolbar>[4] {
  return {
    toggleCollapsed: () => {},
    openPopover: () => {},
    setDisplayMode: () => {},
    toggleFullscreen: () => {},
    toggleLocalCursor: () => {},
    toggleMic: () => {},
    toggleSound: () => {},
    sendCad: () => {},
    askToRecord: () => {},
    askToPower: () => {},
    pickMonitor: () => {},
    pickQuality: () => {},
    pickHostResolution: () => {},
    fitHostScreen: () => {},
    zoomBy: () => {},
    beginDrag: () => {},
    nudge: () => {},
  };
}

describe('the floating session toolbar', () => {
  it('expanded shows every control: handle, settings, monitors, chat, mic, record, CAD, collapse', () => {
    const state = stateWith();
    draw(state);
    for (const id of [
      'toolbar-handle',
      'toolbar-settings',
      'toolbar-monitors',
      'toolbar-chat',
      'toolbar-mic',
      'toolbar-record',
      'toolbar-cad',
      'toolbar-collapse',
    ]) {
      expect(container.querySelector(`[data-testid="${id}"]`)).not.toBeNull();
    }
  });

  it('offers a record request that asks the host and then stops asking again', async () => {
    // §17: the guest may ask, and asking is all it can do. The button reports
    // that the question went out — never that a recording started, which only
    // the host's own indicator (the badge over the picture) can say.
    const commands = fakeCommands();
    const stop = mountToolbar(
      container,
      'en',
      'host-ab12',
      commands,
      fakeHooks({ chatVisible: () => false }),
    );
    try {
      const button = container.querySelector<HTMLButtonElement>('[data-testid="toolbar-record"]');
      expect(button).not.toBeNull();
      expect(button?.disabled).toBe(false);
      button?.click();

      await vi.waitFor(() => expect(commands.recordRequest).toHaveBeenCalledWith('host-ab12'));
      const asked = container.querySelector<HTMLButtonElement>('[data-testid="toolbar-record"]');
      expect(asked?.disabled).toBe(true);
      expect(asked?.getAttribute('aria-label')).toBe(t('en', 'toolbar.record.asked'));
      // Nothing here claims a recording is running: that is the host's to say.
      expect(container.querySelector('[data-testid="view-recording"]')).toBeNull();
    } finally {
      stop();
    }
  });

  it('offers the button again when the request could not be sent', async () => {
    const commands = fakeCommands();
    commands.recordRequest.mockRejectedValueOnce(new Error('no view'));
    const stop = mountToolbar(
      container,
      'en',
      'host-ab12',
      commands,
      fakeHooks({ chatVisible: () => false }),
    );
    try {
      container.querySelector<HTMLButtonElement>('[data-testid="toolbar-record"]')?.click();
      await vi.waitFor(() =>
        expect(
          container.querySelector<HTMLButtonElement>('[data-testid="toolbar-record"]')?.disabled,
        ).toBe(false),
      );
    } finally {
      stop();
    }
  });

  it('offers full screen, and says which way the press goes', () => {
    const hooks = fakeHooks();
    const state = stateWith();
    draw(state, fakeCommands(), hooks);

    const button = (): HTMLButtonElement | null =>
      container.querySelector<HTMLButtonElement>('[data-testid="toolbar-fullscreen"]');
    expect(button()?.getAttribute('aria-pressed')).toBe('false');
    expect(button()?.getAttribute('aria-label')).toBe(t('en', 'toolbar.fullscreen'));

    button()?.click();
    expect(hooks.isFullscreen).toBe(true);
    // The label follows the state, so the way back out is named rather than
    // guessed at — full screen hides the window chrome that would say it.
    expect(button()?.getAttribute('aria-pressed')).toBe('true');
    expect(button()?.getAttribute('aria-label')).toBe(t('en', 'toolbar.fullscreen.exit'));
  });

  it('offers every display mode and asks the window rather than deciding', () => {
    const hooks = fakeHooks();
    const state = stateWith({ openPopover: 'settings' });
    draw(state, fakeCommands(), hooks);

    const select = container.querySelector<HTMLSelectElement>(
      '[data-testid="toolbar-display-mode"]',
    );
    expect(select).not.toBeNull();
    expect(Array.from(select?.options ?? []).map((option) => option.value)).toEqual([
      ...DISPLAY_MODES,
    ]);
    expect(select?.value).toBe('fit');

    if (select) {
      select.value = 'actual';
      select.dispatchEvent(new Event('change'));
    }
    expect(hooks.mode).toBe('actual');
  });

  it('offers the local-cursor switch only where the host sends a cursor', () => {
    const hooks = fakeHooks();
    const state = stateWith({ openPopover: 'settings' });
    draw(state, fakeCommands(), hooks);

    const toggle = (): HTMLInputElement | null =>
      container.querySelector<HTMLInputElement>('[data-testid="toolbar-local-cursor"]');
    expect(toggle()?.checked).toBe(true);
    toggle()?.click();
    expect(hooks.drawsLocalCursor).toBe(false);
    expect(toggle()?.checked).toBe(false);
  });

  it('says the pointer is inside the picture when the host cannot separate it', () => {
    // §11: on such a host there is nothing to switch, and offering a switch
    // that would draw a second cursor is worse than offering none.
    const hooks = fakeHooks();
    hooks.hasCursorChannel = false;
    const state = stateWith({ openPopover: 'settings' });
    draw(state, fakeCommands(), hooks);
    expect(container.querySelector('[data-testid="toolbar-local-cursor"]')).toBeNull();
    expect(
      container.querySelector('[data-testid="toolbar-cursor-embedded"]')?.textContent?.trim(),
    ).toBe(t('en', 'toolbar.settings.cursorEmbedded'));
  });

  it('leaves the hotkey list to the settings window (ADR 0174)', () => {
    const state = stateWith({ openPopover: 'settings' });
    draw(state);
    expect(container.querySelector('[data-testid="toolbar-hotkeys"]')).toBeNull();
  });

  it('hands the window controls it can drive the toolbar with', () => {
    const hooks = fakeHooks();
    const commands = fakeCommands();
    const stop = mountToolbar(container, 'en', 'host-ab12', commands, hooks);
    try {
      expect(hooks.controls).not.toBeNull();
      expect(container.querySelector('[data-testid="toolbar-collapse"]')).not.toBeNull();
      // The `toggle-toolbar` hotkey goes through exactly this.
      hooks.controls?.toggleCollapsed();
      expect(container.querySelector('[data-testid="toolbar-expand"]')).not.toBeNull();
      expect(container.querySelector('[data-testid="toolbar-collapse"]')).toBeNull();
    } finally {
      stop();
    }
  });

  it('collapsed hides every control but the handle and the expand button', () => {
    const state = stateWith({ collapsed: true });
    // Chat closed and read: the one case the collapsed pill carries nothing
    // else (the chat's own exception is the test below).
    draw(state, fakeCommands(), fakeHooks({ chatVisible: () => false }));
    expect(container.querySelector('[data-testid="toolbar-expand"]')).not.toBeNull();
    for (const id of [
      'toolbar-settings',
      'toolbar-fullscreen',
      'toolbar-monitors',
      'toolbar-chat',
      'toolbar-mic',
      'toolbar-record',
      'toolbar-cad',
    ]) {
      expect(container.querySelector(`[data-testid="${id}"]`)).toBeNull();
    }
    // The drag handle stays: the collapsed pill is still draggable.
    expect(container.querySelector('[data-testid="toolbar-handle"]')).not.toBeNull();
  });

  it('marks the chat button while a message is unread, and only while the panel is closed', () => {
    const state = stateWith();
    let visible = false;
    let unread = true;
    const hooks = fakeHooks({ chatVisible: () => visible, chatUnread: () => unread });

    draw(state, fakeCommands(), hooks);
    const button = (): HTMLButtonElement =>
      container.querySelector<HTMLButtonElement>('[data-testid="toolbar-chat"]')!;
    expect(button().getAttribute('aria-label')).toBe(t('en', 'toolbar.chat.unread'));

    // Opening the panel is what reads the message; the mark goes with it.
    visible = true;
    unread = false;
    draw(state, fakeCommands(), hooks);
    expect(button().getAttribute('aria-label')).toBe(t('en', 'toolbar.chat'));
    expect(button().getAttribute('aria-pressed')).toBe('true');
  });

  it('collapsing does not fold away an unread message, nor the chat it opened', () => {
    const state = stateWith({ collapsed: true });
    let visible = false;
    let unread = true;
    const hooks = fakeHooks({ chatVisible: () => visible, chatUnread: () => unread });

    draw(state, fakeCommands(), hooks);
    const button = (): HTMLButtonElement | null =>
      container.querySelector<HTMLButtonElement>('[data-testid="toolbar-chat"]');
    expect(button()?.getAttribute('aria-label')).toBe(t('en', 'toolbar.chat.unread'));
    expect(button()?.querySelector('circle.icon-dot')).not.toBeNull();

    // Opened from the collapsed pill: still there, so it can be closed again.
    visible = true;
    unread = false;
    draw(state, fakeCommands(), hooks);
    expect(button()?.getAttribute('aria-pressed')).toBe('true');

    // Closed and read: the pill is back to the way out and nothing else.
    visible = false;
    draw(state, fakeCommands(), hooks);
    expect(button()).toBeNull();
  });

  it('the files button opens the file manager window, and marks a file the host offered', () => {
    let pending = false;
    const openFiles = vi.fn();
    const hooks = fakeHooks({ openFiles, filesPending: () => pending });
    const button = (): HTMLButtonElement | null =>
      container.querySelector<HTMLButtonElement>('[data-testid="toolbar-files"]');

    draw(stateWith(), fakeCommands(), hooks);
    expect(button()?.getAttribute('aria-label')).toBe(t('en', 'toolbar.files'));
    button()?.click();
    expect(openFiles).toHaveBeenCalledTimes(1);

    pending = true;
    draw(stateWith(), fakeCommands(), hooks);
    expect(button()?.getAttribute('aria-label')).toBe(t('en', 'toolbar.files.pending'));
    expect(button()?.querySelector('circle.icon-dot')).not.toBeNull();

    // Collapsed, an offer waiting is not folded away either; without one the
    // pill is the way out and nothing else.
    draw(stateWith({ collapsed: true }), fakeCommands(), hooks);
    expect(button()).not.toBeNull();
    pending = false;
    draw(stateWith({ collapsed: true }), fakeCommands(), hooks);
    expect(button()).toBeNull();
  });

  it('the monitors popover lists what the host announced with 1-based numbers', () => {
    const state = stateWith({
      openPopover: 'monitors',
      monitors: MONITORS,
      activeMonitor: 1,
});
    draw(state);
    const options = container.querySelectorAll('[data-testid="toolbar-monitor-option"]');
    expect(options).toHaveLength(2);
    expect(options[0]?.textContent).toContain('Screen 1');
    expect(options[1]?.textContent).toContain('Screen 2');
    // The active monitor is marked for the screen reader and the eye.
    expect(options[1]?.getAttribute('aria-pressed')).toBe('true');
  });

  it('the monitor button shows the ordinal of the watched monitor', () => {
    const state = stateWith({ activeMonitor: 1 });
    draw(state);
    const button = container.querySelector('[data-testid="toolbar-monitors"]');
    expect(button?.textContent).toContain('2');
  });

  describe('fpsFor', () => {
    // ADR 0136: at the bitrate a preset holds, frames and sharpness are one
    // budget, and each preset spends it its own way.
    it('trades frames for sharpness in preset order', () => {
      expect(fpsFor('balance')).toBe(60);
      expect(fpsFor('performance')).toBe(144);
    });

    // ADR 0187: `quality` has no ceiling of its own. It asks for as many
    // frames as the host's display makes and pays for them with bits.
    it('asks for every frame the host has under quality', () => {
      expect(fpsFor('quality')).toBe(144);
    });
  });

  describe('scalePercentFor', () => {
    const monitor = (width: number, height: number): MonitorDto => ({
      id: 0,
      width,
      height,
      primary: true,
    });

    it('quality is always 100%, regardless of the monitor', () => {
      expect(scalePercentFor('quality', undefined)).toBe(100);
      expect(scalePercentFor('quality', monitor(1920, 1080))).toBe(100);
    });

    it('performance is 720p worked out from the monitor height', () => {
      expect(scalePercentFor('performance', monitor(1920, 1080))).toBe(67);
      expect(scalePercentFor('performance', monitor(2560, 1440))).toBe(50);
    });

    it('performance never goes under 720p, which is the whole point of it', () => {
      // The flat half-of-whatever this replaced made the cheap preset 384
      // lines on a 1366x768 laptop: unreadable, under a name that only ever
      // promised to be faster.
      for (const screen of [
        monitor(1366, 768),
        monitor(1920, 1080),
        monitor(2560, 1440),
        monitor(3840, 2160),
      ]) {
        const lines = Math.round((screen.height * scalePercentFor('performance', screen)) / 100);
        expect(lines).toBeGreaterThanOrEqual(720);
      }
    });

    it('balance sits halfway between performance and the screen itself', () => {
      // 900 of 1080, 1080 of 1440, 1440 of 2160.
      expect(scalePercentFor('balance', monitor(1920, 1080))).toBe(83);
      expect(scalePercentFor('balance', monitor(2560, 1440))).toBe(75);
      expect(scalePercentFor('balance', monitor(3840, 2160))).toBe(67);
    });

    it('neither preset caps a screen already at or below 720p', () => {
      for (const screen of [monitor(1280, 720), monitor(1024, 600)]) {
        expect(scalePercentFor('performance', screen)).toBe(100);
        expect(scalePercentFor('balance', screen)).toBe(100);
      }
      // Nothing is known about the screen yet: no cap rather than a guess.
      expect(scalePercentFor('performance', undefined)).toBe(100);
      expect(scalePercentFor('balance', undefined)).toBe(100);
    });

    it('performance clamps to the ABR floor rather than crossing it', () => {
      // A 4K screen cannot express 720p without a percentage under 50, so it
      // gets the floor — never 100, which would spend *more* than the preset
      // was chosen to spend.
      expect(scalePercentFor('performance', monitor(3840, 2160))).toBe(50);
    });

    it('the presets stay ordered on every screen', () => {
      for (const screen of [
        monitor(1280, 720),
        monitor(1920, 1080),
        monitor(2560, 1440),
        monitor(3840, 2160),
      ]) {
        expect(scalePercentFor('economy', screen)).toBeLessThanOrEqual(
          scalePercentFor('performance', screen),
        );
        expect(scalePercentFor('performance', screen)).toBeLessThanOrEqual(
          scalePercentFor('balance', screen),
        );
        expect(scalePercentFor('balance', screen)).toBeLessThanOrEqual(
          scalePercentFor('quality', screen),
        );
      }
    });
  });

  describe('hostResolutionsFrom', () => {
    it('folds one entry per refresh rate down to one entry per resolution', () => {
      const folded = hostResolutionsFrom([
        { id: 0, width: 3840, height: 2160, refresh_hz: 60 },
        { id: 1, width: 3840, height: 2160, refresh_hz: 30 },
        { id: 2, width: 1920, height: 1080, refresh_hz: 60 },
      ]);
      expect(folded.map((entry) => hostResolutionKey(entry))).toEqual([
        '3840x2160',
        '1920x1080',
      ]);
      expect(folded[0]?.modes.map((mode) => mode.refresh_hz)).toEqual([60, 30]);
    });

    it('an empty list folds to nothing', () => {
      expect(hostResolutionsFrom([])).toEqual([]);
    });
  });

  it('offers every quality preset whatever the watched monitor is', () => {
    // Unlike the picture-resolution list this replaced, nothing is filtered
    // out by screen size: every preset means something on every screen.
    for (const monitors of [
      [{ id: 0, width: 1280, height: 720, primary: true }],
      [{ id: 0, width: 3840, height: 2160, primary: true }],
      [],
    ]) {
      const scoped = document.createElement('div');
      document.body.appendChild(scoped);
      try {
        const state = stateWith({ openPopover: 'settings', monitors, activeMonitor: 0 });
        renderToolbar(scoped, state, 'en', fakeHooks(), noopActions());
        const select = scoped.querySelector<HTMLSelectElement>('[data-testid="toolbar-quality"]');
        expect(Array.from(select?.options ?? []).map((option) => option.value)).toEqual([
          'economy',
          'performance',
          'balance',
          'quality',
        ]);
        expect(select?.value).toBe('quality');
      } finally {
        scoped.remove();
      }
    }
  });

  it('no longer offers a separate picture-resolution list', () => {
    const state = stateWith({ openPopover: 'settings' });
    draw(state);
    expect(container.querySelector('[data-testid="toolbar-resolution"]')).toBeNull();
  });

  it('picking a preset asks the host for the percentage worked out from the watched monitor', async () => {
    const commands = fakeCommands();
    commands.monitorsList.mockResolvedValue([{ id: 0, width: 1920, height: 1080, primary: true }]);
    const stop = mountToolbar(
      container,
      'en',
      'host-ab12',
      commands,
      fakeHooks({ chatVisible: () => false }),
    );
    try {
      container.querySelector<HTMLButtonElement>('[data-testid="toolbar-settings"]')?.click();
      await vi.waitFor(() => expect(commands.monitorsList).toHaveBeenCalled());
      const select = container.querySelector<HTMLSelectElement>('[data-testid="toolbar-quality"]');
      expect(select).not.toBeNull();
      if (select) {
        select.value = 'balance';
        select.dispatchEvent(new Event('change'));
      }
      // 900 of a 1080-tall screen: halfway between 720p and the screen.
      await vi.waitFor(() => expect(commands.viewSetScale).toHaveBeenCalledWith('host-ab12', 83, 60, false, null));
    } finally {
      stop();
    }
  });

  it('a preset caps the picture only, and never touches the host screen', async () => {
    const commands = fakeCommands();
    commands.monitorsList.mockResolvedValue([{ id: 0, width: 3840, height: 2160, primary: true }]);
    commands.hostDisplayModes.mockResolvedValue({
      modes: [
        { id: 0, width: 3840, height: 2160, refresh_hz: 60 },
        { id: 1, width: 1920, height: 1080, refresh_hz: 60 },
      ],
      reason: null,
    });
    const stop = mountToolbar(
      container,
      'en',
      'host-ab12',
      commands,
      fakeHooks({ chatVisible: () => false }),
    );
    try {
      container.querySelector<HTMLButtonElement>('[data-testid="toolbar-settings"]')?.click();
      await vi.waitFor(() => expect(commands.hostDisplayModes).toHaveBeenCalled());
      const select = container.querySelector<HTMLSelectElement>('[data-testid="toolbar-quality"]');
      if (select) {
        select.value = 'performance';
        select.dispatchEvent(new Event('change'));
      }
      // The preset is this window's own picture ceiling. Refresh rate is not
      // a choice this side makes, so the host's monitor is left exactly as
      // its owner set it — mode switches happen only from the resolution
      // picker below.
      await vi.waitFor(() => expect(commands.viewSetScale).toHaveBeenCalled());
      expect(commands.hostDisplaySetMode).not.toHaveBeenCalled();
    } finally {
      stop();
    }
  });

  // ADR 0084. The two asks live in the settings popover rather than on the
  // toolbar proper: they are rare, and both of them end the session.
  it('offers a restart and a shutdown as separate asks, and warns that one is one-way', () => {
    const state = stateWith({ openPopover: 'settings' });
    draw(state);
    expect(container.querySelector('[data-testid="toolbar-reboot"]')).not.toBeNull();
    expect(container.querySelector('[data-testid="toolbar-shutdown"]')).not.toBeNull();
    // The sentence is unconditional, not something that appears only after
    // the button is pressed: by then the message has gone.
    const warning = container.querySelector('[data-testid="toolbar-shutdown-warning"]');
    expect(warning?.textContent).toContain('stays off until someone turns it on');
  });

  it('neither ask is reachable while the toolbar is collapsed', () => {
    draw(stateWith({ collapsed: true }));
    expect(container.querySelector('[data-testid="toolbar-reboot"]')).toBeNull();
    expect(container.querySelector('[data-testid="toolbar-shutdown"]')).toBeNull();
  });

  it('sends the mode the button stands for, and closes the menu behind it', () => {
    const commands = fakeCommands();
    const hooks = fakeHooks();
    const stop = mountToolbar(container, 'en', 'host-ab12', commands, hooks);
    try {
      container.querySelector<HTMLButtonElement>('[data-testid="toolbar-settings"]')?.click();
      container.querySelector<HTMLButtonElement>('[data-testid="toolbar-shutdown"]')?.click();
      expect(commands.rebootRequest).toHaveBeenCalledWith('host-ab12', 'shutdown');
      // The picture is about to stop updating; a menu left open over it reads
      // as a hang rather than as a machine going down.
      expect(container.querySelector('[data-testid="toolbar-shutdown"]')).toBeNull();

      container.querySelector<HTMLButtonElement>('[data-testid="toolbar-settings"]')?.click();
      container.querySelector<HTMLButtonElement>('[data-testid="toolbar-reboot"]')?.click();
      expect(commands.rebootRequest).toHaveBeenLastCalledWith('host-ab12', 'reboot');
    } finally {
      stop();
    }
  });

  it('the host-resolution warning note is always shown next to the quality preset (docs/bugs/16-host-display-mode.md #4)', () => {
    const state = stateWith({ openPopover: 'settings' });
    draw(state);
    const warning = container.querySelector('[data-testid="toolbar-host-resolution-warning"]');
    expect(warning?.textContent).toContain('host’s own screen');
  });

  it('an empty host-display-modes list shows the reason rather than a blank select (docs/bugs/16-host-display-mode.md #4)', () => {
    for (const [reason, expected] of [
      ['not_granted', 'has not allowed'],
      ['platform_unsupported', 'cannot change'],
      ['no_modes_reported', 'no available resolutions'],
    ] as const) {
      const scoped = document.createElement('div');
      document.body.appendChild(scoped);
      try {
        const state = stateWith({
          openPopover: 'settings',
          hostDisplayModes: { modes: [], reason },
        });
        renderToolbar(scoped, state, 'en', fakeHooks(), noopActions());
        expect(scoped.querySelector('[data-testid="toolbar-host-resolution"]')).toBeNull();
        const empty = scoped.querySelector('[data-testid="toolbar-host-resolution-empty"]');
        expect(empty?.textContent).toContain(expected);
      } finally {
        scoped.remove();
      }
    }
  });

  it('lists each host resolution once, without its refresh rates (docs/bugs/16-host-display-mode.md #4)', () => {
    const state = stateWith({
      openPopover: 'settings',
      hostDisplayModes: {
        modes: [
          { id: 0, width: 3840, height: 2160, refresh_hz: 60 },
          { id: 1, width: 3840, height: 2160, refresh_hz: 30 },
          { id: 2, width: 3840, height: 2160, refresh_hz: 24 },
          { id: 3, width: 1920, height: 1080, refresh_hz: 60 },
        ],
        reason: null,
      },
    });
    draw(state);
    const options = Array.from(
      container.querySelectorAll<HTMLOptionElement>('[data-testid="toolbar-host-resolution"] option'),
    );
    expect(options.map((option) => option.value)).toEqual(['3840x2160', '1920x1080']);
    for (const option of options) {
      expect(option.textContent).not.toContain('Hz');
    }
  });

  it('starts on the resolution the host computer is already at', () => {
    // Nothing has been picked, and the host announces no current mode of its
    // own — but the monitor it is streaming says its size, and that is it.
    const state = stateWith({
      openPopover: 'settings',
      monitors: [{ id: 0, width: 1920, height: 1080, primary: true }],
      activeMonitor: 0,
      hostDisplayModes: {
        modes: [
          { id: 0, width: 3840, height: 2160, refresh_hz: 60 },
          { id: 1, width: 1920, height: 1080, refresh_hz: 60 },
        ],
        reason: null,
      },
    });
    draw(state);
    const select = container.querySelector<HTMLSelectElement>(
      '[data-testid="toolbar-host-resolution"]',
    );
    expect(select?.value).toBe('1920x1080');
  });

  it('picking a host resolution switches the host to that size (docs/bugs/16-host-display-mode.md #4)', async () => {
    const commands = fakeCommands();
    commands.hostDisplayModes.mockResolvedValue({
      modes: [
        { id: 0, width: 1920, height: 1080, refresh_hz: 60 },
        { id: 1, width: 2560, height: 1440, refresh_hz: 144 },
        { id: 2, width: 2560, height: 1440, refresh_hz: 60 },
        { id: 3, width: 2560, height: 1440, refresh_hz: 30 },
      ],
      reason: null,
    });
    const stop = mountToolbar(
      container,
      'en',
      'host-ab12',
      commands,
      fakeHooks({ chatVisible: () => false }),
    );
    try {
      container.querySelector<HTMLButtonElement>('[data-testid="toolbar-settings"]')?.click();
      await vi.waitFor(() =>
        expect(
          container.querySelectorAll('[data-testid="toolbar-host-resolution"] option').length,
        ).toBe(2),
      );
      const select = container.querySelector<HTMLSelectElement>(
        '[data-testid="toolbar-host-resolution"]',
      );
      expect(select).not.toBeNull();
      if (select) {
        select.value = '2560x1440';
        select.dispatchEvent(new Event('change'));
      }
      // An older host announces one entry per rate, highest first: mode 1.
      // A current host announces 2560x1440 once and this picks that entry.
      await vi.waitFor(() =>
        expect(commands.hostDisplaySetMode).toHaveBeenCalledWith('host-ab12', 1),
      );
    } finally {
      stop();
    }
  });

  // The guest's encoder pick is gone from the interface (ADR 0143,
  // amendment of 2026-11-28): the host chooses by itself, and the settings
  // promise nothing that is not there.
  it('offers no encoder choice and no "more settings" promise', () => {
    renderToolbar(
      container,
      stateWith({ openPopover: 'settings' }),
      'en',
      fakeHooks({ chatVisible: () => false }),
      noopActions(),
    );
    expect(container.querySelector('[role="dialog"]')).not.toBeNull();
    expect(container.querySelector('option[value="auto"]')).toBeNull();
    expect(container.textContent).not.toContain('Encoder');
    expect(container.textContent).not.toContain('More settings are on the way.');
  });

  it('opens on the data saver where the window says so, and names its bitrate ceiling', async () => {
    const commands = fakeCommands();
    commands.monitorsList.mockResolvedValue([{ id: 0, width: 1920, height: 1080, primary: true }]);
    const qualityChanged = vi.fn();
    const stop = mountToolbar(
      container,
      'en',
      'host-ab12',
      commands,
      fakeHooks({
        chatVisible: () => false,
        openingQuality: () => 'economy',
        qualityChanged,
      }),
    );
    try {
      // 540 of a 1080-tall screen, 20 frames, 1500 kbit/s (ADR 0196).
      await vi.waitFor(() =>
        expect(commands.viewSetScale).toHaveBeenCalledWith('host-ab12', 50, 20, false, 1500),
      );
      expect(qualityChanged).toHaveBeenLastCalledWith('economy');
      container.querySelector<HTMLButtonElement>('[data-testid="toolbar-settings"]')?.click();
      const select = container.querySelector<HTMLSelectElement>('[data-testid="toolbar-quality"]');
      if (select) {
        select.value = 'quality';
        select.dispatchEvent(new Event('change'));
      }
      expect(commands.viewSetScale).toHaveBeenLastCalledWith('host-ab12', 100, 144, true, null);
      expect(qualityChanged).toHaveBeenLastCalledWith('quality');
    } finally {
      stop();
    }
  });

  it('shows the touch controls only where there is a touch screen', () => {
    draw(stateWith({}));
    expect(container.querySelector('[data-testid="toolbar-touch-mode"]')).toBeNull();
    expect(container.querySelector('[data-testid="toolbar-keys"]')).toBeNull();
    const toggleTouchMode = vi.fn();
    const toggleKeys = vi.fn();
    draw(
      stateWith({}),
      fakeCommands(),
      fakeHooks({ touchMode: () => 'direct', toggleTouchMode, toggleKeys }),
    );
    const mode = container.querySelector<HTMLButtonElement>('[data-testid="toolbar-touch-mode"]');
    expect(mode?.title).toBe(t('en', 'toolbar.touch.direct'));
    mode?.click();
    container.querySelector<HTMLButtonElement>('[data-testid="toolbar-keys"]')?.click();
    expect(toggleTouchMode).toHaveBeenCalledTimes(1);
    expect(toggleKeys).toHaveBeenCalledTimes(1);
  });

  it('has the buttons of a phone while it shows one', () => {
    draw(stateWith({}));
    expect(container.querySelector('[data-testid="toolbar-phone-back"]')).toBeNull();
    const press = vi.fn();
    draw(stateWith({}), fakeCommands(), fakeHooks({ phone: () => press }));
    for (const button of ['back', 'home', 'recents']) {
      container
        .querySelector<HTMLButtonElement>(`[data-testid="toolbar-phone-${button}"]`)
        ?.click();
      expect(press).toHaveBeenLastCalledWith(button);
    }
  });

  it('keeps the buttons of a phone while folded where a finger has no others', () => {
    const folded = (hooks: Partial<ToolbarHooks>): number => {
      draw(stateWith({ collapsed: true }), fakeCommands(), fakeHooks(hooks));
      return container.querySelectorAll('[data-testid^="toolbar-phone-"]').length;
    };
    expect(folded({ touchMode: () => 'direct', phone: () => vi.fn() })).toBe(3);
    expect(folded({ touchMode: () => 'direct', phone: () => null })).toBe(0);
    // With a mouse, folded means out of the way.
    expect(folded({ phone: () => vi.fn() })).toBe(0);
  });

  it('offers a phone its keyboard while folded', () => {
    draw(stateWith({ collapsed: true }));
    expect(container.querySelector('[data-testid="toolbar-keyboard"]')).toBeNull();
    const toggleKeyboard = vi.fn();
    draw(
      stateWith({ collapsed: true }),
      fakeCommands(),
      fakeHooks({ touchMode: () => 'trackpad', toggleKeyboard }),
    );
    const button = container.querySelector<HTMLButtonElement>('[data-testid="toolbar-keyboard"]');
    // The field the keyboard types into keeps the focus through the press.
    const press = new MouseEvent('mousedown', { bubbles: true, cancelable: true });
    button?.dispatchEvent(press);
    expect(press.defaultPrevented).toBe(true);
    button?.click();
    expect(toggleKeyboard).toHaveBeenCalledTimes(1);
  });

  it('tells the host the opening preset without waiting for anyone to touch the selector', async () => {
    // Until this window says something, the host has no preset to hold the
    // picture at and runs its own adaptive controller instead — so the
    // picture drifts between sharp and soft for the whole session while the
    // selector calmly reads "Quality" (docs/bugs/07-video-quality.md).
    const commands = fakeCommands();
    commands.monitorsList.mockResolvedValue([{ id: 0, width: 1920, height: 1080, primary: true }]);
    const stop = mountToolbar(
      container,
      'en',
      'host-ab12',
      commands,
      fakeHooks({ chatVisible: () => false }),
    );
    try {
      await vi.waitFor(() =>
        expect(commands.viewSetScale).toHaveBeenCalledWith('host-ab12', 100, 144, true, null),
      );
    } finally {
      stop();
    }
  });

  it('still names the opening preset when the host will not list its monitors', async () => {
    const commands = fakeCommands();
    commands.monitorsList.mockRejectedValue(new Error('no view grant'));
    const stop = mountToolbar(
      container,
      'en',
      'host-ab12',
      commands,
      fakeHooks({ chatVisible: () => false }),
    );
    try {
      await vi.waitFor(() =>
        expect(commands.viewSetScale).toHaveBeenCalledWith('host-ab12', 100, 144, true, null),
      );
    } finally {
      stop();
    }
  });

  it('a monitor switch recalculates the ceiling the preset maps to on the new screen', async () => {
    const commands = fakeCommands();
    commands.monitorsList.mockResolvedValue([
      { id: 0, width: 1920, height: 1080, primary: true },
      { id: 1, width: 1280, height: 720, primary: false },
    ]);
    const stop = mountToolbar(
      container,
      'en',
      'host-ab12',
      commands,
      fakeHooks({ chatVisible: () => false }),
    );
    try {
      container.querySelector<HTMLButtonElement>('[data-testid="toolbar-settings"]')?.click();
      await vi.waitFor(() => expect(commands.monitorsList).toHaveBeenCalled());
      const select = container.querySelector<HTMLSelectElement>('[data-testid="toolbar-quality"]');
      if (select) {
        select.value = 'balance';
        select.dispatchEvent(new Event('change'));
      }
      await vi.waitFor(() => expect(commands.viewSetScale).toHaveBeenCalledWith('host-ab12', 83, 60, false, null));
      commands.viewSetScale.mockClear();

      container.querySelector<HTMLButtonElement>('[data-testid="toolbar-monitors"]')?.click();
      await vi.waitFor(() => {
        const option = container.querySelectorAll('[data-testid="toolbar-monitor-option"]')[1];
        expect(option).not.toBeUndefined();
      });
      container
        .querySelectorAll<HTMLButtonElement>('[data-testid="toolbar-monitor-option"]')[1]
        ?.click();
      await vi.waitFor(() => expect(commands.monitorSelect).toHaveBeenCalledWith('host-ab12', 1));
      // A 1280x720 screen has nothing for `balance` to cap: the same preset
      // now means no cap at all, rather than a ceiling the old screen's size
      // happened to imply.
      await vi.waitFor(() => expect(commands.viewSetScale).toHaveBeenCalledWith('host-ab12', 100, 60, false, null));
    } finally {
      stop();
    }
  });

  it('a monitor switch re-asks for the new screen\'s own display modes', async () => {
    const commands = fakeCommands();
    commands.hostDisplayModes.mockResolvedValue({
      modes: [{ id: 0, width: 1920, height: 1080, refresh_hz: 60 }],
      reason: null,
    });
    const stop = mountToolbar(
      container,
      'en',
      'host-ab12',
      commands,
      fakeHooks({ chatVisible: () => false }),
    );
    try {
      container.querySelector<HTMLButtonElement>('[data-testid="toolbar-settings"]')?.click();
      await vi.waitFor(() => expect(commands.hostDisplayModes).toHaveBeenCalledTimes(1));

      container.querySelector<HTMLButtonElement>('[data-testid="toolbar-monitors"]')?.click();
      await vi.waitFor(() =>
        expect(
          container.querySelectorAll('[data-testid="toolbar-monitor-option"]')[1],
        ).not.toBeUndefined(),
      );
      container
        .querySelectorAll<HTMLButtonElement>('[data-testid="toolbar-monitor-option"]')[1]
        ?.click();
      await vi.waitFor(() => expect(commands.monitorSelect).toHaveBeenCalledWith('host-ab12', 1));

      // The list belonged to the monitor that was being watched, so opening
      // the popover again asks for this one's.
      container.querySelector<HTMLButtonElement>('[data-testid="toolbar-settings"]')?.click();
      await vi.waitFor(() => expect(commands.hostDisplayModes).toHaveBeenCalledTimes(2));
    } finally {
      stop();
    }
  });

  it('no longer offers a file button or a clipboard indicator', () => {
    // Files travel on the ordinary Ctrl+C/Ctrl+V (ADR 0047) and clipboard
    // sync runs by itself while the grants are live (ADR 0046).
    draw(stateWith());
    for (const id of ['toolbar-file', 'toolbar-clipboard']) {
      expect(container.querySelector(`[data-testid="${id}"]`)).toBeNull();
    }
  });

  it('the Ctrl+Alt+Del button is never disabled ahead of an answer', async () => {
    // The old `sas_available` gate asked whether the *guest's* machine was
    // Windows, which says nothing about the host that has to deliver the
    // sequence. Asking and reporting is the only honest shape.
    const commands = fakeCommands();
    const stop = mountToolbar(
      container,
      'en',
      'host-ab12',
      commands,
      fakeHooks({ chatVisible: () => false }),
    );
    try {
      const cad = container.querySelector<HTMLButtonElement>('[data-testid="toolbar-cad"]');
      expect(cad?.disabled).toBe(false);
      cad?.click();
      await vi.waitFor(() => expect(commands.sasRequest).toHaveBeenCalledWith('host-ab12'));
    } finally {
      stop();
    }
  });

  it('offers a zoom stepper only while the picture size is Zoom', () => {
    const hooks = fakeHooks();
    const state = stateWith({ openPopover: 'settings' });
    draw(state, fakeCommands(), hooks);
    expect(container.querySelector('[data-testid="toolbar-zoom"]')).toBeNull();

    hooks.mode = 'scaled';
    draw(state, fakeCommands(), hooks);
    expect(container.querySelector('[data-testid="toolbar-zoom"]')).not.toBeNull();
    expect(
      container.querySelector('[data-testid="toolbar-zoom-value"]')?.textContent,
    ).toContain('100%');
  });

  it('every visible button carries an aria-label, none disabled without reason', () => {
    const state = stateWith();
    draw(state);
    for (const button of Array.from(container.querySelectorAll('button'))) {
      expect(button.getAttribute('aria-label')).not.toBeNull();
      expect(button.disabled).toBe(false);
    }
  });
});

describe("the toolbar's Sound button (ADR 0171)", () => {
  const sound = (): HTMLButtonElement | null =>
    container.querySelector<HTMLButtonElement>('[data-testid="toolbar-sound"]');

  it('shows only once the host has sent sound', () => {
    let heard = false;
    const hooks = fakeHooks({ hostAudio: () => heard });
    const stop = mountToolbar(container, 'en', 'host-ab12', fakeCommands(), hooks);
    try {
      expect(sound()).toBeNull();
      heard = true;
      hooks.controls?.redraw();
      expect(sound()).not.toBeNull();
      expect(sound()?.getAttribute('aria-label')).toBe(t('en', 'toolbar.sound'));
      // Playing is the starting state: nothing is remembered from an earlier
      // window.
      expect(sound()?.getAttribute('aria-pressed')).toBe('true');
    } finally {
      stop();
    }
  });

  it('mutes and unmutes this window, and leaves the microphone alone', async () => {
    const commands = fakeCommands();
    const stop = mountToolbar(
      container,
      'en',
      'host-ab12',
      commands,
      fakeHooks({ hostAudio: () => true }),
    );
    try {
      sound()?.click();
      await vi.waitFor(() => expect(sound()?.getAttribute('aria-pressed')).toBe('false'));
      expect(commands.viewAudioMute).toHaveBeenLastCalledWith('host-ab12', true);

      sound()?.click();
      await vi.waitFor(() => expect(sound()?.getAttribute('aria-pressed')).toBe('true'));
      expect(commands.viewAudioMute).toHaveBeenLastCalledWith('host-ab12', false);

      expect(commands.micToggle).not.toHaveBeenCalled();
      const mic = container.querySelector('[data-testid="toolbar-mic"]');
      expect(mic?.getAttribute('aria-pressed')).toBe('false');
    } finally {
      stop();
    }
  });

  it('keeps showing what the speakers do when the press could not be sent', async () => {
    const commands = fakeCommands();
    commands.viewAudioMute.mockRejectedValue(new Error('gone'));
    const stop = mountToolbar(
      container,
      'en',
      'host-ab12',
      commands,
      fakeHooks({ hostAudio: () => true }),
    );
    try {
      sound()?.click();
      await vi.waitFor(() => expect(commands.viewAudioMute).toHaveBeenCalledWith('host-ab12', true));
      await Promise.resolve();
      expect(sound()?.getAttribute('aria-pressed')).toBe('true');
    } finally {
      stop();
    }
  });
});

describe('the switch that fits the host screen to this window (ADR 0197)', () => {
  const find = (id: string): HTMLElement | null =>
    container.querySelector(`[data-testid="${id}"]`);
  const openSettings = (): void => find('toolbar-settings')?.click();

  it('asks for a screen of this size, and follows the host to it', async () => {
    const commands = fakeCommands();
    const stop = mountToolbar(container, 'en', 'host-ab12', commands, fakeHooks());
    try {
      openSettings();
      const box = (): HTMLInputElement => find('toolbar-fit-host') as HTMLInputElement;
      await vi.waitFor(() => expect(box().disabled).toBe(false));
      expect(find('toolbar-host-resolution-warning')).not.toBeNull();
      commands.hostVirtualDisplay.mockResolvedValue({
        state: 'ready',
        monitor_id: 1,
        width: 1280,
        height: 720,
      });
      commands.monitorsList.mockClear();
      box().click();
      expect(commands.hostVirtualDisplayRequest).toHaveBeenCalledWith('host-ab12', {
        width: 1280,
        height: 720,
        scalePercent: 100,
      });
      expect(find('toolbar-fit-host-note')?.textContent?.trim()).toBe(
        t('en', 'toolbar.fitHost.starting'),
      );
      // The list is asked for again, and there is no resolution to pick on a
      // screen whose size is the window's.
      await vi.waitFor(() => expect(commands.monitorsList).toHaveBeenCalled(), 3000);
      expect(find('toolbar-host-resolution-warning')).toBeNull();
    } finally {
      stop();
    }
  });

  it('says why there is none to switch on', async () => {
    for (const [status, note] of [
      [null, 'toolbar.fitHost.tooOld'],
      [{ state: 'unavailable', reason: 'not_granted' }, 'toolbar.fitHost.notGranted'],
      [{ state: 'unavailable', reason: 'in_use' }, 'toolbar.fitHost.inUse'],
    ] as const) {
      const commands = fakeCommands();
      commands.hostVirtualDisplay.mockResolvedValue(status);
      const stop = mountToolbar(container, 'en', 'host-ab12', commands, fakeHooks());
      try {
        openSettings();
        await vi.waitFor(() =>
          expect(find('toolbar-fit-host-note')?.textContent?.trim()).toBe(t('en', note)),
        );
        expect((find('toolbar-fit-host') as HTMLInputElement).disabled).toBe(true);
      } finally {
        stop();
      }
    }
  });
});
