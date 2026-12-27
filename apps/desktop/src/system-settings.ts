// Autostart, the look of the window, and updates (§21; ADR 0042, ADR 0117).
//
// Two switches that change what this machine does outside a session, so both
// live here rather than beside the per-session controls.
//
// The autostart toggle is the reason this panel exists at all: software that
// arranges to start with the session and cannot be told to stop from its own
// settings is the thing this app must not become. Off removes the entry, it
// does not disable it.
//
// Starting with the session grants nothing. The app comes up and waits for
// consent exactly as it does when a person launches it; permanent admission is
// the unattended-access panel, and it is turned on separately.

import { html, type TemplateResult } from "lit-html";
import { P, lucide } from "./icons";

import type { Locale, TranslationKey } from "./i18n";
import { getStoredLocaleChoice, LOCALE_NAMES, resolveLocale, setStoredLocaleChoice, SUPPORTED_LOCALES, t } from "./i18n";
import { logoMark } from "./logo";
import { getStoredTheme, setStoredTheme, THEME_CHOICES, type ThemeChoice } from "./theme";

/** What an update check found. */
export interface UpdateInfo {
  version: string;
  current: string;
  notes: string;
  /** The Lumepeer service installs it, not this window (ADR 0169 §8). */
  by_service?: boolean;
}

/** How this panel reaches the core; injectable so tests need no Tauri. */
export interface SystemCommands {
  autostartStatus(): Promise<boolean>;
  autostartSet(enabled: boolean): Promise<void>;
  updateCheck(): Promise<UpdateInfo | null>;
  updateInstall(): Promise<void>;
  /** The version of this build, as the bundle states it. */
  appVersion(): Promise<string>;
  /** Where H.265 stands (ADR 0190); absent where there is no core to ask. */
  h265Status?(): Promise<H265Status>;
  /** The person's H.265 switch (ADR 0190). */
  h265Set?(enabled: boolean): Promise<void>;
  /** Whether this machine would wake for a magic packet (ADR 0193). */
  wakeReadiness?(): Promise<WakeReadiness>;
  /** Whether this machine keeps to the local network and VPNs (ADR 0195). */
  lanOnly?(): Promise<boolean>;
  lanOnlySet?(enabled: boolean): Promise<void>;
}

/** What this machine's own settings say about waking it (ADR 0193). */
export interface WakeReadiness {
  card: "ready" | "off" | "unknown" | "none";
  /** Windows' fast startup, which a magic packet does not end. */
  fast_startup: boolean;
  /** Where the setting is differs: `windows`, `macos` or `linux`. */
  os: string;
}

/** Where H.265 stands on this machine (ADR 0190). */
export interface H265Status {
  /** Whether this build has H.265; the switch is shown only if it does. */
  built: boolean;
  /** The person's switch. */
  on: boolean;
  /** Whether the update channel turned it off for now. */
  off_by_channel: boolean;
}

/** Whether H.265 is used from the next session on, by this status. */
export function h265InUse(status: H265Status | null): boolean {
  return status !== null && status.built && status.on && !status.off_by_channel;
}

export const tauriSystemCommands: SystemCommands = {
  async autostartStatus() {
    const { invoke } = await import("@tauri-apps/api/core");
    return (await invoke("autostart_status")) as boolean;
  },
  async autostartSet(enabled: boolean) {
    const { invoke } = await import("@tauri-apps/api/core");
    await invoke("autostart_set", { args: { enabled } });
  },
  async updateCheck() {
    const { invoke } = await import("@tauri-apps/api/core");
    return (await invoke("update_check")) as UpdateInfo | null;
  },
  async updateInstall() {
    const { invoke } = await import("@tauri-apps/api/core");
    await invoke("update_install");
  },
  async appVersion() {
    const { getVersion } = await import("@tauri-apps/api/app");
    return getVersion();
  },
  async h265Status() {
    const { invoke } = await import("@tauri-apps/api/core");
    return (await invoke("h265_status")) as H265Status;
  },
  async h265Set(enabled: boolean) {
    const { invoke } = await import("@tauri-apps/api/core");
    await invoke("h265_set", { args: { enabled } });
  },
  async wakeReadiness() {
    const { invoke } = await import("@tauri-apps/api/core");
    return (await invoke("wake_readiness")) as WakeReadiness;
  },
  async lanOnly() {
    const { invoke } = await import("@tauri-apps/api/core");
    return ((await invoke("network_status")) as { lan_only: boolean }).lan_only;
  },
  async lanOnlySet(enabled: boolean) {
    const { invoke } = await import("@tauri-apps/api/core");
    await invoke("network_mode_set", { args: { lan_only: enabled } });
  },
};

