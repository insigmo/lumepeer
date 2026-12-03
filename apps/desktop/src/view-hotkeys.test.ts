// Client hotkeys of the remote-view window (§11; ADR 0174).
//
// The rule this file exists for: this window forwards keystrokes to another
// machine, so every chord it keeps is a key the operator loses over there.
// Only an exact match may be taken, and only the matched chord may be
// consumed — everything else has to travel on byte-for-byte unchanged.

import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

import {
  HOTKEY_ACTIONS,
  HOTKEYS_STORAGE_KEY,
  areDefaultBindings,
  chordLabel,
  chordOf,
  chordProblem,
  conflictOf,
  defaultBindings,
  installHotkeys,
  loadBindings,
  localChords,
  matchHotkey,
  saveBindings,
  type Chord,
} from './view-hotkeys';
import { ViewInput, type InputSink } from './view-window';

let container: HTMLElement;

beforeEach(() => {
  container = document.createElement('div');
  document.body.appendChild(container);
  localStorage.clear();
});

afterEach(() => {
  container.remove();
  localStorage.clear();
});

/** A key pressed with `Ctrl+Alt`, the default prefix. */
function chord(code: string, over: Partial<KeyboardEventInit> = {}): KeyboardEvent {
  return new KeyboardEvent('keydown', {
    code,
    key: code.startsWith('Key') ? code.slice(3).toLowerCase() : code,
    ctrlKey: true,
    altKey: true,
    bubbles: true,
    cancelable: true,
    ...over,
  });
}

const DEFAULTS = defaultBindings();

describe('view hotkeys: the defaults', () => {
  it('are Ctrl+Alt and one key, for every action, all different', () => {
    const seen = new Set<string>();
    for (const action of HOTKEY_ACTIONS) {
      const bound = DEFAULTS[action];
      expect(bound.ctrl && bound.alt && !bound.shift && !bound.meta).toBe(true);
      expect(chordProblem(bound, false)).toBeNull();
      expect(chordProblem(bound, true)).toBeNull();
      seen.add(bound.code);
    }
    expect(seen.size).toBe(HOTKEY_ACTIONS.length);
  });

  it('stay off the chords desktops already give Ctrl+Alt a meaning', () => {
    const taken = ['KeyT', 'KeyL', 'Delete', 'ArrowLeft', 'ArrowRight', 'ArrowUp', 'ArrowDown', 'Tab'];
    for (const action of HOTKEY_ACTIONS) {
      expect(taken).not.toContain(DEFAULTS[action].code);
      expect(DEFAULTS[action].code).not.toMatch(/^F\d+$/);
    }
  });

  it('are written the way each platform writes them', () => {
    expect(chordLabel(DEFAULTS['toggle-fullscreen'], false)).toBe('Ctrl+Alt+Enter');
    expect(chordLabel(DEFAULTS['reset-view'], false)).toBe('Ctrl+Alt+0');
    expect(chordLabel(DEFAULTS['toggle-fullscreen'], true)).toBe('⌃⌥↩');
    expect(chordLabel(DEFAULTS['toggle-chat'], true)).toBe('⌃⌥C');
    expect(
      chordLabel({ code: 'KeyF', ctrl: true, alt: false, shift: true, meta: false }, false),
    ).toBe('Ctrl+Shift+F');
  });
});

describe('view hotkeys: matching', () => {
  it('matches every default chord', () => {
    for (const action of HOTKEY_ACTIONS) {
      expect(matchHotkey(chord(DEFAULTS[action].code), DEFAULTS, false)).toBe(action);
    }
  });

  it('takes nothing without both modifiers', () => {
    for (const missing of [{ ctrlKey: false }, { altKey: false }]) {
      expect(matchHotkey(chord('KeyC', missing), DEFAULTS, false)).toBeNull();
    }
  });

  it('is an exact match, so a superset chord belongs to the remote machine', () => {
    expect(matchHotkey(chord('KeyC', { shiftKey: true }), DEFAULTS, false)).toBeNull();
    expect(matchHotkey(chord('KeyC', { metaKey: true }), DEFAULTS, false)).toBeNull();
  });

  it('never takes a key typed with AltGr, which Windows reports as Ctrl+Alt', () => {
    // A Polish `ć` is AltGr+C; it must reach the host as the character.
    const altGr = chord('KeyC', { modifierAltGraph: true } as KeyboardEventInit);
    expect(matchHotkey(altGr, DEFAULTS, false)).toBeNull();
  });

  it('leaves Escape alone: it is the worst key to take from a remote desktop', () => {
    expect(matchHotkey(chord('Escape'), DEFAULTS, false)).toBeNull();
    expect(chordProblem({ code: 'Escape', ctrl: true, alt: true, shift: false, meta: false }, false)).toBe('key');
  });

  it('follows the bindings it is given', () => {
    const moved = { ...DEFAULTS, 'toggle-chat': { code: 'KeyJ', ctrl: true, alt: false, shift: true, meta: false } };
    expect(matchHotkey(chord('KeyC'), moved, false)).toBeNull();
    expect(matchHotkey(chord('KeyJ', { altKey: false, shiftKey: true }), moved, false)).toBe('toggle-chat');
  });
});

