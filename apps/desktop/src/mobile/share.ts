// This phone's screen for somebody at a computer (ADR 0212): offering it,
// answering who comes, and ending it. The host itself is `host.rs`; this asks
// it how things stand and says so.

import { html, nothing, type TemplateResult } from 'lit-html';

import { type Locale, t } from '../i18n';

/** `Sharing` of `host.rs`. */
export interface Sharing {
  shown: boolean;
  /** Whether this application has the service that performs a guest's input. */
  hands: boolean;
  /** Whether it is switched on. */
  touch: boolean;
  code: string | null;
  /** `control` is what the person allowed, which without `touch` waits. */
  guest: { label: string; name: string; waiting: boolean; control: boolean } | null;
}

/** An invite as `share_qr` of `host.rs` draws it. */
interface Drawn {
  link: string;
  svg: string;
}

/** `NO_ENCODER` of `host.rs`. */
const NO_ENCODER = 'no encoder';

/** What this needs of the application. */
export interface ShareHost {
  invoke<T>(command: string, args?: Record<string, unknown>): Promise<T>;
  copy(text: string): Promise<void>;
  /** Draws the page again. */
  draw(): void;
}

/** Said at every look: a guest at the door should not be kept waiting. */
const LOOK_MS = 700;
const COPIED_MS = 1500;

export class Share {
  #state: Sharing | null = null;
  #starting = false;
  #failed: 'share.failed' | 'share.noEncoder' | null = null;
  /** Whether it ended without a press of "Stop" here. */
  #ended = false;
  #stopping = false;
  #copied: string | null = null;
  #drawn: (Drawn & { code: string }) | null = null;
  #timer: ReturnType<typeof setInterval> | null = null;

  constructor(
    private readonly host: ShareHost,
    private readonly locale: Locale,
  ) {}

  /** Whether the screen is being shown, and the page has nothing else to say. */
  get on(): boolean {
    return this.#state?.shown === true;
  }

  /** Looks once: the page may be new and the screen shown since before it. */
  async look(): Promise<void> {
    const before = JSON.stringify(this.#state);
    const was = this.on;
    try {
      this.#state = await this.host.invoke<Sharing>('share_state');
    } catch {
      // An application without this: nothing is shown.
      this.#state = null;
    }
    if (this.on !== was) {
      this.#ended = was && !this.#stopping;
      this.#stopping = false;
    }
    await this.#draw(this.#state?.code ?? null);
    if (this.on && this.#timer === null) {
      this.#timer = setInterval(() => void this.look(), LOOK_MS);
    } else if (!this.on && this.#timer !== null) {
      clearInterval(this.#timer);
      this.#timer = null;
    }
    if (JSON.stringify(this.#state) !== before) {
      this.host.draw();
    }
  }

  /** Has a new invite drawn. Without a drawing there is still the code. */
  async #draw(code: string | null): Promise<void> {
    if (code === null) {
      this.#drawn = null;
    } else if (this.#drawn?.code !== code) {
      try {
        this.#drawn = { code, ...(await this.host.invoke<Drawn>('share_qr', { code })) };
      } catch {
        this.#drawn = null;
      }
    }
  }

  async start(): Promise<void> {
    if (this.#starting) {
      return;
    }
    this.#starting = true;
    this.#failed = null;
    this.host.draw();
    const say = (key: Parameters<typeof t>[1]): string => t(this.locale, key);
    try {
      // A no to the system's question is an answer, and nothing is said of it.
      await this.host.invoke<boolean>('share', {
        texts: {
          shown: say('share.heading'),
          asked: say('share.asked'),
          somebody: say('share.somebody'),
          allow: say('consent.action.allowFull'),
          view: say('consent.action.allowView'),
          deny: say('consent.action.deny'),
          stop: say('share.stop'),
        },
      });
    } catch (why) {
      this.#failed = why === NO_ENCODER ? 'share.noEncoder' : 'share.failed';
    }
    this.#starting = false;
    await this.look();
    this.host.draw();
  }

  async #do(command: string, args?: Record<string, unknown>): Promise<void> {
    await this.host.invoke(command, args).catch(() => undefined);
    await this.look();
  }

  #answer(label: string, answer: 'control' | 'view' | 'no'): void {
    void this.#do('share_answer', { label, answer });
  }

