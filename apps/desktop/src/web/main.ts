// The page in a browser (ADR 0203): the invite is in its address, the guest
// core is WebAssembly.

import load, { connect } from '#guest-core';
import { html, nothing } from 'lit-html';

import { t } from '../i18n';
import { deviceKey, rememberedKey } from './key';
import { begin, locale, open, type Place } from './page';
import { grabKeys } from './tauri';

/** The shape `crates/net/src/ticket.rs` accepts: the prefix and base32. */
const CODE = /^lumepeer1:[A-Z2-7]+$/;

let remember = false;

function inviteCode(): string | null {
  try {
    const code = decodeURIComponent(location.hash.slice(1));
    return CODE.test(code) ? code : null;
  } catch {
    // A mangled fragment is a link without a code.
    return null;
  }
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

/** Hands an accepted file to the browser's own downloads. */
function save(name: string, file: Blob): void {
  const link = document.createElement('a');
  link.href = URL.createObjectURL(file);
  link.download = name;
  link.click();
  // Not at once: the download reads it after this returns.
  setTimeout(() => URL.revokeObjectURL(link.href), 60_000);
}

const browser: Place = {
  invite: inviteCode,
  ask: () => html`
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
  `,
  again: (why) =>
    why === 'invite.badTicket'
      ? nothing
      : html`
          <button type="button" class="primary" @click=${() => location.reload()}>
            ${t(locale, 'status.reconnect')}
          </button>
        `,
  aside: () =>
    inviteCode() === null
      ? nothing
      : html`<a class="quiet" href=${`lumepeer://c#${inviteCode()}`}>${t(locale, 'web.openApp')}</a>`,
  async connect(code, features) {
    const [key] = await Promise.all([deviceKey(remember), load()]);
    return connect(code, key, [...features]);
  },
  save,
  around: {
    readClipboard: () => navigator.clipboard.readText(),
    writeClipboard: (text) => navigator.clipboard.writeText(text),
    grabKeys,
    device: device(),
    // The one way a browser reaches anything (ADR 0200).
    relay: true,
  },
  noDecoder: 'web.noDecoder',
  noSound: 'web.noSound',
};

async function start(): Promise<void> {
  if (window.top !== window.self) {
    // Another site's page around this one could have clicks meant for it
    // land here. GitHub Pages sends no header that would forbid the frame.
    return;
  }
  addEventListener('hashchange', () => location.reload());
  remember = (await rememberedKey()) !== null;
  open(browser, inviteCode() === null ? 'invite.badTicket' : undefined);
  // The module is what a first visit waits for: fetched while the page is read.
  load().catch(() => undefined);
}

void start();
