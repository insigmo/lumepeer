// The computers this phone has been in, each a tap away (ADR 0217).
//
// What the desktop's connection list is, for one hand: a picture, a name, when
// it was last seen. The list lives with the page, where the invite used last
// always did. Passwords do not: Rust keeps those (`passwords.rs`).

import { html, nothing, type TemplateResult } from 'lit-html';

import { t, type Locale } from '../i18n';
import { lucide, P } from '../icons';
import { peerDisplayName, peerName } from '../peer-name';
import { forgetThumbnail, thumbnailOf } from '../peer-thumbnails';
import { relativeTime } from '../relative-time';

const KEY = 'lumepeer.hosts';
/** More than anybody scrolls through. The longest unused ones go. */
const MAX_HOSTS = 30;

export interface Host {
  /** What Rust calls it: the same for every invite of one computer. */
  id: string;
  /** The invite it was reached with last. */
  code: string;
  name: string | null;
  os: string | null;
  /** Unix seconds. */
  seen: number;
}

function isHost(entry: unknown): entry is Host {
  const { id, code, seen } = (entry ?? {}) as Partial<Host>;
  return typeof id === 'string' && typeof code === 'string' && typeof seen === 'number';
}

export class Hosts {
  readonly #store: Storage;
  /** The one being connected to: in the list only once it let this phone in. */
  #current: Host | null = null;
  #inside = false;

  constructor(store: Storage) {
    this.#store = store;
  }

  /** The computers known, the one used last first. */
  list(): Host[] {
    try {
      const kept: unknown = JSON.parse(this.#store.getItem(KEY) ?? '[]');
      return Array.isArray(kept) ? kept.filter(isHost) : [];
    } catch {
      return [];
    }
  }

  /** A connection to `id` began, with this invite. */
  dialed(id: string, code: string): void {
    const known = this.list().find((host) => host.id === id);
    this.#current = { id, code, name: known?.name ?? null, os: known?.os ?? null, seen: 0 };
    this.#inside = false;
  }

  /** The computer said what it is called, before or after it let this phone in. */
  named(name: string, os: string): void {
    if (this.#current) {
      Object.assign(this.#current, { name, os });
      this.#keep();
    }
  }

  /** The computer let this phone in. */
  entered(): void {
    this.#inside = true;
    this.#keep();
  }

  remove(id: string): void {
    this.#write(this.list().filter((host) => host.id !== id));
    forgetThumbnail(id);
  }

  #keep(): void {
    if (!this.#current || !this.#inside) {
      return;
    }
    const now = { ...this.#current, seen: Math.floor(Date.now() / 1000) };
    const others = this.list().filter((host) => host.id !== now.id);
    for (const { id } of others.slice(MAX_HOSTS - 1)) {
      forgetThumbnail(id);
    }
    this.#write([now, ...others.slice(0, MAX_HOSTS - 1)]);
  }

  #write(hosts: Host[]): void {
    try {
      this.#store.setItem(KEY, JSON.stringify(hosts));
    } catch {
      // Full or switched off: the invite field is still there.
    }
  }
}

export interface HostActions {
  connect(host: Host): void;
  remove(host: Host): void;
  /** Asks before `host` is removed, or stops asking with `null`. */
  ask(host: Host | null): void;
}

/** The list, with a question in place of the computer whose id is `asked`. */
export function hostList(
  hosts: readonly Host[],
  asked: string | null,
  locale: Locale,
  act: HostActions,
): TemplateResult | typeof nothing {
  if (hosts.length === 0) {
    return nothing;
  }
  return html`
    <ul class="hosts" data-testid="mobile-hosts">
      ${hosts.map((host) => html`<li>${host.id === asked ? question(host) : card(host)}</li>`)}
    </ul>
  `;

  function card(host: Host): TemplateResult {
    const fields = { peer_label: host.id, device_name: host.name, device_os: host.os };
    const image = thumbnailOf(host.id);
    return html`
      <button
        type="button"
        class="host"
        data-testid="mobile-host"
        aria-label=${`${t(locale, 'invite.connect')}: ${peerDisplayName(fields)}`}
        @click=${() => act.connect(host)}
      >
        <span class="host-picture">
          ${image === null ? lucide(P.monitor, undefined, 28) : html`<img src=${image} alt="" />`}
        </span>
        <span class="host-text">
          ${peerName(fields, locale)}
          <span class="host-seen">${relativeTime(host.seen, locale)}</span>
        </span>
      </button>
      <button
        type="button"
        class="host-remove"
        data-testid="mobile-host-remove"
        aria-label=${`${t(locale, 'history.remove')}: ${peerDisplayName(fields)}`}
        @click=${() => act.ask(host)}
      >
        ×
      </button>
    `;
  }

  function question(host: Host): TemplateResult {
    return html`
      <div class="host-question" role="group">
        <p>${t(locale, 'history.remove.confirm', host.name ?? host.id)}</p>
        <button
          type="button"
          class="danger"
          data-testid="mobile-host-remove-yes"
          @click=${() => act.remove(host)}
        >
          ${t(locale, 'history.remove')}
        </button>
        <button type="button" @click=${() => act.ask(null)}>${t(locale, 'invite.cancel')}</button>
      </div>
    `;
  }
}
