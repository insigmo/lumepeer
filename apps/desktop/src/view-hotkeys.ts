// Client-side hotkeys of the remote-view window (design doc §11; ADR 0174).
//
// This window forwards keystrokes to another machine. Every hotkey it keeps
// for itself is a key the operator can no longer type over there, which makes
// the choice of chord a correctness question rather than a matter of taste:
//
// - The defaults are `Ctrl+Alt` and one key (`⌃⌥` and one key on a Mac),
//   picked from keys no common desktop gives a `Ctrl+Alt` meaning: not `T`
//   (a Linux terminal), `L` (lock), `Del`, the arrows (workspaces) or the
//   function keys (Linux consoles). They used to be `Ctrl+Alt+Shift` and a
//   letter, which nobody could remember or press with one hand (ADR 0174).
// - The operator can change every one of them in the main window's settings.
//   A chord has to hold `Ctrl` or `Alt` (`Control` or `Option` on a Mac), so
//   no binding can swallow plain typing, and `Win` is refused off a Mac: the
//   shell claims most of its chords before any window sees them.
// - `AltGr` is not `Ctrl+Alt`. Windows reports it as both, so a Polish `ć`
//   (`AltGr+C`) would otherwise toggle the chat; a key typed with `AltGr`
//   held never matches and travels on as the character it is.
// - Matching is exact. A chord with one more modifier than the binding is
//   *not* a match and travels on untouched; matching loosely would silently
//   eat a superset of what the settings show.
// - `Escape` cannot be bound, even for leaving full screen. It is one of the
//   most-used keys on any remote machine, and taking it would be the single
//   worst key to lose.
// - Only the matched chord is consumed. `preventDefault` marks it so
//   `ViewInput` knows not to forward it as well, and everything else is left
//   exactly as it arrived.
// - Nothing matches while the operator is typing into one of this window's own
//   fields. The listener sits on the document, so a chord typed into the chat
//   box would otherwise fire the window's action *and* be eaten before the
//   field saw it — the same document-scoped trap `ViewInput` has, which is why
//   both read the same {@link isLocalTextTarget}.
//
// The bindings live in `localStorage`, which every window of the app shares:
// a change made in settings reaches an open view window as a `storage` event,
// and the view window hands the new chords to the keyboard grab (ADR 0107),
// which leaves exactly those chords to this window and sends every other one
// to the host.

import { IS_MAC } from './platform';
import { isLocalTextTarget } from './view-window';

/** One thing the operator can ask this window — not the host — to do. */
export type HotkeyAction =
  | 'toggle-fullscreen'
  | 'cycle-display-mode'
  | 'reset-view'
  | 'toggle-chat'
  | 'send-cad'
  | 'toggle-toolbar'
  | 'toggle-keyboard-grab'
  | 'toggle-stats';

/** Every action, in the order the settings list them. */
export const HOTKEY_ACTIONS: readonly HotkeyAction[] = [
  'toggle-fullscreen',
  'cycle-display-mode',
  'reset-view',
  'toggle-chat',
  'send-cad',
  'toggle-toolbar',
  'toggle-keyboard-grab',
  'toggle-stats',
];

/**
 * One chord: a physical key (`KeyboardEvent.code`, so a non-QWERTY layout
 * still matches) and exactly the modifiers held with it.
 */
export interface Chord {
  readonly code: string;
  readonly ctrl: boolean;
  readonly alt: boolean;
  readonly shift: boolean;
  readonly meta: boolean;
}

export type HotkeyBindings = Readonly<Record<HotkeyAction, Chord>>;

/** Where the operator's own bindings are kept: only the ones they changed. */
export const HOTKEYS_STORAGE_KEY = 'lumepeer.hotkeys';

const DEFAULT_KEYS: Readonly<Record<HotkeyAction, string>> = {
  'toggle-fullscreen': 'Enter',
  'cycle-display-mode': 'KeyM',
  'reset-view': 'Digit0',
  'toggle-chat': 'KeyC',
  'send-cad': 'End',
  'toggle-toolbar': 'KeyH',
  'toggle-keyboard-grab': 'KeyK',
  'toggle-stats': 'KeyS',
};