interface State {
  loaded: boolean;
  /**
   * What this machine does at sign-in, or `null` while `autostartStatus` has
   * not answered yet.
   *
   * Deliberately not `false` until then. Autostart is on by default from the
   * first launch onward (ADR 0103), so a `false` here would draw a cleared
   * box on exactly the installation where the box is checked, and then tick
   * it a frame later. The row waits for the answer instead — the panel keeps
   * no default of its own, which is the same rule that makes the toggle read
   * the machine on every render rather than remember a value.
   */
  autostart: boolean | null;
  autostartError: boolean;
  checking: boolean;
  checked: boolean;
  update: UpdateInfo | null;
  installing: boolean;
  installed: boolean;
  /**
   * Why the last check or install did not finish: `off` when this build has
   * no update channel at all (`UPDATE_OFF`), which no retry will change, and
   * `failed` for everything else.
   */
  updateError: "off" | "failed" | null;
  /** This build's version, once the bundle has said; `null` until then. */
  version: string | null;
  versionRequested: boolean;
  /** Where H.265 stands, or `null` until asked and answered (ADR 0190). */
  h265: H265Status | null;
  h265Error: boolean;
  /** Whether this machine can be woken, or `null` until answered (ADR 0193). */
  wake: WakeReadiness | null;
  /** The LAN/VPN-only switch, or `null` until answered (ADR 0195). */
  lanOnly: boolean | null;
  lanOnlySwitching: boolean;
  lanOnlyError: boolean;
}

const state: State = {
  loaded: false,
  autostart: null,
  autostartError: false,
  checking: false,
  checked: false,
  update: null,
  installing: false,
  installed: false,
  updateError: null,
  version: null,
  versionRequested: false,
  h265: null,
  h265Error: false,
  wake: null,
  lanOnly: null,
  lanOnlySwitching: false,
  lanOnlyError: false,
};

let onChange: (() => void) | undefined;

/** Lets main.ts re-render after an async change here. */
export function onSystemStateChange(callback: () => void): void {
  onChange = callback;
}

/** Test seam: drops the panel's state between cases. */
export function resetSystemSettings(): void {
  state.loaded = false;
  state.autostart = null;
  state.autostartError = false;
  state.checking = false;
  state.checked = false;
  state.update = null;
  state.installing = false;
  state.installed = false;
  state.updateError = null;
  state.version = null;
  state.versionRequested = false;
  state.h265 = null;
  state.h265Error = false;
  state.wake = null;
  state.lanOnly = null;
  state.lanOnlySwitching = false;
  state.lanOnlyError = false;
}

let onNetworkMode: (() => void) | undefined;

/** Lets main.ts read the invite and the status again (ADR 0195). */
export function onNetworkModeSwitched(callback: () => void): void {
  onNetworkMode = callback;
}

let onH265Change: ((status: H265Status) => void) | undefined;

/** Lets main.ts tell the core again what this WebView decodes (ADR 0190). */
export function onH265Switched(callback: (status: H265Status) => void): void {
  onH265Change = callback;
}

// Whether to ask the channel once at launch (ADR 0117). On unless turned off,
// and kept beside the language choice: it is this window's habit, not a fact
// about the machine.
const AUTO_CHECK_STORAGE_KEY = "lumepeer.updates.autoCheck";

export function getAutoCheck(): boolean {
  try {
    return localStorage.getItem(AUTO_CHECK_STORAGE_KEY) !== "off";
  } catch {
    return true;
  }
}

