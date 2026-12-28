// The page a guest without the desktop application opens a session in: in a
// browser (`main.ts`, ADR 0203) and in the application for phones
// (`../mobile/main.ts`, ADR 0202).
//
// Its own part ends where the picture begins: it takes the invite, asks for a
// session and says why there is none. Once the host lets the guest in, the
// desktop's view window (`../view.ts`) takes over, unchanged.

import type { Guest } from '#guest-core';
import { html, nothing, render, type TemplateResult } from 'lit-html';

import { fileTransferPanel, tauriFileCommands } from '../file-transfers';
import { detectLocale, dirOf, t, type TranslationKey } from '../i18n';
import { followTheme } from '../theme';
import { nativeDecodingAvailable, supportedOptionalCodecs } from '../view-decoder';
import {
  CODEC_FEATURE,
  type EndReason,
  FEATURES,
  type PasswordProblem,
  PEER,
  type Surroundings,
  TEXT_FIELD_FEATURE,
  WebSession,
} from './session';
import { Sound } from './sound';
import { serve } from './tauri';
import './web.css';

export const locale = detectLocale(navigator);
/** How long a notice stays on the picture. */
const NOTICE_MS = 10_000;

type Stage =
  | { name: 'ask' }
  | { name: 'dialing' }
  | { name: 'consent' }
  | { name: 'password'; code: boolean; problem?: PasswordProblem; checking?: boolean }
  | { name: 'over'; why: TranslationKey };

/** What is different between a browser and a phone. */
export interface Place {
  /** The invite to connect with, or `null` as long as there is none. */
  invite(): string | null;
  /** The form that asks for a session. */
  ask(): TemplateResult;
  /** What can be done once there is no session, `why` being said above it. */
  again(why: TranslationKey): TemplateResult | typeof nothing;
  /** The heading while the form is something else than one for connecting. */
  heading?(): TranslationKey | null;
  /** Another way to the same host, offered at every stage. */
  aside?(): TemplateResult | typeof nothing;
  /** Rejects with an {@link EndReason} or `relay`. */
  connect(code: string, features: readonly string[]): Promise<Guest>;
  /** Puts an accepted file where a person finds it. */
  save(name: string, file: Blob): void;
  /** Whether a password can be kept here. */
  readonly remembers?: boolean;
  /** The host said what it is called and what system it runs. */
  named?(name: string, os: string): void;
  /** The picture came up, or went away for good. */
  watching?(on: boolean): void;
  readonly around: Omit<Surroundings, 'now'>;
  readonly noDecoder: TranslationKey;
  readonly noSound: TranslationKey;
}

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

let place: Place;
let stage: Stage = { name: 'ask' };
let session: WebSession | null = null;
let shown = false;

function go(next: Stage): void {
  stage = next;
  draw();
}

export function draw(): void {
  render(
    html`
      <h1>${t(locale, place.heading?.() ?? 'panel.heading')}</h1>
      ${body()}
      ${stage.name === 'over' && stage.why === 'invite.badTicket' ? nothing : place.aside?.()}
    `,
    gate,
  );
}

function body(): TemplateResult {
  switch (stage.name) {
    case 'ask':
      return place.ask();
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
        ${place.again(stage.why)}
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
        void session?.password(
          String(typed.get('password')),
          String(typed.get('code') ?? ''),
          typed.has('remember'),
        );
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
      ${place.remembers
        ? html`
            <label class="remember">
              <input name="remember" type="checkbox" data-testid="remember-password" />
              ${t(locale, 'creds.remember')}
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

/** Asks the host for a session. In answer to a click, for the sound's sake. */
export async function begin(): Promise<void> {
  const code = place.invite();
  if (code === null) {
    go({ name: 'over', why: 'invite.badTicket' });
    return;
  }
  // Before anything is waited for: only the click itself may start sound.
  const sound = new Sound(() => tell(place.noSound));
  go({ name: 'dialing' });
  if (!(await nativeDecodingAvailable())) {
    sound.close();
    over(place.noDecoder);
    return;
  }
  try {
    const codecs = (await supportedOptionalCodecs()).flatMap((codec) => CODEC_FEATURE[codec] ?? []);
    const keyboard = matchMedia('(pointer: coarse)').matches ? [TEXT_FIELD_FEATURE] : [];
    const guest = await place.connect(code, [...FEATURES, ...keyboard, ...codecs]);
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
        save: (name, file) => place.save(name, file),
        sound: (timestampUs, packet) => sound.play(timestampUs, packet),
        mute: (muted) => sound.mute(muted),
        cannotDecode: () => {
          over(place.noDecoder);
          void session?.leave();
        },
        named: (name, os) => place.named?.(name, os),
        textField: (focused) => void import('../view').then((view) => view.hostTextField(focused)),
      },
      { ...place.around, now: () => performance.now() },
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
  place.watching?.(true);
  await import('../view');
}

/** Whether this page has shown a picture. It cannot show a second one. */
export function used(): boolean {
  return shown;
}

/** Closes the files panel or else leaves the session, as a back button does. */
export function back(): void {
  if (filesPanel.hidden) {
    void session?.leave();
  } else {
    filesPanel.hidden = true;
  }
}

function over(why: TranslationKey): void {
  if (document.fullscreenElement) {
    void document.exitFullscreen();
  }
  view.hidden = true;
  filesPanel.hidden = true;
  gate.hidden = false;
  place.watching?.(false);
  go({ name: 'over', why });
}

// --- files ---------------------------------------------------------------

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

/** Shows the page. `why` is said instead of the form if nothing can be asked. */
export function open(here: Place, why?: TranslationKey): void {
  place = here;
  document.documentElement.lang = locale;
  document.documentElement.dir = dirOf(locale);
  followTheme();
  takeDrops();
  gate.hidden = false;
  go(why === undefined ? { name: 'ask' } : { name: 'over', why });
}