/** `Ctrl+Alt` and the action's key; `⌃⌥` on a Mac, which is the same two keys. */
export function defaultBindings(): HotkeyBindings {
  const bindings = {} as Record<HotkeyAction, Chord>;
  for (const action of HOTKEY_ACTIONS) {
    bindings[action] = { code: DEFAULT_KEYS[action], ctrl: true, alt: true, shift: false, meta: false };
  }
  return bindings;
}

/**
 * Windows virtual-key codes of every key a chord may use, which is also the
 * list of keys a chord may use at all. The keyboard grab reads chords in these
 * terms (`crates/guestkeys`), so a key missing here is a key it could not
 * leave to this window.
 */
const VIRTUAL_KEYS: Readonly<Record<string, number>> = (() => {
  const keys: Record<string, number> = {
    Enter: 0x0d,
    Space: 0x20,
    Backspace: 0x08,
    Insert: 0x2d,
    Delete: 0x2e,
    Home: 0x24,
    End: 0x23,
    PageUp: 0x21,
    PageDown: 0x22,
    ArrowLeft: 0x25,
    ArrowUp: 0x26,
    ArrowRight: 0x27,
    ArrowDown: 0x28,
    Semicolon: 0xba,
    Equal: 0xbb,
    Comma: 0xbc,
    Minus: 0xbd,
    Period: 0xbe,
    Slash: 0xbf,
    Backquote: 0xc0,
    BracketLeft: 0xdb,
    Backslash: 0xdc,
    BracketRight: 0xdd,
    Quote: 0xde,
  };
  for (let i = 0; i < 26; i += 1) {
    keys[`Key${String.fromCharCode(65 + i)}`] = 0x41 + i;
  }
  for (let i = 0; i < 10; i += 1) {
    keys[`Digit${i}`] = 0x30 + i;
  }
  for (let i = 1; i <= 12; i += 1) {
    keys[`F${i}`] = 0x6f + i;
  }
  return keys;
})();

/** The Windows virtual-key code of `code`, or `null` for a key a chord may not use. */
export function virtualKeyOf(code: string): number | null {
  return VIRTUAL_KEYS[code] ?? null;
}

/** Why a chord cannot be a binding. */
export type ChordProblem =
  /** It holds neither `Ctrl` nor `Alt`, or holds `Win` off a Mac. */
  | 'modifier'
  /** The key is one a chord may not use (`Escape`, `Tab`, a modifier...). */
  | 'key'
  /** The system acts on it before any window: `Ctrl+Alt+Del`, `Ctrl+Alt+F1`. */
  | 'reserved';

/** What is wrong with `chord` as a binding, or `null` when nothing is. */
export function chordProblem(chord: Chord, mac: boolean = IS_MAC): ChordProblem | null {
  if (!chord.ctrl && !chord.alt) {
    return 'modifier';
  }
  if (chord.meta && !mac) {
    return 'modifier';
  }
  if (virtualKeyOf(chord.code) === null) {
    return 'key';
  }
  if (!mac && chord.ctrl && chord.alt) {
    // The Secure Attention Sequence, and the Linux console switch.
    if (chord.code === 'Delete' || /^F\d+$/.test(chord.code)) {
      return 'reserved';
    }
  }
  return null;
}

/** Whether two chords are the same keys. */
export function sameChord(a: Chord, b: Chord): boolean {
  return (
    a.code === b.code &&
    a.ctrl === b.ctrl &&
    a.alt === b.alt &&
    a.shift === b.shift &&
    a.meta === b.meta
  );
}

/** The other action `chord` is already bound to, or `null`. */
export function conflictOf(
  bindings: HotkeyBindings,
  action: HotkeyAction,
  chord: Chord,
): HotkeyAction | null {
  return HOTKEY_ACTIONS.find((other) => other !== action && sameChord(bindings[other], chord)) ?? null;
}

/** The chord a key press makes, or `null` while only modifiers are down. */
export function chordOf(event: KeyboardEvent): Chord | null {
  if (/^(Control|Alt|Shift|Meta|OS)(Left|Right)?$/.test(event.code) || event.code === '') {
    return null;
  }
  return {
    code: event.code,
    ctrl: event.ctrlKey,
    alt: event.altKey,
    shift: event.shiftKey,
    meta: event.metaKey,
  };
}

