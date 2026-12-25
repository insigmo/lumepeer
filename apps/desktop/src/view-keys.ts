// The keys a finger has no keyboard for (ADR 0196): modifiers, Escape, Tab,
// arrows and function keys in a row under the remote picture, and a field that
// brings up the device's own keyboard and passes what it types to the host.
//
// Everything leaves through the same `press` messages a real keyboard uses.
// Nothing here is a grant: `live` says whether the session may send input, and
// the host checks every message again.

import { html, render, type TemplateResult } from 'lit-html';

import type { Locale } from './i18n';
import { t } from './i18n';
import { KEYBOARD_ICON } from './icons';
import {
  evdevOfCode,
  logicalOfKey,
  MODIFIER_ALT,
  MODIFIER_CTRL,
  MODIFIER_META,
  MODIFIER_SHIFT,
  type InputSink,
} from './view-window';

/** One key as the wire names it, and what is printed on it here. */
export interface BarKey {
  /** What is on the key cap: names on real keyboards, so not translated. */
  label: string;
  /** The name read out for a cap that is only a symbol. */
  name: string;
  /** `KeyboardEvent.key` and `.code` of the same key on a real keyboard. */
  key: string;
  code: string;
}

/** A key that can be held for the next one. */
export interface ModifierKey extends BarKey {
  bit: number;
}

/**
 * The modifiers of the host's own keyboard, in the order it has them.
 *
 * The same four positions everywhere; only the caps differ, and a person at a
 * Mac looks for ⌘ and not for "Win". A host that has not said what it runs is
 * given the PC's names.
 */
export function modifierKeysFor(os: string | null): readonly ModifierKey[] {
  const key = (label: string, name: string, of: string, code: string, bit: number): ModifierKey => ({
    label,
    name,
    key: of,
    code,
    bit,
  });
  if (os === 'macos') {
    return [
      key('⌘', 'Command', 'Meta', 'MetaLeft', MODIFIER_META),
      key('⌥', 'Option', 'Alt', 'AltLeft', MODIFIER_ALT),
      key('⌃', 'Control', 'Control', 'ControlLeft', MODIFIER_CTRL),
      key('⇧', 'Shift', 'Shift', 'ShiftLeft', MODIFIER_SHIFT),
    ];
  }
  const meta = os === 'linux' ? 'Super' : 'Win';
  return [
    key('Ctrl', 'Ctrl', 'Control', 'ControlLeft', MODIFIER_CTRL),
    key(meta, meta, 'Meta', 'MetaLeft', MODIFIER_META),
    key('Alt', 'Alt', 'Alt', 'AltLeft', MODIFIER_ALT),
    key('Shift', 'Shift', 'Shift', 'ShiftLeft', MODIFIER_SHIFT),
  ];
}

const named = (label: string, code: string, name = label): BarKey => ({
  label,
  name,
  key: code,
  code,
});

/** The keys always in the row. */
const MAIN_KEYS: readonly BarKey[] = [
  named('Esc', 'Escape'),
  named('Tab', 'Tab'),
  named('←', 'ArrowLeft', 'Left'),
  named('↑', 'ArrowUp', 'Up'),
  named('↓', 'ArrowDown', 'Down'),
  named('→', 'ArrowRight', 'Right'),
];

/** The second row, shown on request. */
const MORE_KEYS: readonly BarKey[] = [
  ...Array.from({ length: 12 }, (_, index) => named(`F${index + 1}`, `F${index + 1}`)),
  named('Home', 'Home'),
  named('End', 'End'),
  named('PgUp', 'PageUp'),
  named('PgDn', 'PageDown'),
  named('Del', 'Delete'),
  named('Ins', 'Insert'),
];

const US_KEYS: Readonly<Record<string, string>> = {
  ' ': 'Space',
  '-': 'Minus',
  '=': 'Equal',
  '[': 'BracketLeft',
  ']': 'BracketRight',
  ';': 'Semicolon',
  "'": 'Quote',
  '`': 'Backquote',
  '\\': 'Backslash',
  ',': 'Comma',
  '.': 'Period',
  '/': 'Slash',
};

/** The Russian layout and what is on the same keys of a US one. */
const RUSSIAN = 'йцукенгшщзхъфывапролджэячсмитьбю';
const RUSSIAN_AS_US = "qwertyuiop[]asdfghjkl;'zxcvbnm,.";

/**
 * Where `character` sits on the keyboard, as a `KeyboardEvent.code`, or `''`.
 *
 * An on-screen keyboard types characters and has no positions, while a chord
 * is a position: the host presses the key a shortcut listens for only when it
 * is told which one (ADR 0065). The Russian letters are here for the same
 * reason `event.code` is used elsewhere: Ctrl with the key that has C on it
 * copies whichever layout is on.
 */
export function codeOfCharacter(character: string): string {
  const lower = character.toLowerCase();
  const russian = RUSSIAN.indexOf(lower);
  const us = russian >= 0 ? RUSSIAN_AS_US.charAt(russian) : lower;
  if (/^[a-z]$/.test(us)) {
    return `Key${us.toUpperCase()}`;
  }
  if (/^[0-9]$/.test(us)) {
    return `Digit${us}`;
  }
  return US_KEYS[us] ?? '';
}