describe('view hotkeys: what may be a chord', () => {
  const make = (over: Partial<Chord>): Chord => ({
    code: 'KeyJ',
    ctrl: true,
    alt: false,
    shift: false,
    meta: false,
    ...over,
  });

  it('needs Ctrl or Alt, so no binding can eat plain typing', () => {
    expect(chordProblem(make({ ctrl: false }), false)).toBe('modifier');
    expect(chordProblem(make({ ctrl: false, shift: true }), false)).toBe('modifier');
    expect(chordProblem(make({ ctrl: false, meta: true }), true)).toBe('modifier');
    expect(chordProblem(make({}), false)).toBeNull();
    expect(chordProblem(make({ ctrl: false, alt: true }), false)).toBeNull();
  });

  it('refuses the Windows key off a Mac, and allows Command on one', () => {
    expect(chordProblem(make({ meta: true }), false)).toBe('modifier');
    expect(chordProblem(make({ meta: true }), true)).toBeNull();
  });

  it('refuses what the system takes first', () => {
    expect(chordProblem(make({ code: 'Delete', alt: true }), false)).toBe('reserved');
    expect(chordProblem(make({ code: 'F2', alt: true }), false)).toBe('reserved');
  });

  it('refuses keys it cannot name', () => {
    expect(chordProblem(make({ code: 'Tab' }), false)).toBe('key');
    expect(chordProblem(make({ code: 'NumpadAdd' }), false)).toBe('key');
  });

  it('reads no chord while only modifiers are down', () => {
    expect(chordOf(chord('ControlLeft'))).toBeNull();
    expect(chordOf(chord('AltRight'))).toBeNull();
    expect(chordOf(chord('KeyJ'))).toEqual({ code: 'KeyJ', ctrl: true, alt: true, shift: false, meta: false });
  });

  it('names the action a chord is already bound to', () => {
    expect(conflictOf(DEFAULTS, 'toggle-chat', DEFAULTS['toggle-stats'])).toBe('toggle-stats');
    expect(conflictOf(DEFAULTS, 'toggle-chat', DEFAULTS['toggle-chat'])).toBeNull();
  });
});

describe('view hotkeys: storage', () => {
  it('keeps only what differs from the defaults', () => {
    const changed = { ...DEFAULTS, 'toggle-chat': { code: 'KeyJ', ctrl: true, alt: true, shift: false, meta: false } };
    saveBindings(changed);
    expect(JSON.parse(localStorage.getItem(HOTKEYS_STORAGE_KEY) ?? '{}')).toEqual({
      'toggle-chat': changed['toggle-chat'],
    });
    expect(loadBindings(false)['toggle-chat'].code).toBe('KeyJ');
    expect(areDefaultBindings(loadBindings(false))).toBe(false);

    saveBindings(defaultBindings());
    expect(localStorage.getItem(HOTKEYS_STORAGE_KEY)).toBeNull();
    expect(areDefaultBindings(loadBindings(false))).toBe(true);
  });

  it('ignores a stored chord that is invalid or collides', () => {
    localStorage.setItem(
      HOTKEYS_STORAGE_KEY,
      JSON.stringify({
        'toggle-chat': { code: 'KeyJ', ctrl: false, alt: false, shift: false, meta: false },
        'toggle-stats': DEFAULTS['toggle-fullscreen'],
        'send-cad': 'nonsense',
      }),
    );
    const bindings = loadBindings(false);
    expect(bindings['toggle-chat']).toEqual(DEFAULTS['toggle-chat']);
    expect(bindings['toggle-stats']).toEqual(DEFAULTS['toggle-stats']);
    expect(bindings['send-cad']).toEqual(DEFAULTS['send-cad']);
  });

  it('survives storage that is not JSON', () => {
    localStorage.setItem(HOTKEYS_STORAGE_KEY, '{oops');
    expect(areDefaultBindings(loadBindings(false))).toBe(true);
  });

  it('hands the keyboard grab every chord as a Windows virtual key', () => {
    const chords = localChords(DEFAULTS);
    expect(chords).toHaveLength(HOTKEY_ACTIONS.length);
    expect(chords).toContainEqual({ virtual_key: 0x0d, ctrl: true, alt: true, shift: false, meta: false });
    expect(chords).toContainEqual({ virtual_key: 0x23, ctrl: true, alt: true, shift: false, meta: false });
    expect(chords).toContainEqual({ virtual_key: 0x4b, ctrl: true, alt: true, shift: false, meta: false });
  });
});

