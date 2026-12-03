// The Shortcuts tab of the settings screen (ADR 0174).
//
// Lists the remote-screen window's hotkeys and lets the operator press a new
// chord for any of them. The rules for what may be a chord live in
// `view-hotkeys.ts`; this module only asks them and says no in words.
//
// Pure render function plus module state, the same shape as the other panels
// the settings screen hosts.

import { html, type TemplateResult } from 'lit-html';

import { t, type Locale, type TranslationKey } from './i18n';
import { IS_MAC } from './platform';
import {
  HOTKEY_ACTIONS,
  areDefaultBindings,
  chordLabel,
  chordOf,
  chordProblem,
  conflictOf,
  defaultBindings,
  loadBindings,
  saveBindings,
  type HotkeyAction,
  type HotkeyBindings,
} from './view-hotkeys';

/** The row waiting for a new chord, if any. */
let capturing: HotkeyAction | null = null;
/** What was wrong with the last chord pressed, and for which row. */
let problem: { action: HotkeyAction; text: string } | null = null;

/** Test seam: drops the capture state between cases. */
export function resetShortcutSettings(): void {
  capturing = null;
  problem = null;
}

function actionLabel(locale: Locale, action: HotkeyAction): string {
  return t(locale, `toolbar.hotkey.${action}` as TranslationKey);
}

/** Why `chord` was refused, in words, or `null` when it was taken. */
function tryBind(
  locale: Locale,
  bindings: HotkeyBindings,
  action: HotkeyAction,
  event: KeyboardEvent,
  mac: boolean,
): string | null | 'waiting' {
  const chord = chordOf(event);
  if (!chord) {
    // Only modifiers so far: the chord is not finished.
    return 'waiting';
  }
  switch (chordProblem(chord, mac)) {
    case 'modifier':
      return t(locale, mac ? 'shortcuts.error.modifierMac' : 'shortcuts.error.modifier');
    case 'key':
      return t(locale, 'shortcuts.error.key');
    case 'reserved':
      return t(locale, 'shortcuts.error.reserved');
    case null:
      break;
  }
  const other = conflictOf(bindings, action, chord);
  if (other) {
    return t(locale, 'shortcuts.error.taken', actionLabel(locale, other));
  }
  saveBindings({ ...bindings, [action]: chord });
  return null;
}

/**
 * The Shortcuts tab. `onChange` re-renders the settings screen after a
 * capture starts, ends or is refused.
 */
export function shortcutSettings(
  locale: Locale,
  onChange: () => void,
  mac: boolean = IS_MAC,
): TemplateResult {
  const bindings = loadBindings(mac);
  const stopCapture = (): void => {
    if (capturing !== null) {
      capturing = null;
      onChange();
    }
  };
  return html`
    <section class="settings-group shortcuts" aria-labelledby="shortcuts-heading" data-testid="shortcut-settings">
      <h3 id="shortcuts-heading">${t(locale, 'toolbar.hotkeys')}</h3>
      <p class="setting-note shortcuts-lead">${t(locale, 'shortcuts.lead')}</p>
      ${HOTKEY_ACTIONS.map((action) => {
        const label = actionLabel(locale, action);
        const isCapturing = capturing === action;
        const error = problem?.action === action ? problem.text : null;
        return html`
          <div class="setting-row">
            <span class="setting-text">
              <span class="setting-label" id=${`shortcut-label-${action}`}>${label}</span>
              ${error
                ? html`<span
                    class="setting-note system-error"
                    role="alert"
                    id=${`shortcut-error-${action}`}
                    data-testid=${`shortcut-error-${action}`}
                    >${error}</span
                  >`
                : ''}
            </span>
            <button
              type="button"
              class=${isCapturing ? 'btn shortcut-key is-capturing' : 'btn shortcut-key'}
              data-testid=${`shortcut-${action}`}
              aria-label=${t(locale, 'shortcuts.change', label)}
              aria-describedby=${error ? `shortcut-error-${action}` : `shortcut-label-${action}`}
              @click=${(event: Event) => {
                capturing = action;
                problem = null;
                onChange();
                (event.currentTarget as HTMLElement).focus();
              }}
              @blur=${stopCapture}
              @keydown=${(event: KeyboardEvent) => {
                if (capturing !== action) {
                  return;
                }
                const bare = !event.ctrlKey && !event.altKey && !event.shiftKey && !event.metaKey;
                if (bare && event.key === 'Tab') {
                  // Leaving the row is not a chord; the blur ends the capture.
                  return;
                }
                // Nothing pressed here may reach the settings screen, whose
                // own Escape closes it, or anything behind it.
                event.preventDefault();
                event.stopPropagation();
                if (bare && event.key === 'Escape') {
                  capturing = null;
                  onChange();
                  return;
                }
                const outcome = tryBind(locale, bindings, action, event, mac);
                if (outcome === 'waiting') {
                  return;
                }
                capturing = null;
                problem = outcome === null ? null : { action, text: outcome };
                onChange();
              }}
            >
              ${isCapturing
                ? t(locale, 'shortcuts.press')
                : html`<kbd>${chordLabel(bindings[action], mac)}</kbd>`}
            </button>
          </div>
        `;
      })}
      ${areDefaultBindings(bindings)
        ? ''
        : html`<div class="setting-row shortcuts-reset">
            <button
              type="button"
              class="btn"
              data-testid="shortcuts-reset"
              @click=${() => {
                saveBindings(defaultBindings());
                capturing = null;
                problem = null;
                onChange();
              }}
            >
              ${t(locale, 'shortcuts.reset')}
            </button>
          </div>`}
    </section>
  `;
}
