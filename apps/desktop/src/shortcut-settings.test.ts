// The Shortcuts tab of the settings screen (ADR 0174).

import { render } from 'lit-html';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

import { t } from './i18n';
import { resetShortcutSettings, shortcutSettings } from './shortcut-settings';
import { HOTKEY_ACTIONS, HOTKEYS_STORAGE_KEY, loadBindings } from './view-hotkeys';

let container: HTMLElement;
let draws = 0;

function draw(): void {
  draws += 1;
  render(shortcutSettings('en', draw, false), container);
}

function key(testId: string): HTMLButtonElement {
  const button = container.querySelector<HTMLButtonElement>(`[data-testid="${testId}"]`);
  if (!button) {
    throw new Error(`no ${testId}`);
  }
  return button;
}

function press(target: HTMLElement, init: KeyboardEventInit): KeyboardEvent {
  const event = new KeyboardEvent('keydown', { bubbles: true, cancelable: true, ...init });
  target.dispatchEvent(event);
  return event;
}

beforeEach(() => {
  localStorage.clear();
  resetShortcutSettings();
  container = document.createElement('div');
  document.body.appendChild(container);
  draws = 0;
  draw();
});

afterEach(() => {
  container.remove();
  localStorage.clear();
});

describe('shortcut settings', () => {
  it('lists every hotkey with its chord, and no reset while all are default', () => {
    for (const action of HOTKEY_ACTIONS) {
      expect(key(`shortcut-${action}`).textContent?.trim()).toMatch(/^Ctrl\+Alt\+/);
    }
    expect(key('shortcut-toggle-fullscreen').textContent?.trim()).toBe('Ctrl+Alt+Enter');
    expect(container.querySelector('[data-testid="shortcuts-reset"]')).toBeNull();
  });

  it('takes the next chord pressed on a row and stores it', () => {
    const button = key('shortcut-toggle-chat');
    button.click();
    expect(key('shortcut-toggle-chat').textContent?.trim()).toBe(t('en', 'shortcuts.press'));

    // Modifiers alone do not finish the chord.
    press(button, { code: 'ControlLeft', key: 'Control', ctrlKey: true });
    expect(key('shortcut-toggle-chat').textContent?.trim()).toBe(t('en', 'shortcuts.press'));

    const chord = press(button, { code: 'KeyJ', key: 'j', ctrlKey: true, shiftKey: true });
    expect(chord.defaultPrevented).toBe(true);
    expect(key('shortcut-toggle-chat').textContent?.trim()).toBe('Ctrl+Shift+J');
    expect(loadBindings(false)['toggle-chat'].code).toBe('KeyJ');
    expect(localStorage.getItem(HOTKEYS_STORAGE_KEY)).not.toBeNull();
    expect(container.querySelector('[data-testid="shortcuts-reset"]')).not.toBeNull();
  });

  it('says why a chord was refused and keeps the old one', () => {
    const button = key('shortcut-toggle-chat');
    button.click();
    press(button, { code: 'KeyJ', key: 'j' });
    expect(container.querySelector('[data-testid="shortcut-error-toggle-chat"]')?.textContent).toBe(
      t('en', 'shortcuts.error.modifier'),
    );
    expect(loadBindings(false)['toggle-chat'].code).toBe('KeyC');

    button.click();
    press(button, { code: 'KeyS', key: 's', ctrlKey: true, altKey: true });
    expect(container.querySelector('[data-testid="shortcut-error-toggle-chat"]')?.textContent).toBe(
      t('en', 'shortcuts.error.taken', t('en', 'toolbar.hotkey.toggle-stats')),
    );
    expect(loadBindings(false)['toggle-chat'].code).toBe('KeyC');
  });

  it('cancels on Escape without letting it close the settings screen', () => {
    const outer = vi.fn();
    container.addEventListener('keydown', outer);
    const button = key('shortcut-toggle-chat');
    button.click();
    press(button, { code: 'Escape', key: 'Escape' });
    expect(outer).not.toHaveBeenCalled();
    expect(key('shortcut-toggle-chat').textContent?.trim()).toBe('Ctrl+Alt+C');
  });

  it('puts every chord back with one button', () => {
    const button = key('shortcut-toggle-chat');
    button.click();
    press(button, { code: 'KeyJ', key: 'j', ctrlKey: true, altKey: true });
    key('shortcuts-reset').click();
    expect(localStorage.getItem(HOTKEYS_STORAGE_KEY)).toBeNull();
    expect(key('shortcut-toggle-chat').textContent?.trim()).toBe('Ctrl+Alt+C');
    expect(container.querySelector('[data-testid="shortcuts-reset"]')).toBeNull();
  });

  it('does nothing with keys pressed on a row that is not waiting', () => {
    const event = press(key('shortcut-toggle-chat'), { code: 'KeyJ', key: 'j', ctrlKey: true, altKey: true });
    expect(event.defaultPrevented).toBe(false);
    expect(loadBindings(false)['toggle-chat'].code).toBe('KeyC');
    expect(draws).toBe(1);
  });
});
