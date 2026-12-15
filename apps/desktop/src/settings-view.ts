// Settings screen (docs/bugs/05-settings-window.md).
//
// A modal overlay over the main window rather than a second Tauri window
// (DECISIONS.md D9/"Решение: окно или оверлей"): cheap, needs nothing added
// to `capabilities/`, and the panels it hosts are unchanged — this module
// only decides where they render, never what they do.
//
// Pure render function plus module state (`open`, `onChange`), the same
// shape as `invite-view.ts` and `unattended-settings.ts`.

import { html, nothing, type TemplateResult } from 'lit-html';

import type { AddressBookEntry } from './address-book';
import { addressBook } from './address-book';
import type { AuditCommands } from './audit-log';
import { auditPanel } from './audit-log';
import { donatePanel } from './donate-panel';
import { inviteRefreshPanel } from './invite-view';
import { legalPanel } from './legal-panel';
import { macPermissionsSettingsRow } from './mac-permissions';
import type { Locale, TranslationKey } from './i18n';
import { t } from './i18n';
import type { RecordingEntry, RecordingsCommands } from './recordings';
import { recordingsPanel } from './recordings';
import type { SystemCommands } from './system-settings';
import { systemSettings, updateSettings } from './system-settings';
import type { UnattendedStatus } from './unattended-settings';
import { unattendedSettings } from './unattended-settings';
import { P, lucide } from './icons';
import { shortcutSettings } from './shortcut-settings';

/** The sections the panels are grouped into. */
export type SettingsTab = 'system' | 'access' | 'recordings' | 'shortcuts' | 'about';

/**
 * The tabs, in order, with the label key each one carries.
 *
 * A flat list of six panels had the address book, the unattended password,
 * invite revocation, recordings, the audit log and the system switches in one
 * scroll, which is what made finding any of them a hunt. The grouping is by
 * the question being answered: how this window looks and behaves, who this
 * machine lets in and how they prove it, what has been kept about sessions
 * that already happened, and which build this is (ADR 0117).
 *
 * `access` holds what used to be a separate Devices tab: the saved devices and
 * the unattended password are one subject read twice — which devices are
 * trusted, and what a trusted device must still prove — and splitting them
 * only decided which half an operator had to click past first.
 *
 * `shortcuts` is the remote-screen window's hotkeys, listed and changed here
 * rather than in that window's toolbar, where eight rows of chords crowded a
 * popover meant for a few switches (ADR 0174).
 */
const TABS: readonly { readonly id: SettingsTab; readonly label: TranslationKey }[] = [
  { id: 'system', label: 'settings.tab.system' },
  { id: 'access', label: 'settings.tab.access' },
  { id: 'recordings', label: 'settings.tab.recordings' },
  { id: 'shortcuts', label: 'settings.tab.shortcuts' },
  { id: 'about', label: 'settings.tab.about' },
];

/** One drawn glyph per section, in the stroke the rest of the chrome uses. */
const TAB_ICONS: Record<SettingsTab, TemplateResult> = {
  system: lucide(P.slidersHorizontal, undefined, 16),
  access: lucide(P.shieldCheck, undefined, 16),
  recordings: lucide(P.video, undefined, 16),
  shortcuts: lucide(P.keyboard, undefined, 16),
  about: lucide(P.info, undefined, 16),
};

let open = false;
/** Which section is showing. Reset on close, so opening starts predictably. */
let tab: SettingsTab = 'system';
let onChange: (() => void) | undefined;
/** The element to return focus to on close: whatever had focus when opened. */
let trigger: HTMLElement | null = null;
/** Bumped on every open, so the close button is focused once per open. */
let focusToken = 0;
let focusedToken = -1;

/** Lets main.ts re-render after this module's state changes. */
export function onSettingsStateChange(callback: () => void): void {
  onChange = callback;
}

function notify(): void {
  onChange?.();
}

/**
 * Opens the settings screen on `section`, remembering what to return focus to.
 * Already open, it only switches section: the sidebar's version line and its
 * update notice both land on About.
 */
export function openSettings(section: SettingsTab = 'system'): void {
  if (open) {
    selectTab(section);
    return;
  }
  trigger = document.activeElement instanceof HTMLElement ? document.activeElement : null;
  open = true;
  tab = section;
  focusToken += 1;
  notify();
}

/** Closes the settings screen and returns focus to the button that opened it. */
export function closeSettings(): void {
  if (!open) {
    return;
  }
  open = false;
  notify();
  trigger?.focus();
  trigger = null;
}

/** Switches section and re-renders. */
export function selectTab(next: SettingsTab): void {
  if (tab === next) {
    return;
  }
  tab = next;
  notify();
}

/**
 * Arrow-key movement along the tab strip, as the WAI-ARIA tabs pattern wants
 * it: only the selected tab is in the tab order, so the arrows are the only
 * way a keyboard reaches the others. The strip stands as a column beside the
 * panels and lies as a row above them in a narrow window, so both axes move
 * it; the horizontal one follows the document, so it still reads
 * left-to-right in Arabic's mirrored layout.
 */
