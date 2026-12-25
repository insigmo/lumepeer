// The extra keys of a touch screen (ADR 0196): what each tap and each typed
// character sends, and that nothing stays held down on the host.
import { afterEach, beforeEach, describe, expect, it } from 'vitest';

import { codeOfCharacter, KeyBar, modifierKeysFor, textDelta } from './view-keys';
import { evdevOfCode, logicalOfKey } from './view-window';

let container: HTMLElement;
let sent: { logical: number; scancode: number; modifiers: number; pressed: boolean }[];
let live: boolean;
let bar: KeyBar;

const sink = {
  pointerMove(): void {},
  wheel(): void {},
  press(logical: number, scancode: number, modifiers: number, pressed: boolean): void {
    sent.push({ logical, scancode, modifiers, pressed });
  },
};

function tap(testid: string): void {
  const button = container.querySelector<HTMLButtonElement>(`[data-testid="${testid}"]`);
  if (!button) {
    throw new Error(`no ${testid}`);
  }
  button.click();
}

const field = (): HTMLTextAreaElement => {
  const found = container.querySelector('textarea');
  if (!found) {
    throw new Error('no field');
  }
  return found;
};

function input(value: string, isComposing = false): void {
  field().value = value;
  const event = new Event('input');
  Object.defineProperty(event, 'isComposing', { value: isComposing });
  field().dispatchEvent(event);
}

/** `Shift+ a+ a- Shift-`, by the code each scancode or character stands for. */
function log(): string[] {
  const names = ['ControlLeft', 'ShiftLeft', 'AltLeft', 'MetaLeft', 'Escape', 'KeyC', 'KeyV'];
  return sent.map(({ logical, scancode, pressed }) => {
    const name =
      scancode === 0
        ? String.fromCodePoint(logical)
        : (names.find((code) => evdevOfCode(code) === scancode) ?? String(scancode));
    return `${name}${pressed ? '+' : '-'}`;
  });
}

beforeEach(() => {
  sent = [];
  live = true;
  container = document.createElement('div');
  document.body.appendChild(container);
  bar = new KeyBar(container, sink, 'en', () => live);
});

afterEach(() => {
  container.remove();
});

describe('modifiers', () => {
  it('has the names of the host’s own keyboard', () => {
    const labels = (os: string | null): string[] => modifierKeysFor(os).map((key) => key.label);
    expect(labels('macos')).toEqual(['⌘', '⌥', '⌃', '⇧']);
    expect(labels('windows')).toEqual(['Ctrl', 'Win', 'Alt', 'Shift']);
    expect(labels('linux')).toEqual(['Ctrl', 'Super', 'Alt', 'Shift']);
    expect(labels(null)).toEqual(['Ctrl', 'Win', 'Alt', 'Shift']);
  });

  it('holds an armed key for exactly one more key', () => {
    tap('key-ControlLeft');
    expect(bar.modifiers()).toBe(2);
    tap('key-Escape');
    expect(log()).toEqual(['ControlLeft+', 'Escape+', 'Escape-', 'ControlLeft-']);
    expect(bar.modifiers()).toBe(0);
  });

  it('holds a locked key until it is tapped again', () => {
    tap('key-ControlLeft');
    tap('key-ControlLeft');
    tap('key-Escape');
    bar.used();
    expect(bar.modifiers()).toBe(2);
    tap('key-ControlLeft');
    expect(log().at(-1)).toBe('ControlLeft-');
    expect(bar.modifiers()).toBe(0);
  });

  it('lets go after a click, and when the row is put away', () => {
    tap('key-ShiftLeft');
    bar.used();
    expect(log()).toEqual(['ShiftLeft+', 'ShiftLeft-']);
    tap('key-AltLeft');
    tap('key-AltLeft');
    bar.toggle();
    expect(log().slice(2)).toEqual(['AltLeft+', 'AltLeft-']);
  });

  it('lets go before the names change under it', () => {
    tap('key-MetaLeft');
    bar.setHostOs('macos');
    expect(log()).toEqual(['MetaLeft+', 'MetaLeft-']);
  });
});

