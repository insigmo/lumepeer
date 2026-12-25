// This phone's screen for somebody at a computer (ADR 0212): offering it,
// answering who comes, and ending it. The host itself is `host.rs`; this asks
// it how things stand and says so.

import { html, nothing, type TemplateResult } from 'lit-html';

import { type Locale, t } from '../i18n';

/** `Sharing` of `host.rs`. */
export interface Sharing {
  shown: boolean;
  /** Whether the service that performs the guest's input is switched on. */
  touch: boolean;
  code: string | null;
  guest: { label: string; name: string; waiting: boolean; control: boolean } | null;
}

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
  #failed = false;
  #copied = false;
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
    try {
      this.#state = await this.host.invoke<Sharing>('share_state');
    } catch {
      // An application without this: nothing is shown.
      this.#state = null;
    }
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

  async start(): Promise<void> {
    if (this.#starting) {
      return;
    }
    this.#starting = true;
    this.#failed = false;
    this.host.draw();
    const say = (key: Parameters<typeof t>[1]): string => t(this.locale, key);
    try {
      // A no to the system's question is an answer, and nothing is said of it.
      await this.host.invoke<boolean>('share', {
        texts: {
          shown: say('share.heading'),
          watched: say('share.heading'),
          asked: say('share.asked'),
          somebody: say('share.somebody'),
          allow: say('consent.action.allowFull'),
          view: say('consent.action.allowView'),
          deny: say('consent.action.deny'),
          stop: say('share.stop'),
        },
      });
    } catch {
      this.#failed = true;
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

  async #copy(code: string): Promise<void> {
    await this.host.copy(code);
    this.#copied = true;
    this.host.draw();
    setTimeout(() => {
      this.#copied = false;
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
      ${this.#failed
        ? html`<p class="problem" role="alert">${t(this.locale, 'share.failed')}</p>`
        : nothing}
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
    const { guest, code, touch } = this.#state ?? { guest: null, code: null, touch: true };
    return html`
      ${guest === null ? this.#invite(code) : this.#guest(guest)} ${touch ? nothing : this.#noTouch()}
      ${this.#button('share.stop', 'stop', () => void this.#do('share_stop'))}
    `;
  }

  #invite(code: string | null): TemplateResult {
    if (code === null) {
      return html`<p role="status">${t(this.locale, 'share.preparing')}</p>`;
    }
    return html`
      <p>${t(this.locale, 'share.hint')}</p>
      ${this.#button('share.send', 'send', () => void this.#do('send_link', { link: code }), true)}
      ${this.#button(
        this.#copied ? 'share.copied' : 'share.copy',
        'copy',
        () => void this.#copy(code),
      )}
      ${this.#button('share.renew', 'renew', () => void this.#do('share_renew'))}
    `;
  }

  #guest({ label, name, waiting, control }: NonNullable<Sharing['guest']>): TemplateResult {
    const who = name === '' ? t(this.locale, 'share.somebody') : name;
    if (waiting) {
      return html`
        <p role="alert" data-testid="share-asked">
          ${t(this.locale, 'consent.request.title', who)}
        </p>
        ${this.#button(
          'consent.action.allowFull',
          'allow',
          () => this.#answer(label, 'control'),
          true,
        )}
        ${this.#button('consent.action.allowView', 'view', () => this.#answer(label, 'view'))}
        ${this.#button('consent.action.deny', 'deny', () => this.#answer(label, 'no'))}
      `;
    }
    return html`
      <p role="status" data-testid="share-guest">
        ${t(this.locale, control ? 'share.controlling' : 'share.watching', who)}
      </p>
      ${this.#button('share.disconnect', 'disconnect', () => this.#answer(label, 'no'))}
    `;
  }

  #noTouch(): TemplateResult {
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