function onTabKey(event: KeyboardEvent, id: SettingsTab): void {
  const back = document.documentElement.dir === 'rtl' ? 'ArrowRight' : 'ArrowLeft';
  const forward = back === 'ArrowLeft' ? 'ArrowRight' : 'ArrowLeft';
  const step =
    event.key === forward || event.key === 'ArrowDown'
      ? 1
      : event.key === back || event.key === 'ArrowUp'
        ? -1
        : 0;
  if (step === 0) {
    return;
  }
  event.preventDefault();
  const at = TABS.findIndex((entry) => entry.id === id);
  const next = TABS[(at + step + TABS.length) % TABS.length]?.id ?? id;
  selectTab(next);
  queueMicrotask(() => {
    document.getElementById(`settings-tab-${next}`)?.focus();
  });
}

/** Test seam: drops transient state (open, remembered focus) between cases. */
export function resetSettingsView(): void {
  open = false;
  tab = 'system';
  trigger = null;
  focusToken = 0;
  focusedToken = -1;
}

export interface SettingsPanels {
  locale: Locale;
  unattended: UnattendedStatus;
  savedDevices: AddressBookEntry[];
  recordings: RecordingEntry[];
  recordingsCommands: RecordingsCommands;
  auditCommands: AuditCommands;
  systemCommands: SystemCommands;
  onRefresh: () => void;
  /** Applies a manual language choice; undefined leaves the picker inert. */
  onLocaleChange?: (locale: Locale) => void;
}

/** The panels belonging to one section. */
function section(panels: SettingsPanels): TemplateResult {
  const { locale } = panels;
  switch (tab) {
    case 'system':
      // How the app itself looks and behaves on this machine.
      return html`${systemSettings(locale, panels.systemCommands, panels.onLocaleChange)}
      ${macPermissionsSettingsRow(locale)}`;
    case 'access':
      // Who this machine lets in: how a trusted device proves it is itself,
      // which devices are trusted, and the code it hands out to invite them.
      return html`
        ${unattendedSettings(panels.unattended, locale, panels.onRefresh)}
        ${addressBook(panels.savedDevices, locale, panels.onRefresh)}
        ${inviteRefreshPanel(locale)}
      `;
    case 'recordings':
      // What this machine has kept about sessions that already happened.
      return html`
        ${recordingsPanel(panels.recordings, locale, panels.recordingsCommands, panels.onRefresh)}
        ${auditPanel(locale, panels.auditCommands)}
      `;
    case 'shortcuts':
      // The keys the remote-screen window keeps for itself (ADR 0174).
      return shortcutSettings(locale, notify);
    case 'about':
      // Which build this is, whether a newer one exists, how to support it
      // (ADR 0186), and the terms it ships under (ADR 0175).
      return html`${updateSettings(locale, panels.systemCommands)} ${donatePanel(locale, panels.onRefresh)}
      ${legalPanel(locale, panels.onRefresh)}`;
  }
}

/**
 * The settings screen: this device, the address book, invite revocation,
 * unattended access, recordings and the audit log, moved here from the main
 * panel (DECISIONS.md D9) and grouped into the sections of [`TABS`].
 * None of these panels are rewritten — each keeps its own render function and
 * arguments; this module only decides which of them are on screen.
 */
export function settingsView(panels: SettingsPanels): TemplateResult | typeof nothing {
  if (!open) {
    return nothing;
  }
  if (focusToken !== focusedToken) {
    focusedToken = focusToken;
    queueMicrotask(() => {
      document.getElementById('settings-close')?.focus();
    });
  }
  const { locale } = panels;
  return html`
    <div
      class="settings-backdrop"
      @keydown=${(event: KeyboardEvent) => {
        if (event.key === 'Escape') {
          event.preventDefault();
          closeSettings();
        }
      }}
    >
      <section class="settings-panel" role="dialog" aria-modal="true" aria-labelledby="settings-heading">
        <div class="settings-head">
          <h2 id="settings-heading">${t(locale, 'settings.heading')}</h2>
          <button
            id="settings-close"
            type="button"
            class="settings-close"
            aria-label=${t(locale, 'settings.close')}
            @click=${() => closeSettings()}
          >
            ${lucide(P.x, undefined, 16)}
          </button>
        </div>
        <div
          class="settings-tabs"
          role="tablist"
          aria-orientation="vertical"
          aria-label=${t(locale, 'settings.tabs.label')}
        >
          ${TABS.map(
            (entry) => html`
              <button
                type="button"
                role="tab"
                id=${`settings-tab-${entry.id}`}
                class=${entry.id === tab ? 'settings-tab settings-tab-active' : 'settings-tab'}
                aria-selected=${entry.id === tab}
                aria-controls="settings-tabpanel"
                tabindex=${entry.id === tab ? 0 : -1}
                @keydown=${(event: KeyboardEvent) => onTabKey(event, entry.id)}
                @click=${() => selectTab(entry.id)}
              >
                ${TAB_ICONS[entry.id]}<span>${t(locale, entry.label)}</span>
              </button>
            `,
          )}
        </div>
        <div
          class="settings-body"
          id="settings-tabpanel"
          role="tabpanel"
          aria-labelledby=${`settings-tab-${tab}`}
        >
          ${section(panels)}
        </div>
      </section>
    </div>
  `;
}