function isChord(value: unknown): value is Chord {
  if (typeof value !== 'object' || value === null) {
    return false;
  }
  const chord = value as Record<string, unknown>;
  return (
    typeof chord.code === 'string' &&
    typeof chord.ctrl === 'boolean' &&
    typeof chord.alt === 'boolean' &&
    typeof chord.shift === 'boolean' &&
    typeof chord.meta === 'boolean'
  );
}

function readOverrides(): Partial<Record<HotkeyAction, Chord>> {
  try {
    const raw = localStorage.getItem(HOTKEYS_STORAGE_KEY);
    if (!raw) {
      return {};
    }
    const parsed: unknown = JSON.parse(raw);
    if (typeof parsed !== 'object' || parsed === null) {
      return {};
    }
    const overrides: Partial<Record<HotkeyAction, Chord>> = {};
    for (const action of HOTKEY_ACTIONS) {
      const chord = (parsed as Record<string, unknown>)[action];
      if (isChord(chord)) {
        overrides[action] = {
          code: chord.code,
          ctrl: chord.ctrl,
          alt: chord.alt,
          shift: chord.shift,
          meta: chord.meta,
        };
      }
    }
    return overrides;
  } catch {
    // Unreadable storage or a hand-edited value: the defaults still work.
    return {};
  }
}

/**
 * The bindings in force: the defaults, with every stored change that is still
 * a valid chord and collides with nothing laid over them.
 */
export function loadBindings(mac: boolean = IS_MAC): HotkeyBindings {
  const bindings = { ...defaultBindings() } as Record<HotkeyAction, Chord>;
  const overrides = readOverrides();
  for (const action of HOTKEY_ACTIONS) {
    const chord = overrides[action];
    if (chord && chordProblem(chord, mac) === null) {
      bindings[action] = chord;
    }
  }
  // A collision can only come from storage edited by something other than
  // the settings screen. The action that kept its default wins; the other
  // falls back to its own default rather than sharing a chord.
  for (const action of HOTKEY_ACTIONS) {
    if (overrides[action] && conflictOf(bindings, action, bindings[action]) !== null) {
      bindings[action] = defaultBindings()[action];
    }
  }
  return bindings;
}

/** Stores `bindings`, keeping only what differs from the defaults. */
export function saveBindings(bindings: HotkeyBindings): void {
  const defaults = defaultBindings();
  const changed: Partial<Record<HotkeyAction, Chord>> = {};
  for (const action of HOTKEY_ACTIONS) {
    if (!sameChord(bindings[action], defaults[action])) {
      changed[action] = bindings[action];
    }
  }
  try {
    if (Object.keys(changed).length === 0) {
      localStorage.removeItem(HOTKEYS_STORAGE_KEY);
    } else {
      localStorage.setItem(HOTKEYS_STORAGE_KEY, JSON.stringify(changed));
    }
  } catch {
    // Nothing to recover: the change applies to nothing until storage works.
  }
}

/** Whether every action is on its default chord. */
export function areDefaultBindings(bindings: HotkeyBindings): boolean {
  const defaults = defaultBindings();
  return HOTKEY_ACTIONS.every((action) => sameChord(bindings[action], defaults[action]));
}

const KEY_NAMES: Readonly<Record<string, readonly [pc: string, mac: string]>> = {
  Enter: ['Enter', '↩'],
  Space: ['Space', 'Space'],
  Backspace: ['Backspace', '⌫'],
  Insert: ['Ins', 'Ins'],
  Delete: ['Del', '⌦'],
  Home: ['Home', '↖'],
  End: ['End', '↘'],
  PageUp: ['PgUp', '⇞'],
  PageDown: ['PgDn', '⇟'],
  ArrowLeft: ['←', '←'],
  ArrowUp: ['↑', '↑'],
  ArrowRight: ['→', '→'],
  ArrowDown: ['↓', '↓'],
  Semicolon: [';', ';'],
  Equal: ['=', '='],
  Comma: [',', ','],
  Minus: ['-', '-'],
  Period: ['.', '.'],
  Slash: ['/', '/'],
  Backquote: ['`', '`'],
  BracketLeft: ['[', '['],
  Backslash: ['\\', '\\'],
  BracketRight: [']', ']'],
  Quote: ["'", "'"],
};