function setAutoCheck(on: boolean): void {
  try {
    if (on) {
      localStorage.removeItem(AUTO_CHECK_STORAGE_KEY);
    } else {
      localStorage.setItem(AUTO_CHECK_STORAGE_KEY, "off");
    }
  } catch {
    // The switch still holds for this running window.
  }
}

/** This build's version, or `null` before the bundle has answered. */
export function appVersion(): string | null {
  return state.version;
}

/** The release waiting to be installed, if a check found one. */
export function availableUpdate(): UpdateInfo | null {
  return state.installed ? null : state.update;
}

/** Reads this build's version once; the sidebar and the About tab both show it. */
export function loadAppVersion(commands: SystemCommands = tauriSystemCommands): void {
  if (state.versionRequested) {
    return;
  }
  state.versionRequested = true;
  void commands.appVersion().then(
    (version) => {
      state.version = version;
      onChange?.();
    },
    (error: unknown) => {
      console.error("app version unavailable:", error);
    },
  );
}

function errorKind(error: unknown): "off" | "failed" {
  return (error as { code?: unknown } | null)?.code === "UPDATE_OFF" ? "off" : "failed";
}

/**
 * Asks the channel whether a newer release exists. Only asks: installing is
 * always its own press (ADR 0042).
 *
 * `quiet` is the launch-time check, whose failure is nobody's business until
 * they come looking — a machine offline at startup is not an error to show.
 */
function runCheck(commands: SystemCommands, quiet: boolean): void {
  state.checking = true;
  state.updateError = null;
  state.installed = false;
  onChange?.();
  void commands.updateCheck().then(
    (found) => {
      state.checking = false;
      state.checked = true;
      state.update = found ?? null;
      onChange?.();
    },
    (error: unknown) => {
      state.checking = false;
      if (quiet) {
        console.warn("launch-time update check failed:", error);
      } else {
        console.error("update_check failed:", error);
        state.updateError = errorKind(error);
      }
      onChange?.();
    },
  );
}

/**
 * The one check this app makes without being asked, once per launch (ADR
 * 0117): it reports, and never downloads or installs. Not made while this
 * machine keeps to the local network (ADR 0195), nor when it cannot be told
 * whether it does.
 */
export async function checkForUpdatesAtLaunch(commands: SystemCommands = tauriSystemCommands): Promise<void> {
  if (!getAutoCheck()) {
    return;
  }
  try {
    if (await commands.lanOnly?.()) {
      return;
    }
  } catch (error) {
    console.warn("no launch-time update check, the network mode is unknown:", error);
    return;
  }
  runCheck(commands, true);
}

function install(commands: SystemCommands): void {
  state.installing = true;
  state.updateError = null;
  onChange?.();
  void commands.updateInstall().then(
    () => {
      state.installing = false;
      state.installed = true;
      onChange?.();
    },
    (error: unknown) => {
      console.error("update_install failed:", error);
      state.installing = false;
      state.updateError = errorKind(error);
      onChange?.();
    },
  );
}

const THEME_LABELS: Record<ThemeChoice, TranslationKey> = {
  system: "system.theme.system",
  light: "system.theme.light",
  dark: "system.theme.dark",
};

const THEME_ICONS: Record<ThemeChoice, TemplateResult> = {
  system: lucide(P.monitor, undefined, 14),
  light: lucide(P.sun, undefined, 14),
  dark: lucide(P.moon, undefined, 14),
};

/**
 * General settings: how the window looks, which language it speaks, and
 * whether this machine starts it at sign-in (ADR 0042, ADR 0117).
 */