/** What turned `before` into `after`: characters taken off the end, then added. */
export function textDelta(before: string, after: string): { removed: number; added: string[] } {
  const from = [...before];
  const to = [...after];
  let same = 0;
  while (same < from.length && same < to.length && from[same] === to[same]) {
    same += 1;
  }
  return { removed: from.length - same, added: to.slice(same) };
}

/**
 * What the field holds while nobody is typing. A keyboard asked to delete from
 * an empty field says nothing at all, so there is always one character to take
 * away: a zero-width space, which is never sent.
 */
const REST = '\u200b';

/**
 * How much a window grows, at least, when the device's keyboard folds away. A
 * row of suggestions that comes and goes above the keys is less.
 */
const KEYBOARD_MIN_PX = 120;

/** `armed` lets go after the next key or click; `locked` stays until tapped. */
type Hold = 'armed' | 'locked';

/** The row of keys of one view window. */
export class KeyBar {
  private readonly holds = new Map<string, Hold>();
  private more = false;
  private typed = REST;
  private os: string | null = null;
  /** Whether the keyboard came up for a text field of the host (ADR 0211). */
  private summoned = false;
  /** Whether the row came up with it, and is to go with it. */
  private broughtRow = false;
  /** The window at its smallest since the keyboard was asked for. */
  private tight: { width: number; height: number } | null = null;
  private readonly field: HTMLTextAreaElement;

  constructor(
    private readonly container: HTMLElement,
    private readonly sink: InputSink,
    private readonly locale: Locale,
    /** Whether the session's `input` grant is live. Read before every send. */
    private readonly live: () => boolean,
  ) {
    const field = container.ownerDocument.createElement('textarea');
    field.className = 'keys-field';
    field.setAttribute('aria-label', t(locale, 'keys.keyboard'));
    // What is typed is for the other machine: this device's keyboard must not
    // correct it, capitalize it or remember it.
    field.setAttribute('autocapitalize', 'none');
    field.setAttribute('autocomplete', 'off');
    field.setAttribute('autocorrect', 'off');
    field.spellcheck = false;
    field.tabIndex = -1;
    field.value = REST;
    field.addEventListener('input', (event) => this.onInput(event as InputEvent));
    field.addEventListener('compositionend', () => this.rest());
    field.addEventListener('keydown', (event) => this.onKeyDown(event));
    this.field = field;
    this.draw();
  }

  get visible(): boolean {
    return !this.container.hidden;
  }

  /** Shows or hides the row; hiding it lets go of everything it holds. */
  toggle(): boolean {
    this.container.hidden = !this.container.hidden;
    this.broughtRow = false;
    if (this.container.hidden) {
      this.releaseAll();
      this.field.blur();
    }
    this.draw();
    return this.visible;
  }

  /** Whether the device's keyboard is asked for. */
  get typing(): boolean {
    return this.container.ownerDocument.activeElement === this.field;
  }

  /** Asks for the device's keyboard, with the row above it, or folds it away. */
  toggleKeyboard(): void {
    this.summoned = false;
    if (this.typing) {
      this.foldKeyboard();
    } else {
      this.raiseKeyboard();
    }
  }

  /**
   * The host says whether the last click left its focus in a text field
   * (ADR 0211). A keyboard that came up for one goes when the next click leaves
   * it; one a person asked for stays until they fold it away.
   */
  hostTextField(focused: boolean): void {
    if (focused) {
      if (!this.typing && this.live()) {
        this.summoned = true;
        this.raiseKeyboard();
      }
    } else if (this.summoned) {
      this.foldKeyboard();
    }
  }

  /**
   * The window has this size now. A device folds its keyboard away without a
   * word to the page and leaves the focus where it was, so that asking again
   * would do nothing: that the window grew back is all there is to see.
   */
  resized(width: number, height: number): void {
    if (!this.typing) {
      return;
    }
    if (this.tight?.width !== width || height < this.tight.height) {
      this.tight = { width, height };
    } else if (height - this.tight.height > KEYBOARD_MIN_PX) {
      this.foldKeyboard();
    }
  }

  private raiseKeyboard(): void {
    if (this.container.hidden) {
      this.toggle();
      this.broughtRow = true;
    }
    this.tight = null;
    this.rest();
    this.field.focus();
  }

  private foldKeyboard(): void {
    this.summoned = false;
    this.field.blur();
    if (this.broughtRow) {
      this.toggle();
    }
  }

  /** The system the host runs, which decides what the modifiers are called. */
  setHostOs(os: string | null): void {
    if (os !== this.os) {
      this.releaseAll();
      this.os = os;
      this.draw();
    }
  }

  /** The bits of everything held, for the pointer messages sent meanwhile. */
  modifiers(): number {
    return modifierKeysFor(this.os)
      .filter((key) => this.holds.has(key.code))
      .reduce((bits, key) => bits | key.bit, 0);
  }

  /** One key or click has happened: what was armed for it lets go. */
  used(): void {
    this.releaseWhere((hold) => hold === 'armed');
  }

