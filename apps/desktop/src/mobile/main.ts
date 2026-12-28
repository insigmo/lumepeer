// The page in the application for phones and tablets (ADR 0202): the invite
// comes from a QR code, a link or the clipboard, the guest core is native.

// Not from `api/core`: that name leads to the session for the view window
// (`../web/tauri.ts`), and this file speaks to the application itself.
import { app, core, event } from '@tauri-apps/api';
import { html, nothing } from 'lit-html';

import { t, type TranslationKey } from '../i18n';
import { back, begin, draw, locale, open, type Place, used } from '../web/page';
import { grabKeys, screenBy } from '../web/tauri';
import { connect } from './guest';
import { deviceOf } from './device';
import { type Host, type HostActions, hostList, Hosts } from './hosts';
import { Share } from './share';
import './mobile.css';

/** The invite used last, so a host seen once is a tap away. */
const INVITE = 'lumepeer.invite';
/** Set over the reload between two sessions: the second one was asked for. */
const AGAIN = 'lumepeer.again';
/** The link this page has taken its invite from already. */
const LINK = 'lumepeer.link';

let problem: TranslationKey | null = null;
let scanning = false;

/** The computers this phone has been in. */
const hosts = new Hosts(localStorage);
/** The one it is asked about whether to remove it. */
let asked: string | null = null;

const device = deviceOf(navigator.userAgent);
/** This phone's own screen for a computer: Android lets an application do it. */
const share =
  device.os === 'android'
    ? new Share(
        {
          invoke: core.invoke,
          copy: (text) => core.invoke('plugin:clipboard-manager|write_text', { text }),
          draw,
        },
        locale,
      )
    : null;

const invite = () => localStorage.getItem(INVITE) ?? '';

/** Connects, in a fresh page if this one has shown a picture before. */
function go(): void {
  if (used()) {
    sessionStorage.setItem(AGAIN, '1');
    location.reload();
  } else {
    void begin();
  }
}

async function mayScan(): Promise<boolean> {
  const { camera } = await core.checkPermissions<{ camera: core.PermissionState }>(
    'barcode-scanner',
  );
  if (camera === 'granted') {
    return true;
  }
  const asked = await core.requestPermissions<{ camera: core.PermissionState }>('barcode-scanner');
  return asked.camera === 'granted';
}

function show(on: boolean): void {
  scanning = on;
  // The camera's picture lies under the page, which lets it through.
  document.documentElement.classList.toggle('scanning', on);
  draw();
}

async function scan(): Promise<void> {
  problem = null;
  try {
    if (!(await mayScan())) {
      problem = 'mobile.scan.denied';
      draw();
      return;
    }
    show(true);
    const { content } = await core.invoke<{ content: string }>('plugin:barcode-scanner|scan', {
      windowed: true,
      formats: ['QR_CODE'],
    });
    show(false);
    localStorage.setItem(INVITE, content);
    go();
  } catch {
    // Given up, or a phone whose scanner does not start: there is the field.
    show(false);
  }
}

const onHosts: HostActions = {
  connect({ code }) {
    localStorage.setItem(INVITE, code);
    go();
  },
  remove(host) {
    asked = null;
    hosts.remove(host.id);
    // Or the field would offer it again.
    if (invite() === host.code) {
      localStorage.removeItem(INVITE);
    }
    draw();
    core.invoke('forget_password', { host: host.id }).catch((why: unknown) => {
      console.warn('the password of a removed computer is still kept', why);
    });
  },
  ask(host: Host | null) {
    asked = host?.id ?? null;
    draw();
  },
};