export function systemSettings(
  locale: Locale,
  commands: SystemCommands = tauriSystemCommands,
  onLocaleChange: (locale: Locale) => void = () => {},
): TemplateResult {
  if (!state.loaded) {
    state.loaded = true;
    void commands.autostartStatus().then(
      (enabled) => {
        state.autostart = enabled;
        onChange?.();
      },
      (error: unknown) => {
        console.error("autostart_status failed:", error);
        state.autostartError = true;
        onChange?.();
      },
    );
    void commands.h265Status?.().then(
      (status) => {
        state.h265 = status;
        onChange?.();
      },
      (error: unknown) => {
        console.error("h265_status failed:", error);
      },
    );
    void commands.wakeReadiness?.().then(
      (readiness) => {
        state.wake = readiness;
        onChange?.();
      },
      (error: unknown) => {
        console.error("wake_readiness failed:", error);
      },
    );
    void commands.lanOnly?.().then(
      (on) => {
        state.lanOnly = on;
        onChange?.();
      },
      (error: unknown) => {
        console.error("the network mode is unknown:", error);
      },
    );
  }

  const theme = getStoredTheme();

  return html`
    <div class="system-settings" data-testid="system-settings">
      <section class="settings-group" aria-labelledby="system-appearance-heading">
        <h3 id="system-appearance-heading">${t(locale, "system.appearance")}</h3>
        <div class="setting-row">
          <span class="setting-text">
            <span class="setting-label" id="system-theme-label">${t(locale, "system.theme")}</span>
          </span>
          <div class="segmented" role="radiogroup" aria-labelledby="system-theme-label" data-testid="theme-picker">
            ${THEME_CHOICES.map(
              (choice) => html`
                <label class="segment">
                  <input
                    type="radio"
                    name="system-theme"
                    value=${choice}
                    data-testid=${`theme-${choice}`}
                    .checked=${theme === choice}
                    @change=${() => {
                      setStoredTheme(choice);
                      onChange?.();
                    }}
                  />
                  <span>${THEME_ICONS[choice]}${t(locale, THEME_LABELS[choice])}</span>
                </label>
              `,
            )}
          </div>
        </div>
        <div class="setting-row">
          <span class="setting-text">
            <label class="setting-label" for="system-language">${t(locale, "system.language")}</label>
          </span>
          <select
            id="system-language"
            data-testid="language-select"
            @change=${(event: Event) => {
              const value = (event.target as HTMLSelectElement).value;
              const choice: Locale | null = value === "system" ? null : (value as Locale);
              setStoredLocaleChoice(choice);
              onLocaleChange(resolveLocale(navigator));
            }}
          >
            <option value="system" ?selected=${getStoredLocaleChoice() === null}>
              ${t(locale, "system.language.systemDefault")}
            </option>
            ${SUPPORTED_LOCALES.map(
              (code) => html`
                <option value=${code} ?selected=${getStoredLocaleChoice() === code}>
                  ${LOCALE_NAMES[code]}
                </option>
              `,
            )}
          </select>
        </div>
      </section>

      ${state.autostart === null && !state.autostartError ? "" : html`
      <section class="settings-group" aria-labelledby="system-device-heading">
        <h3 id="system-device-heading">${t(locale, "system.heading")}</h3>
        <label class="setting-row">
          <span class="setting-text">
            <span class="setting-label">${t(locale, "system.autostart")}</span>
            <span class="setting-note">${t(locale, "system.autostartNote")}</span>
          </span>
          <input
            type="checkbox"
            role="switch"
            class="switch"
            data-testid="autostart-toggle"
            .checked=${state.autostart ?? false}
            @change=${(event: Event) => {
              const input = event.target as HTMLInputElement;
              const wanted = input.checked;
              state.autostartError = false;
              void commands.autostartSet(wanted).then(
                () => {
                  state.autostart = wanted;
                  onChange?.();
                },
                (error: unknown) => {
                  console.error("autostart_set failed:", error);
                  // The switch springs back, and is put back by hand rather than
                  // left to the re-render: the bound value never changed, so lit
                  // has nothing to write, and the box would keep showing what the
                  // user wanted instead of what this machine actually does.
                  state.autostartError = true;
                  input.checked = state.autostart ?? false;
                  onChange?.();
                },
              );
            }}
          />
        </label>
        ${
          state.autostartError
            ? html`<p
                class="system-error"
                role="status"
                data-testid="autostart-error"
              >
                ${t(locale, "system.autostartFailed")}
              </p>`
            : ""
        }
        ${lanOnlyRow(locale, commands)} ${wakeRow(locale)} ${h265Row(locale, commands)}
      </section>
      `}
    </div>
  `;
}

