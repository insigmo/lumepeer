// The page a guest without the application opens a session in (ADR 0203).
//
// Its own part ends where the picture begins: it reads the invite, asks for a
// session and says why there is none. Once the host lets the guest in, the
// desktop's view window (`../view.ts`) takes over, unchanged.

import load, { connect } from '#guest-core';
import { html, nothing, render, type TemplateResult } from 'lit-html';

import { fileTransferPanel, tauriFileCommands } from '../file-transfers';
import { detectLocale, dirOf, t, type TranslationKey } from '../i18n';
import { followTheme } from '../theme';
import { nativeDecodingAvailable, supportedOptionalCodecs } from '../view-decoder';
import { deviceKey, rememberedKey } from './key';
import {
  CODEC_FEATURE,
  type EndReason,
  FEATURES,
  type PasswordProblem,
  PEER,
  WebSession,
} from './session';
import { Sound } from './sound';
import { grabKeys, serve } from './tauri';
import './web.css';

const locale = detectLocale(navigator);
/** The shape `crates/net/src/ticket.rs` accepts: the prefix and base32. */
const CODE = /^lumepeer1:[A-Z2-7]+$/;
/** How long a notice stays on the picture. */
const NOTICE_MS = 10_000;

type Stage =
  | { name: 'ask' }
  | { name: 'dialing' }
  | { name: 'consent' }
  | { name: 'password'; code: boolean; problem?: PasswordProblem; checking?: boolean }
  | { name: 'over'; why: TranslationKey };

const ENDED: Readonly<Record<EndReason | 'relay', TranslationKey>> = {
  left: 'web.ended.left',
  denied: 'invite.denied',
  revoked: 'web.ended.revoked',
  ticket: 'invite.badTicket',
  version: 'invite.versionMismatch',
  free_limit: 'invite.freeLimitHost',
  refused: 'invite.failed',
  lost: 'invite.unreachable',
  relay: 'web.noRelay',
};

const PASSWORD_PROBLEM: Readonly<Record<string, TranslationKey>> = {
  BadPassword: 'creds.badPassword',
  BadCode: 'creds.badCode',
  Unavailable: 'creds.unavailable',
  HostOutdated: 'creds.hostOutdated',
};

const gate = document.querySelector<HTMLElement>('#gate')!;
const view = document.querySelector<HTMLElement>('#view')!;
const filesPanel = document.querySelector<HTMLElement>('#files-panel')!;
const notice = document.querySelector<HTMLElement>('#notice')!;

let stage: Stage = { name: 'ask' };
let remember = false;
let session: WebSession | null = null;
let shown = false;

function inviteCode(): string | null {
  try {
    const code = decodeURIComponent(location.hash.slice(1));
    return CODE.test(code) ? code : null;
  } catch {
    // A mangled fragment is a link without a code.
    return null;
  }
}

function go(next: Stage): void {
  stage = next;
  draw();
}

function draw(): void {
  render(
    html`
      <h1>${t(locale, 'panel.heading')}</h1>
      ${body()}
      ${inviteCode() === null || (stage.name === 'over' && stage.why === 'invite.badTicket')
        ? nothing
        : html`<a class="quiet" href=${`lumepeer://c#${inviteCode()}`}>${t(locale, 'web.openApp')}</a>`}
    `,
    gate,
  );
}

function body(): TemplateResult {
  switch (stage.name) {
    case 'ask':
      return html`
        <p>${t(locale, 'web.lead')}</p>
        <label class="remember">
          <input
            type="checkbox"
            .checked=${remember}
            @change=${(event: Event) => {
              remember = (event.target as HTMLInputElement).checked;
            }}
          />
          ${t(locale, 'web.remember')}
        </label>
        <button type="button" class="primary" data-testid="web-connect" @click=${() => void begin()}>
          ${t(locale, 'invite.connect')}
        </button>
      `;
    case 'dialing':
    case 'consent':
      return html`
        <p role="status" data-testid="web-status">
          ${t(
            locale,
            stage.name === 'dialing'
              ? 'invite.connecting.dialing'
              : 'invite.connecting.awaitingConsent',
          )}
        </p>
        ${cancelButton()}
      `;
    case 'password':
      return passwordForm(stage);
    case 'over':
      return html`
        <p role="alert" data-testid="web-ended">${t(locale, stage.why)}</p>
        ${stage.why === 'invite.badTicket'
          ? nothing
          : html`
              <button type="button" class="primary" @click=${() => location.reload()}>
                ${t(locale, 'status.reconnect')}
              </button>
            `}
      `;
  }
}