  async #copy(text: string): Promise<void> {
    await this.host.copy(text);
    this.#copied = text;
    this.host.draw();
    setTimeout(() => {
      this.#copied = null;
      this.host.draw();
    }, COPIED_MS);
  }

  #button(key: Parameters<typeof t>[1], id: string, act: () => void, primary = false): TemplateResult {
    return html`<button
      type="button"
      class=${primary ? 'primary' : ''}
      data-testid="share-${id}"
      @click=${act}
    >
      ${t(this.locale, key)}
    </button>`;
  }

  /** Offers to show this phone, under the form for seeing a computer. */
  offer(): TemplateResult {
    return html`
      <hr />
      <p>${t(this.locale, 'share.lead')}</p>
      ${this.#ended
        ? html`<p role="status" data-testid="share-ended">${t(this.locale, 'share.ended')}</p>`
        : nothing}
      ${this.#failed === null
        ? nothing
        : html`<p class="problem" role="alert">${t(this.locale, this.#failed)}</p>`}
      <button
        type="button"
        data-testid="share-start"
        ?disabled=${this.#starting}
        @click=${() => void this.start()}
      >
        ${t(this.locale, 'share.offer')}
      </button>
    `;
  }

  /** The page while the screen is shown. */
  panel(): TemplateResult {
    const { guest, code, hands, touch } = this.#state ?? {
      guest: null,
      code: null,
      hands: true,
      touch: true,
    };
    // Whoever was let in to look needs nothing switched on.
    const looks = guest !== null && !guest.waiting && !guest.control;
    return html`
      ${guest === null ? this.#invite(code) : this.#guest(guest, hands, touch)}
      ${touch || looks ? nothing : this.#noTouch(hands)}
      ${this.#button('share.stop', 'stop', () => void this.#stop())}
    `;
  }

  async #stop(): Promise<void> {
    this.#stopping = true;
    await this.#do('share_stop');
  }

  #invite(code: string | null): TemplateResult {
    if (code === null) {
      return html`<p role="status">${t(this.locale, 'share.preparing')}</p>`;
    }
    const link = this.#drawn?.link ?? code;
    const copy = (key: Parameters<typeof t>[1], id: string, text: string) =>
      this.#button(this.#copied === text ? 'share.copied' : key, id, () => void this.#copy(text));
    return html`
      ${this.#drawn === null
        ? nothing
        : html`<img
            class="invite"
            data-testid="share-qr"
            alt=${t(this.locale, 'invite.qr.title')}
            src=${`data:image/svg+xml,${encodeURIComponent(this.#drawn.svg)}`}
          />`}
      <p>${t(this.locale, 'share.hint')}</p>
      <p class="quiet">${t(this.locale, 'share.locked')}</p>
      ${this.#button('share.send', 'send', () => void this.#do('send_link', { link }), true)}
      ${this.#drawn === null ? nothing : copy('invite.qr.copyLink', 'copy-link', link)}
      ${copy('share.copy', 'copy', code)}
      ${this.#button('share.renew', 'renew', () => void this.#do('share_renew'))}
    `;
  }

  #guest(
    { label, name, waiting, control }: NonNullable<Sharing['guest']>,
    hands: boolean,
    touch: boolean,
  ): TemplateResult {
    const who = name === '' ? t(this.locale, 'share.somebody') : name;
    if (waiting) {
      return html`
        <p role="alert" data-testid="share-asked">
          ${t(this.locale, 'consent.request.title', who)}
        </p>
        ${hands
          ? this.#button(
              'consent.action.allowFull',
              'allow',
              () => this.#answer(label, 'control'),
              true,
            )
          : nothing}
        ${this.#button(
          'consent.action.allowView',
          'view',
          () => this.#answer(label, 'view'),
          !hands,
        )}
        ${this.#button('consent.action.deny', 'deny', () => this.#answer(label, 'no'))}
      `;
    }
    return html`
      <p role="status" data-testid="share-guest">
        ${t(this.locale, control && touch ? 'share.controlling' : 'share.watching', who)}
      </p>
      ${this.#button('share.disconnect', 'disconnect', () => this.#answer(label, 'no'))}
    `;
  }

  #noTouch(hands: boolean): TemplateResult {
    if (!hands) {
      return html`<p data-testid="share-no-hands">${t(this.locale, 'share.touch.none')}</p>`;
    }
    return html`
      <p data-testid="share-no-touch">${t(this.locale, 'share.touch.off')}</p>
      ${this.#button(
        'share.touch.open',
        'touch',
        () => void this.#do('touch_settings', { restricted: false }),
      )}
      <p class="quiet">${t(this.locale, 'share.touch.restricted')}</p>
      ${this.#button(
        'share.touch.app',
        'app',
        () => void this.#do('touch_settings', { restricted: true }),
      )}
    `;
  }
}