/** The words for a network card that does not wake this machine, by system. */
function wakeOffKey(os: string): TranslationKey {
  switch (os) {
    case "windows":
      return "system.wakeOffWindows";
    case "macos":
      return "system.wakeOffMacos";
    default:
      return "system.wakeOffLinux";
  }
}

/**
 * Whether another computer could wake this one, and what stands in the way
 * (ADR 0193). Words and no switch: the setting is the system's, and turning it
 * on lets anybody on the network start this machine.
 */
function wakeRow(locale: Locale): TemplateResult | string {
  const wake = state.wake;
  if (wake === null) {
    return "";
  }
  const card: Record<WakeReadiness["card"], TranslationKey> = {
    ready: "system.wakeReady",
    off: wakeOffKey(wake.os),
    unknown: "system.wakeUnknown",
    none: "system.wakeNone",
  };
  return html`
    <div class="setting-row" data-testid="wake-readiness" data-card=${wake.card}>
      <span class="setting-text">
        <span class="setting-label">${t(locale, "system.wake")}</span>
        <span class="setting-note">${t(locale, card[wake.card])}</span>
        ${wake.fast_startup && wake.card !== "none"
          ? html`<span class="setting-note" data-testid="wake-fast-startup"
              >${t(locale, "system.wakeFastStartup")}</span
            >`
          : ""}
      </span>
    </div>
  `;
}

/**
 * The LAN/VPN-only switch (ADR 0195). In use at once, and it ends every running
 * session, which the note says before it is pressed.
 */
function lanOnlyRow(locale: Locale, commands: SystemCommands): TemplateResult | string {
  const on = state.lanOnly;
  if (on === null) {
    return "";
  }
  return html`
    <label class="setting-row">
      <span class="setting-text">
        <span class="setting-label">${t(locale, "system.lanOnly")}</span>
        <span class="setting-note">${t(locale, "system.lanOnlyNote")}</span>
      </span>
      <input
        type="checkbox"
        role="switch"
        class="switch"
        data-testid="lan-only-toggle"
        .checked=${on}
        ?disabled=${state.lanOnlySwitching}
        @change=${(event: Event) => {
          const input = event.target as HTMLInputElement;
          const wanted = input.checked;
          state.lanOnlyError = false;
          state.lanOnlySwitching = true;
          onChange?.();
          void (commands.lanOnlySet?.(wanted) ?? Promise.resolve())
            .then(
              () => {
                state.lanOnly = wanted;
              },
              async (error: unknown) => {
                console.error("network_mode_set failed:", error);
                state.lanOnlyError = true;
                // It may have changed here and not on the service that hosts
                // this machine, so the answer is read rather than assumed.
                state.lanOnly = (await commands.lanOnly?.().catch(() => on)) ?? on;
                input.checked = state.lanOnly;
              },
            )
            .then(() => {
              state.lanOnlySwitching = false;
              onNetworkMode?.();
              onChange?.();
            });
        }}
      />
    </label>
    ${state.lanOnlyError
      ? html`<p class="system-error" role="status" data-testid="lan-only-error">
          ${t(locale, "system.lanOnlyFailed")}
        </p>`
      : ""}
  `;
}

/**
 * The H.265 switch (ADR 0190): only in a build that has H.265, and off until
 * the person turns it on (ADR 0216). What it changes starts with the next connection.
 */
function h265Row(locale: Locale, commands: SystemCommands): TemplateResult | string {
  const status = state.h265;
  if (status === null || !status.built) {
    return "";
  }
  return html`
    <label class="setting-row">
      <span class="setting-text">
        <span class="setting-label">${t(locale, "system.h265")}</span>
        <span class="setting-note">${t(locale, "system.h265Note")}</span>
        ${status.off_by_channel
          ? html`<span class="setting-note" data-testid="h265-off-by-channel"
              >${t(locale, "system.h265OffByChannel")}</span
            >`
          : ""}
      </span>
      <input
        type="checkbox"
        role="switch"
        class="switch"
        data-testid="h265-toggle"
        .checked=${status.on}
        @change=${(event: Event) => {
          const input = event.target as HTMLInputElement;
          const wanted = input.checked;
          state.h265Error = false;
          void (commands.h265Set?.(wanted) ?? Promise.resolve()).then(
            () => {
              const now = { ...status, on: wanted };
              state.h265 = now;
              onH265Change?.(now);
              onChange?.();
            },
            (error: unknown) => {
              console.error("h265_set failed:", error);
              state.h265Error = true;
              input.checked = status.on;
              onChange?.();
            },
          );
        }}
      />
    </label>
    ${state.h265Error
      ? html`<p class="system-error" role="status" data-testid="h265-error">
          ${t(locale, "system.h265Failed")}
        </p>`
      : ""}
  `;
}