describe('typing', () => {
  it('sends characters as characters, and Enter as the key', () => {
    input('\u200bпa');
    input('\u200b\n');
    expect(sent.map(({ logical, scancode }) => [logical, scancode])).toEqual([
      ['п'.codePointAt(0), 0],
      ['п'.codePointAt(0), 0],
      ['a'.codePointAt(0), 0],
      ['a'.codePointAt(0), 0],
      [logicalOfKey('Enter'), evdevOfCode('Enter')],
      [logicalOfKey('Enter'), evdevOfCode('Enter')],
    ]);
  });

  it('sends a Backspace for a delete in what looks like an empty field', () => {
    input('');
    expect(sent).toHaveLength(2);
    expect(sent[0]?.scancode).toBe(evdevOfCode('Backspace'));
    // And again: the field is put back so there is always something to take.
    input('');
    expect(sent).toHaveLength(4);
  });

  it('follows a word the keyboard is still composing, and corrects it', () => {
    input('\u200bhe', true);
    input('\u200bhel', true);
    input('\u200bha', true);
    const typed = sent.filter((key) => key.pressed);
    expect(typed.map((key) => key.scancode || String.fromCodePoint(key.logical))).toEqual([
      'h',
      'e',
      'l',
      evdevOfCode('Backspace'),
      evdevOfCode('Backspace'),
      'a',
    ]);
  });

  it('presses the key and not the letter while a modifier is held', () => {
    tap('key-ControlLeft');
    input('\u200bс');
    expect(log()).toEqual(['ControlLeft+', 'KeyC+', 'KeyC-', 'ControlLeft-']);
  });

  it('knows where a character sits', () => {
    expect(codeOfCharacter('V')).toBe('KeyV');
    expect(codeOfCharacter('м')).toBe('KeyV');
    expect(codeOfCharacter('7')).toBe('Digit7');
    expect(codeOfCharacter('/')).toBe('Slash');
    expect(codeOfCharacter('漢')).toBe('');
  });

  it('finds the smallest change between two texts', () => {
    expect(textDelta('abc', 'abd')).toEqual({ removed: 1, added: ['d'] });
    expect(textDelta('', '👍')).toEqual({ removed: 0, added: ['👍'] });
  });
});

it('sends nothing while the input grant is withdrawn', () => {
  live = false;
  tap('key-ControlLeft');
  tap('key-Escape');
  input('\u200babc');
  expect(sent).toEqual([]);
});

it('shows the function keys only when asked', () => {
  expect(container.querySelector('[data-testid="key-F5"]')).toBeNull();
  tap('keys-more');
  tap('key-F5');
  expect(sent[0]?.scancode).toBe(evdevOfCode('F5'));
});

describe('the keyboard of the device', () => {
  beforeEach(() => {
    container.hidden = true;
  });

  it('comes up for a text field of the host, and goes when a click leaves it', () => {
    bar.hostTextField(true);
    expect(bar.typing).toBe(true);
    expect(bar.visible).toBe(true);
    bar.hostTextField(true);
    expect(bar.typing).toBe(true);
    bar.hostTextField(false);
    expect(bar.typing).toBe(false);
    expect(bar.visible).toBe(false);
  });

  it('leaves alone the row a person opened', () => {
    bar.toggle();
    bar.hostTextField(true);
    bar.hostTextField(false);
    expect(bar.typing).toBe(false);
    expect(bar.visible).toBe(true);
  });

  it('stays when a person asked for it, whatever the host has in focus', () => {
    bar.toggleKeyboard();
    bar.hostTextField(false);
    expect(bar.typing).toBe(true);
    bar.toggleKeyboard();
    expect(bar.typing).toBe(false);
    expect(bar.visible).toBe(false);
  });

  it('does not come up where this guest may not type', () => {
    live = false;
    bar.hostTextField(true);
    expect(bar.typing).toBe(false);
    expect(bar.visible).toBe(false);
  });

  it('can come up again after the device folded it away', () => {
    bar.hostTextField(true);
    bar.resized(400, 500);
    // A row of suggestions went away: the keyboard is still there.
    bar.resized(400, 540);
    expect(bar.typing).toBe(true);
    bar.resized(400, 850);
    expect(bar.typing).toBe(false);
    bar.hostTextField(true);
    expect(bar.typing).toBe(true);
  });

  it('stays through a turn of the device', () => {
    bar.hostTextField(true);
    bar.resized(850, 150);
    bar.resized(400, 500);
    expect(bar.typing).toBe(true);
  });
});