function form() {
  if (scanning) {
    return html`
      <p class="aim">${t(locale, 'mobile.scan.aim')}</p>
      <button type="button" @click=${() => void core.invoke('plugin:barcode-scanner|cancel')}>
        ${t(locale, 'invite.cancel')}
      </button>
    `;
  }
  if (share?.on) {
    return share.panel();
  }
  const known = hosts.list();
  // One in the list is a tap away there.
  const typed = known.some((host) => host.code === invite()) ? '' : invite();
  return html`
    ${known.length === 0
      ? html`<p>${t(locale, 'mobile.lead')}</p>`
      : hostList(known, asked, locale, onHosts)}
    <button
      type="button"
      class=${known.length === 0 ? 'primary' : ''}
      data-testid="mobile-scan"
      @click=${() => void scan()}
    >
      ${t(locale, 'mobile.scan')}
    </button>
    ${problem === null
      ? nothing
      : html`<p class="problem" role="alert">${t(locale, problem)}</p>`}
    <form
      @submit=${(submit: SubmitEvent) => {
        submit.preventDefault();
        const typed = new FormData(submit.target as HTMLFormElement).get('invite');
        localStorage.setItem(INVITE, String(typed).trim());
        go();
      }}
    >
      <label>
        ${t(locale, 'invite.connectLabel')}
        <input
          name="invite"
          data-testid="mobile-invite"
          autocomplete="off"
          autocapitalize="off"
          spellcheck="false"
          required
          placeholder=${t(locale, 'invite.connectPlaceholder')}
          .value=${typed}
        />
      </label>
      <button type="submit" data-testid="mobile-connect">${t(locale, 'invite.connect')}</button>
    </form>
    ${share?.offer() ?? nothing}
  `;
}

/** The back button is the session's own while there is a picture. */
let leaving: Promise<core.PluginListener> | null = null;

function watching(on: boolean): void {
  void core.invoke('keep_awake', { on }).catch(() => undefined);
  if (on) {
    hosts.entered();
    leaving = app.onBackButtonPress(back);
    leaving.catch(() => undefined);
  } else {
    void leaving?.then((listener) => listener.unregister()).catch(() => undefined);
    leaving = null;
    void core.invoke('fullscreen', { on: false }).catch(() => undefined);
  }
}

const phone: Place = {
  invite: () => invite() || null,
  ask: form,
  again: form,
  heading: () => (share?.on ? 'share.heading' : null),
  connect: (code, features) =>
    connect(
      { invoke: core.invoke, channel: (hear) => new core.Channel(hear) },
      code,
      features,
      (host) => {
        hosts.dialed(host, code);
        // What `view.ts` files the picture of this computer under.
        history.replaceState(null, '', `?host=${host}`);
      },
    ),
  remembers: true,
  named: (name, os) => hosts.named(name, os),
  // Never called: `answer_file` puts the file away.
  save: () => undefined,
  watching,
  around: {
    readClipboard: () => core.invoke('plugin:clipboard-manager|read_text'),
    writeClipboard: (text) => core.invoke('plugin:clipboard-manager|write_text', { text }),
    grabKeys,
    device,
    relay: null,
  },
  noDecoder: 'mobile.noDecoder',
  noSound: 'mobile.noSound',
};

/** Takes the invite out of a link that opened the application, once. */
function take(link: string | undefined): boolean {
  if (link === undefined || link === sessionStorage.getItem(LINK)) {
    return false;
  }
  sessionStorage.setItem(LINK, link);
  localStorage.setItem(INVITE, link);
  return true;
}

async function start(): Promise<void> {
  screenBy((on) => core.invoke('fullscreen', { on }));
  const changed = () => void core.invoke('network_changed').catch(() => undefined);
  addEventListener('online', changed);
  (navigator as Navigator & { connection?: EventTarget }).connection?.addEventListener(
    'change',
    changed,
  );
  try {
    take((await core.invoke<string[] | null>('plugin:deep-link|get_current'))?.[0]);
  } catch (why) {
    // The link is lost with this, which was not to be told from an empty form.
    console.warn('the link that opened the application is unknown', why);
  }
  open(phone);
  void share?.look();
  // A link that arrives later fills the form in. One that arrives during a
  // session does not end it.
  await event.listen<string[]>('deep-link://new-url', ({ payload }) => {
    if (take(payload[0])) {
      draw();
    }
  });
  if (sessionStorage.getItem(AGAIN) !== null) {
    sessionStorage.removeItem(AGAIN);
    void begin();
  }
}

void start();