function cancelButton(): TemplateResult {
  return html`
    <button type="button" @click=${() => void session?.leave()} ?disabled=${session === null}>
      ${t(locale, 'invite.cancel')}
    </button>
  `;
}

function passwordForm(asked: Stage & { name: 'password' }): TemplateResult {
  const { problem } = asked;
  const said =
    problem === undefined
      ? undefined
      : typeof problem === 'string'
        ? t(locale, PASSWORD_PROBLEM[problem] ?? 'creds.unavailable')
        : t(locale, 'creds.lockedOut', String(problem.lockedOutSecs));
  return html`
    <h2>${t(locale, 'creds.heading')}</h2>
    <p>${t(locale, 'creds.body')}</p>
    <form
      @submit=${(event: SubmitEvent) => {
        event.preventDefault();
        const form = event.target as HTMLFormElement;
        const typed = new FormData(form);
        form.reset();
        go({ name: 'password', code: asked.code, checking: true });
        void session?.password(String(typed.get('password')), String(typed.get('code') ?? ''));
      }}
    >
      <label>
        ${t(locale, 'creds.password.label')}
        <input name="password" type="password" autocomplete="off" required />
      </label>
      ${asked.code
        ? html`
            <label>
              ${t(locale, 'creds.code.label')}
              <input name="code" inputmode="numeric" autocomplete="one-time-code" required />
            </label>
          `
        : nothing}
      ${said === undefined ? nothing : html`<p class="problem" role="alert">${said}</p>`}
      <button type="submit" class="primary" ?disabled=${asked.checking === true}>
        ${t(locale, asked.checking === true ? 'creds.checking' : 'creds.submit')}
      </button>
    </form>
    ${cancelButton()}
  `;
}

/** Says something over the picture for a while. */
function tell(key: TranslationKey): void {
  notice.textContent = t(locale, key);
  notice.hidden = false;
  setTimeout(() => {
    notice.hidden = true;
  }, NOTICE_MS);
}

/** What a host shows for this guest: the browser, on what system. */
function device(): { name: string; os: string } {
  const agent = navigator.userAgent;
  const name =
    [/\bEdg/, /\bFirefox|\bFxiOS/, /\bChrome|\bCriOS/, /\bSafari/].findIndex((known) =>
      known.test(agent),
    );
  const os = [/Android/, /iPhone|iPad/, /Windows/, /Mac OS/].findIndex((known) =>
    known.test(agent),
  );
  return {
    name: ['Edge', 'Firefox', 'Chrome', 'Safari'][name] ?? 'Browser',
    os: ['android', 'ios', 'windows', 'macos'][os] ?? 'linux',
  };
}