/** The status line of the update row: what the last check or install said. */
function updateStatus(locale: Locale): TemplateResult {
  const error =
    state.updateError === null
      ? ""
      : html`<span class="setting-note system-error" data-testid="update-error"
          >${t(locale, state.updateError === "off" ? "system.updateOff" : "system.updateFailed")}</span
        >`;
  // The Lumepeer service installs it (ADR 0169 §8): this window only asked,
  // and closes when the installer runs.
  const byService = state.update?.by_service === true;
  if (state.installed) {
    return html`<span class="setting-label" data-testid="update-installed"
      >${t(locale, byService ? "system.installingByService" : "system.installedRestart")}</span
    >`;
  }
  if (state.update !== null) {
    return html`
      <span class="setting-label" data-testid="update-found">${t(locale, "system.available", state.update.version)}</span>
      ${error ||
      html`<span class="setting-note">${t(locale, byService ? "system.installNoteService" : "system.installNote")}</span>`}
    `;
  }
  if (state.checking) {
    return html`<span class="setting-label">${t(locale, "system.checking")}</span>`;
  }
  if (state.checked && state.updateError === null) {
    return html`<span class="setting-label" data-testid="update-none">${t(locale, "system.upToDate")}</span>`;
  }
  return html`<span class="setting-label">${t(locale, "system.updates")}</span>${error}`;
}

/**
 * About: which build this is, and the update check (§21; ADR 0042, ADR 0117).
 *
 * Checking and installing stay two presses. This app can be in the middle of
 * somebody else's remote session, and an update that restarted the process on
 * its own would end that session without anyone deciding to.
 */
export function updateSettings(
  locale: Locale,
  commands: SystemCommands = tauriSystemCommands,
): TemplateResult {
  loadAppVersion(commands);
  const offer = state.update !== null && !state.installed;

  return html`
    <section class="settings-group about" data-testid="update-settings">
      <div class="about-head">
        ${logoMark()}
        <div class="about-title">
          <p class="about-name">Lumepeer</p>
          ${state.version
            ? html`<p class="about-version" data-testid="app-version">${t(locale, "system.version", state.version)}</p>`
            : ""}
        </div>
      </div>
      <div class="setting-row">
        <span class="setting-text" role="status" aria-live="polite">${updateStatus(locale)}</span>
        ${offer
          ? html`<button
              type="button"
              class="btn btn-primary"
              data-testid="update-install"
              ?disabled=${state.installing}
              @click=${() => install(commands)}
            >
              ${state.installing ? t(locale, "system.installing") : t(locale, "system.installUpdate")}
            </button>`
          : html`<button
              type="button"
              class="btn"
              data-testid="update-check"
              ?disabled=${state.checking || state.installing}
              @click=${() => runCheck(commands, false)}
            >
              ${t(locale, "system.checkUpdates")}
            </button>`}
      </div>
      <label class="setting-row">
        <span class="setting-text">
          <span class="setting-label">${t(locale, "system.autoCheck")}</span>
          <span class="setting-note">${t(locale, "system.autoCheckNote")}</span>
        </span>
        <input
          type="checkbox"
          role="switch"
          class="switch"
          data-testid="update-autocheck"
          .checked=${getAutoCheck()}
          @change=${(event: Event) => {
            setAutoCheck((event.target as HTMLInputElement).checked);
            onChange?.();
          }}
        />
      </label>
    </section>
  `;
}