  /** Lets go of every key, locked ones too. */
  releaseAll(): void {
    this.releaseWhere(() => true);
  }

  private releaseWhere(which: (hold: Hold) => boolean): void {
    let changed = false;
    for (const key of modifierKeysFor(this.os)) {
      const hold = this.holds.get(key.code);
      if (hold && which(hold)) {
        this.holds.delete(key.code);
        // Sent whether or not the grant is still there: a key left down over
        // there turns everything typed next into a shortcut, and a host that
        // took the grant back drops this like any other input.
        this.send(key.key, key.code, false);
        changed = true;
      }
    }
    if (changed) {
      this.draw();
    }
  }

  private send(key: string, code: string, pressed: boolean): void {
    this.sink.press(logicalOfKey(key) ?? 0, evdevOfCode(code), this.modifiers(), pressed);
  }

  /** Off, armed, locked, off. The key goes down on the host at the first tap. */
  private tapModifier(key: ModifierKey): void {
    if (!this.live()) {
      return;
    }
    const hold = this.holds.get(key.code);
    if (hold === undefined) {
      this.holds.set(key.code, 'armed');
      this.send(key.key, key.code, true);
    } else if (hold === 'armed') {
      this.holds.set(key.code, 'locked');
    } else {
      this.holds.delete(key.code);
      this.send(key.key, key.code, false);
    }
    this.draw();
  }

  /** Presses and lets go of one key, with whatever is held. */
  private tap(key: string, code: string): void {
    if (!this.live()) {
      return;
    }
    this.send(key, code, true);
    this.send(key, code, false);
    this.used();
  }

  private type(character: string): void {
    if (character === REST) {
      return;
    }
    if (character === '\n') {
      this.tap('Enter', 'Enter');
      return;
    }
    // With a modifier held it is a shortcut and goes by position; without one
    // it is text and goes as the character, whatever the host's layout is.
    this.tap(character, this.holds.size > 0 ? codeOfCharacter(character) : '');
  }

  private onInput(event: InputEvent): void {
    const { removed, added } = textDelta(this.typed, this.field.value);
    this.typed = this.field.value;
    for (let count = 0; count < removed; count += 1) {
      this.tap('Backspace', 'Backspace');
    }
    for (const character of added) {
      this.type(character);
    }
    // Not in the middle of a word the keyboard is still composing: changing
    // the field under it makes it repeat or drop what it had.
    if (!event.isComposing) {
      this.rest();
    }
  }

  private rest(): void {
    this.field.value = REST;
    this.typed = REST;
    this.field.setSelectionRange(REST.length, REST.length);
  }

  /** The keys of a device keyboard that leave no text in the field. */
  private onKeyDown(event: KeyboardEvent): void {
    const [known] = [...MAIN_KEYS, ...MORE_KEYS].filter((key) => key.key === event.key);
    if (known) {
      event.preventDefault();
      this.tap(known.key, known.code);
    }
  }

  private button(key: BarKey, pressed: Hold | undefined, act: () => void): TemplateResult {
    return html`<button
      type="button"
      class="keys-btn ${pressed ? `is-${pressed}` : ''}"
      data-testid="key-${key.code}"
      aria-label=${key.name}
      aria-pressed=${pressed ? 'true' : 'false'}
      @click=${act}
    >
      ${key.label}
    </button>`;
  }

  private draw(): void {
    // A press on a key must not take the focus from the field, or the device's
    // keyboard would fold away on every one of them.
    const keepFocus = (event: Event): void => event.preventDefault();
    render(
      html`
        ${this.more
          ? html`<div class="keys-row" data-testid="keys-more-row" @mousedown=${keepFocus}>
              ${MORE_KEYS.map((key) =>
                this.button(key, undefined, () => this.tap(key.key, key.code)),
              )}
            </div>`
          : html``}
        <div
          class="keys-row"
          role="toolbar"
          aria-label=${t(this.locale, 'toolbar.keys')}
          @mousedown=${keepFocus}
        >
          <button
            type="button"
            class="keys-btn"
            data-testid="keys-keyboard"
            aria-label=${t(this.locale, 'keys.keyboard')}
            title=${t(this.locale, 'keys.keyboard')}
            @click=${() => this.toggleKeyboard()}
          >
            ${KEYBOARD_ICON}
          </button>
          ${modifierKeysFor(this.os).map((key) =>
            this.button(key, this.holds.get(key.code), () => this.tapModifier(key)),
          )}
          ${MAIN_KEYS.map((key) =>
            this.button(key, undefined, () => this.tap(key.key, key.code)),
          )}
          <button
            type="button"
            class="keys-btn ${this.more ? 'is-armed' : ''}"
            data-testid="keys-more"
            aria-label=${t(this.locale, 'keys.more')}
            title=${t(this.locale, 'keys.more')}
            aria-expanded=${this.more ? 'true' : 'false'}
            @click=${() => {
              this.more = !this.more;
              this.draw();
            }}
          >
            Fn
          </button>
        </div>
        ${this.field}
      `,
      this.container,
    );
  }
}