async function begin(): Promise<void> {
  const code = inviteCode();
  if (code === null) {
    go({ name: 'over', why: 'invite.badTicket' });
    return;
  }
  // Before anything is waited for: only the click itself may start sound.
  const sound = new Sound(() => tell('web.noSound'));
  go({ name: 'dialing' });
  if (!(await nativeDecodingAvailable())) {
    sound.close();
    over('web.noDecoder');
    return;
  }
  try {
    const codecs = (await supportedOptionalCodecs()).flatMap((codec) => CODEC_FEATURE[codec] ?? []);
    const [key] = await Promise.all([deviceKey(remember), load()]);
    const guest = await connect(code, key, [...FEATURES, ...codecs]);
    session = new WebSession(
      guest,
      {
        // Said again at every reconnect, when the picture is what is shown.
        reached: () => {
          if (!shown) {
            go({ name: 'consent' });
          }
        },
        granted: () => void showPicture(),
        passwordAsked: (asked) => go({ name: 'password', code: asked }),
        passwordRefused: (problem) =>
          go({ name: 'password', code: stage.name === 'password' && stage.code, problem }),
        ended: (reason) => {
          sound.close();
          if (stage.name !== 'over') {
            over(reason === 'lost' && shown ? 'view.failed.body' : ENDED[reason]);
          }
        },
        filesChanged: drawFiles,
        toggleFiles: () => {
          filesPanel.hidden = !filesPanel.hidden;
        },
        save,
        sound: (timestampUs, packet) => sound.play(timestampUs, packet),
        mute: (muted) => sound.mute(muted),
        cannotDecode: () => {
          over('web.noDecoder');
          void session?.leave();
        },
      },
      {
        readClipboard: () => navigator.clipboard.readText(),
        writeClipboard: (text) => navigator.clipboard.writeText(text),
        grabKeys,
        now: () => performance.now(),
        device: device(),
      },
    );
    serve(session);
    draw();
  } catch (error) {
    sound.close();
    over(ENDED[error as EndReason] ?? 'invite.failed');
    return;
  }
  for (const gesture of ['pointerup', 'keyup'] as const) {
    addEventListener(
      gesture,
      () => {
        sound.resume();
        void session?.gesture();
      },
      { capture: true },
    );
  }
  addEventListener('pagehide', () => void session?.leave());
}

async function showPicture(): Promise<void> {
  shown = true;
  gate.hidden = true;
  view.hidden = false;
  drawFiles();
  await import('../view');
}

function over(why: TranslationKey): void {
  if (document.fullscreenElement) {
    void document.exitFullscreen();
  }
  view.hidden = true;
  filesPanel.hidden = true;
  gate.hidden = false;
  go({ name: 'over', why });
}

// --- files ---------------------------------------------------------------

/** Hands an accepted file to the browser's own downloads. */
function save(name: string, file: Blob): void {
  const link = document.createElement('a');
  link.href = URL.createObjectURL(file);
  link.download = name;
  link.click();
  // Not at once: the download reads it after this returns.
  setTimeout(() => URL.revokeObjectURL(link.href), 60_000);
}

function drawFiles(): void {
  if (!session) {
    return;
  }
  render(
    html`
      ${fileTransferPanel(PEER, session.files(), locale, tauriFileCommands)}
      ${session.filesTaken
        ? html`
            <label class="pick">
              ${t(locale, 'web.files.choose')}
              <input
                type="file"
                multiple
                @change=${(event: Event) => {
                  const input = event.target as HTMLInputElement;
                  void session?.sendFiles([...(input.files ?? [])]);
                  input.value = '';
                }}
              />
            </label>
          `
        : nothing}
    `,
    filesPanel,
  );
}

function takeDrops(): void {
  addEventListener('dragover', (event) => {
    // Or the browser opens the file in place of the session.
    event.preventDefault();
  });
  addEventListener('drop', (event) => {
    event.preventDefault();
    const files = [...(event.dataTransfer?.files ?? [])];
    if (shown && session?.filesTaken && files.length > 0) {
      filesPanel.hidden = false;
      void session.sendFiles(files);
    }
  });
}

// --- start ---------------------------------------------------------------

async function start(): Promise<void> {
  document.documentElement.lang = locale;
  document.documentElement.dir = dirOf(locale);
  followTheme();
  if (window.top !== window.self) {
    // Another site's page around this one could have clicks meant for it
    // land here. GitHub Pages sends no header that would forbid the frame.
    return;
  }
  takeDrops();
  addEventListener('hashchange', () => location.reload());
  remember = (await rememberedKey()) !== null;
  gate.hidden = false;
  go(inviteCode() === null ? { name: 'over', why: 'invite.badTicket' } : { name: 'ask' });
  // The module is what a first visit waits for: fetched while the page is read.
  load().catch(() => undefined);
}

void start();