/** The printable name of one key, as a keycap says it. */
function keyName(code: string, mac: boolean): string {
  const named = KEY_NAMES[code];
  if (named) {
    return mac ? named[1] : named[0];
  }
  if (code.startsWith('Key')) {
    return code.slice('Key'.length);
  }
  if (code.startsWith('Digit')) {
    return code.slice('Digit'.length);
  }
  return code;
}

/**
 * How a chord is written: `Ctrl+Alt+Enter`, or the way macOS menus write it,
 * `⌃⌥↩`, on a Mac.
 */
export function chordLabel(chord: Chord, mac: boolean = IS_MAC): string {
  const key = keyName(chord.code, mac);
  if (mac) {
    return `${chord.ctrl ? '⌃' : ''}${chord.alt ? '⌥' : ''}${chord.shift ? '⇧' : ''}${chord.meta ? '⌘' : ''}${key}`;
  }
  const parts: string[] = [];
  if (chord.ctrl) {
    parts.push('Ctrl');
  }
  if (chord.alt) {
    parts.push('Alt');
  }
  if (chord.shift) {
    parts.push('Shift');
  }
  if (chord.meta) {
    parts.push('Win');
  }
  parts.push(key);
  return parts.join('+');
}

/**
 * The action this event asks for, or `null` when it is not one of ours.
 *
 * Exact match only, and never under `AltGr`: anything else belongs to the
 * remote machine.
 */
export function matchHotkey(
  event: KeyboardEvent,
  bindings: HotkeyBindings,
  mac: boolean = IS_MAC,
): HotkeyAction | null {
  if (!mac && typeof event.getModifierState === 'function' && event.getModifierState('AltGraph')) {
    return null;
  }
  const pressed = chordOf(event);
  if (!pressed) {
    return null;
  }
  return HOTKEY_ACTIONS.find((action) => sameChord(bindings[action], pressed)) ?? null;
}

/** One chord as the keyboard grab takes it (`view_keyboard_grab`'s `local_chords`). */
export interface LocalChordDto {
  virtual_key: number;
  ctrl: boolean;
  alt: boolean;
  shift: boolean;
  meta: boolean;
}

/** The bindings as the keyboard grab has to leave them to this window. */
export function localChords(bindings: HotkeyBindings): LocalChordDto[] {
  const chords: LocalChordDto[] = [];
  for (const action of HOTKEY_ACTIONS) {
    const chord = bindings[action];
    const virtualKey = virtualKeyOf(chord.code);
    if (virtualKey !== null) {
      chords.push({
        virtual_key: virtualKey,
        ctrl: chord.ctrl,
        alt: chord.alt,
        shift: chord.shift,
        meta: chord.meta,
      });
    }
  }
  return chords;
}

/**
 * Calls `listener` with the new bindings whenever another window — the
 * settings screen — changes them. Returns a teardown.
 */
export function onBindingsChange(listener: (bindings: HotkeyBindings) => void): () => void {
  const onStorage = (event: StorageEvent): void => {
    if (event.key === HOTKEYS_STORAGE_KEY || event.key === null) {
      listener(loadBindings());
    }
  };
  window.addEventListener('storage', onStorage);
  return () => window.removeEventListener('storage', onStorage);
}

/** What the window does when a chord matches. */
export type HotkeyHandlers = Partial<Record<HotkeyAction, () => void>>;

/**
 * Installs the hotkey listener on `target`, ahead of the input forwarder.
 *
 * Registered in the capture phase so a matched chord is marked before
 * `ViewInput`'s own bubbling listener sees it: the forwarder then skips it
 * because it is already `defaultPrevented`. `bindings` is read on every key,
 * so a change made in settings applies without reinstalling. Returns a
 * teardown.
 */
export function installHotkeys(
  target: EventTarget,
  handlers: HotkeyHandlers,
  bindings: () => HotkeyBindings = () => loadBindings(),
): () => void {
  const onKeyDown = (event: Event): void => {
    if (isLocalTextTarget(event.target)) {
      return;
    }
    const action = matchHotkey(event as KeyboardEvent, bindings());
    if (!action) {
      return;
    }
    const handler = handlers[action];
    if (!handler) {
      return;
    }
    event.preventDefault();
    handler();
  };
  target.addEventListener('keydown', onKeyDown, true);
  return () => target.removeEventListener('keydown', onKeyDown, true);
}