describe('view hotkeys: installation', () => {
  const bindings = () => DEFAULTS;

  it('runs the handler and consumes only the chord it matched', () => {
    const fullscreen = vi.fn();
    const stop = installHotkeys(container, { 'toggle-fullscreen': fullscreen }, bindings);
    try {
      const matched = chord('Enter');
      container.dispatchEvent(matched);
      expect(fullscreen).toHaveBeenCalledOnce();
      expect(matched.defaultPrevented).toBe(true);

      const passed = chord('Enter', { shiftKey: true });
      container.dispatchEvent(passed);
      expect(fullscreen).toHaveBeenCalledOnce();
      expect(passed.defaultPrevented).toBe(false);

      const ordinary = new KeyboardEvent('keydown', {
        code: 'Enter',
        key: 'Enter',
        bubbles: true,
        cancelable: true,
      });
      container.dispatchEvent(ordinary);
      expect(ordinary.defaultPrevented).toBe(false);
    } finally {
      stop();
    }
  });

  it('reads the bindings on every key, so a change in settings applies at once', () => {
    const chat = vi.fn();
    let current = DEFAULTS;
    const stop = installHotkeys(container, { 'toggle-chat': chat }, () => current);
    try {
      current = { ...DEFAULTS, 'toggle-chat': { code: 'KeyJ', ctrl: true, alt: true, shift: false, meta: false } };
      container.dispatchEvent(chord('KeyC'));
      expect(chat).not.toHaveBeenCalled();
      container.dispatchEvent(chord('KeyJ'));
      expect(chat).toHaveBeenCalledOnce();
    } finally {
      stop();
    }
  });

  it('takes nothing while the operator is typing into a field of this window', () => {
    // Same document-scoped trap the forwarder has: the chat box is inside this
    // window, so a chord typed there would otherwise fire the action and be
    // eaten before the field ever saw it.
    const chat = vi.fn();
    const field = document.createElement('input');
    container.appendChild(field);
    const stop = installHotkeys(container, { 'toggle-chat': chat }, bindings);
    try {
      const typed = chord('KeyC');
      field.dispatchEvent(typed);
      expect(chat).not.toHaveBeenCalled();
      expect(typed.defaultPrevented).toBe(false);

      const overPicture = chord('KeyC');
      container.dispatchEvent(overPicture);
      expect(chat).toHaveBeenCalledOnce();
      expect(overPicture.defaultPrevented).toBe(true);
    } finally {
      stop();
    }
  });

  it('leaves an action it has no handler for untouched', () => {
    const stop = installHotkeys(container, {}, bindings);
    try {
      const event = chord('KeyM');
      container.dispatchEvent(event);
      expect(event.defaultPrevented).toBe(false);
    } finally {
      stop();
    }
  });

  it('stops taking anything once removed', () => {
    const fullscreen = vi.fn();
    installHotkeys(container, { 'toggle-fullscreen': fullscreen }, bindings)();
    container.dispatchEvent(chord('Enter'));
    expect(fullscreen).not.toHaveBeenCalled();
  });

  it('does not also send the chord to the remote machine', () => {
    // The whole reason `installHotkeys` runs in the capture phase: half a
    // chord arriving on the host is worse than no hotkey at all.
    const calls: string[] = [];
    const sink: InputSink = {
      pointerMove: () => {},
      press: (logical, _scancode, _modifiers, pressed) => calls.push(`${logical} ${pressed}`),
      wheel: () => {},
    };
    const canvas = document.createElement('canvas');
    container.appendChild(canvas);
    const input = new ViewInput(canvas, sink, container);
    input.setEnabled(true);
    const stop = installHotkeys(container, { 'toggle-chat': () => {} }, bindings);
    try {
      container.dispatchEvent(chord('KeyC'));
      expect(calls).toEqual([]);

      // And an ordinary key still reaches the host.
      container.dispatchEvent(
        new KeyboardEvent('keydown', { code: 'KeyA', key: 'a', bubbles: true, cancelable: true }),
      );
      expect(calls).toEqual(['97 true']);
    } finally {
      stop();
      input.setEnabled(false);
    }
  });
});
