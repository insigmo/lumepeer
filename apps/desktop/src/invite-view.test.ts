// §21 punch-list item 6: sending the same request twice used to be possible
// and produced a run of errors. The rule the UI has to hold up is that one
// request goes out and the Connect button stays disabled until the far side
// has accepted or refused — which is *not* when `invite_connect` resolves.
import { render } from 'lit-html';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

const { invoke } = vi.hoisted(() => ({ invoke: vi.fn() }));
vi.mock('@tauri-apps/api/core', () => ({ invoke }));

let container: HTMLElement;

beforeEach(() => {
  vi.resetModules();
  invoke.mockReset();
  invoke.mockResolvedValue(undefined);
  container = document.createElement('div');
  document.body.appendChild(container);
});

afterEach(() => {
  container.remove();
});

type InviteView = typeof import('./invite-view');

async function load(): Promise<InviteView> {
  return import('./invite-view');
}

function connectButton(): HTMLButtonElement {
  const button = container.querySelector<HTMLButtonElement>('button.connect-btn');
  if (!button) {
    throw new Error('the connect form has no submit button');
  }
  return button;
}

/** Fills the ticket field and submits, the way a paste-and-click does. */
function submit(ticket: string): void {
  const input = container.querySelector<HTMLInputElement>('#ticket-input');
  const form = container.querySelector('form');
  if (!input || !form) {
    throw new Error('the connect form is not rendered');
  }
  input.value = ticket;
  form.dispatchEvent(new Event('submit', { bubbles: true, cancelable: true }));
}

/**
 * Lets the dial's own promise chain finish.
 *
 * The submit handler is deliberately not awaited by the DOM, and the sink goes
 * through a dynamic `import()` — all microtasks, so one macrotask turn is
 * enough and does not depend on counting `await`s inside the module.
 */
function settle(): Promise<void> {
  return new Promise((resolve) => {
    setTimeout(resolve, 0);
  });
}

describe('connect form: one request at a time', () => {
  // docs/bugs/02-connect-form.md, task 3: a disabled button used to be the
  // only sign an attempt was outstanding, with no way to give up on it. It is
  // now a working Cancel button instead — never disabled, so the guard
  // against a second request has to live in `attempt()`'s own
  // `isConnecting()` check, not in the DOM `disabled` attribute.
  it('offers Cancel once the dial resolves, because the host has not decided yet', async () => {
    const view = await load();
    render(view.connectPanel('en'), container);
    expect(connectButton().disabled).toBe(false);
    expect(connectButton().type).toBe('submit');

    submit('lumepeer1:abc');
    await settle();
    expect(invoke).toHaveBeenCalledWith('invite_connect', { args: { ticket: 'lumepeer1:abc' } });
    // `invite_connect` has already resolved here: the handshake landed. The
    // wait that matters — the host user's decision — is still outstanding.
    expect(view.isConnecting()).toBe(true);

    render(view.connectPanel('en'), container);
    expect(connectButton().type).toBe('button');
    expect(connectButton().disabled).toBe(false);
    expect(connectButton().textContent?.trim()).toBe('Cancel');
    expect(container.querySelector('[data-testid="connect-status"]')?.textContent?.trim()).toMatch(
      /^Connecting\.{1,3}$/,
    );

    view.setConnectPhase('connected');
    render(view.connectPanel('en'), container);
    expect(connectButton().type).toBe('submit');
    expect(connectButton().textContent?.trim()).toBe('Connect');
  });

  // ADR 0027: the dial runs off the actor loop, so `invite_connect` resolving
  // now means "the attempt started", not "the handshake landed". Cancel has
  // to stay available across both waits, or the user has no way to give up
  // on an attempt that is taking a while.
  it('offers Cancel through the dial as well as the decision', async () => {
    const view = await load();
    render(view.connectPanel('en'), container);

    submit('lumepeer1:abc');
    await settle();
    view.setConnectPhase('dialing', null);
    expect(view.isConnecting()).toBe(true);
    render(view.connectPanel('en'), container);
    expect(connectButton().type).toBe('button');
    expect(connectButton().disabled).toBe(false);

    view.setConnectPhase('awaiting_consent', null);
    expect(view.isConnecting()).toBe(true);

    view.setConnectPhase('connected', null);
    render(view.connectPanel('en'), container);
    expect(connectButton().type).toBe('submit');
  });

  // docs/bugs/02-connect-form.md, task 3: Cancel calls connect_cancel and
  // returns the form to idle without waiting for the next status poll, and
  // without showing a red error — cancelling is not a failure.
  it('cancels the outstanding attempt and returns to idle, with no error shown', async () => {
    const view = await load();
    render(view.connectPanel('en'), container);

    submit('lumepeer1:abc');
    await settle();
    view.setConnectPhase('awaiting_consent', null);
    render(view.connectPanel('en'), container);

    connectButton().click();
    await settle();
    expect(invoke).toHaveBeenCalledWith('connect_cancel');
    expect(view.isConnecting()).toBe(false);

    render(view.connectPanel('en'), container);
    expect(connectButton().type).toBe('submit');
    expect(connectButton().disabled).toBe(false);
    expect(container.querySelector('.connect-error')).toBeNull();
  });

  // docs/bugs/02-connect-form.md, task 2: the status line names which of the
  // three waits is outstanding, not just that one is.
  it('names which wait is outstanding in the status line', async () => {
    const view = await load();
    render(view.connectPanel('en'), container);

    submit('lumepeer1:abc');
    await settle();

    view.setConnectPhase('dialing', null);
    render(view.connectPanel('en'), container);
    expect(container.querySelector('[data-testid="connect-status"]')?.textContent).toContain(
      'Connecting',
    );

    view.setConnectPhase('awaiting_consent', null);
    render(view.connectPanel('en'), container);
    expect(container.querySelector('[data-testid="connect-status"]')?.textContent).toContain(
      'Waiting for the other device to answer',
    );

    view.setConnectPhase('awaiting_credentials', null);
    render(view.connectPanel('en'), container);
    expect(container.querySelector('[data-testid="connect-status"]')?.textContent).toContain(
      'The device is asking for a password',
    );

    view.setConnectPhase('connected', null);
    render(view.connectPanel('en'), container);
    expect(container.querySelector('[data-testid="connect-status"]')).toBeNull();
  });

  // Before ADR 0027 every transport failure reached the user as one sentence,
  // which is what sent the field report of ADR 0026 to the wrong machine.
  it('names the failure it was, not just that there was one', async () => {
    const view = await load();
    render(view.connectPanel('en'), container);

    submit('lumepeer1:abc');
    await settle();
    view.setConnectPhase('failed', 'DIAL_FAILED');
    render(view.connectPanel('en'), container);
    const message = container.querySelector('.connect-error')?.textContent ?? '';
    expect(message).toContain('Could not reach');
    expect(message).not.toContain('DIAL_FAILED');
  });

  // ADR 0089: a dropped session being got back is a wait of its own, and it
  // must not read as the restart wait, which promises a password prompt.
  it('shows the resume wait as its own panel, with a working cancel', async () => {
    const view = await load();
    view.setConnectPhase('resuming', null);
    render(view.connectPanel('en'), container);
    expect(view.isConnecting()).toBe(true);
    expect(container.querySelector('[data-testid="resume-waiting"]')?.textContent).toContain(
      'nobody is asked again',
    );
    expect(container.querySelector('[data-testid="reboot-waiting"]')).toBeNull();
    expect(container.querySelector('#ticket-input')).toBeNull();

    connectButton().click();
    await settle();
    expect(invoke).toHaveBeenCalledWith('connect_cancel');
  });

  it('says a session that could not be resumed needs a new connection', async () => {
    const view = await load();
    view.setConnectPhase('resuming', null);
    view.setConnectPhase('failed', 'SESSION_NOT_RESUMED');
    render(view.connectPanel('en'), container);
    expect(container.querySelector('.connect-error')?.textContent).toContain(
      'could not be resumed',
    );
  });

  it('falls back to the generic wording for a code it does not know', async () => {
    const view = await load();
    render(view.connectPanel('en'), container);

    submit('lumepeer1:abc');
    await settle();
    view.setConnectPhase('failed', 'SOMETHING_NEW');
    render(view.connectPanel('en'), container);
    expect(container.querySelector('.connect-error')?.textContent).toContain(
      'ended before it was accepted',
    );
  });

  // A fresh attempt must clear what the last one said, or the form shows a
  // stale failure underneath a live "Connecting..." button.
  it('clears the previous failure when a new attempt starts', async () => {
    const view = await load();
    render(view.connectPanel('en'), container);

    submit('lumepeer1:abc');
    await settle();
    view.setConnectPhase('failed', 'DIAL_FAILED');
    render(view.connectPanel('en'), container);
    expect(container.querySelector('.connect-error')).not.toBeNull();

    view.setConnectPhase('dialing', null);
    render(view.connectPanel('en'), container);
    expect(container.querySelector('.connect-error')).toBeNull();

    view.setConnectPhase('connected', null);
  });

  it('ignores a second submit while the first is still outstanding', async () => {
    const view = await load();
    render(view.connectPanel('en'), container);

    submit('lumepeer1:abc');
    await settle();
    expect(invoke).toHaveBeenCalledTimes(1);

    submit('lumepeer1:abc');
    submit('lumepeer1:abc');
    await settle();
    expect(invoke).toHaveBeenCalledTimes(1);

    view.setConnectPhase('connected');
  });

  it('reports a refusal in words rather than leaving the form silent', async () => {
    const view = await load();
    render(view.connectPanel('en'), container);

    submit('lumepeer1:abc');
    await settle();

    view.setConnectPhase('denied');
    render(view.connectPanel('en'), container);
    expect(connectButton().disabled).toBe(false);
    expect(container.querySelector('.connect-error')?.textContent).toContain('declined');
  });

  /// The `[object Object]` bug: Tauri rejects with a plain `{code, message}`
  /// object, not an `Error`, so stringifying it naively loses the message.
  it('shows the message from a rejected command, not [object Object]', async () => {
    invoke.mockRejectedValue({ code: 'BAD_TICKET', message: 'the invite is not valid or has expired' });
    const view = await load();
    render(view.connectPanel('en'), container);

    submit('nonsense');
    await settle();
    render(view.connectPanel('en'), container);
    expect(container.querySelector('.connect-error')).not.toBeNull();
    expect(container.querySelector('.connect-error')?.textContent).toContain(
      'the invite is not valid or has expired',
    );
    expect(container.querySelector('.connect-error')?.textContent).not.toContain('[object Object]');
  });
});

describe('invite code panel', () => {
  /** Creates an invite and renders the panel that shows it. */
  async function withCode(view: InviteView, code: string): Promise<void> {
    invoke.mockResolvedValue({ code });
    render(view.inviteCodePanel('en'), container);
    container.querySelector<HTMLButtonElement>('.create-btn')?.click();
    await vi.waitFor(() => {
      render(view.inviteCodePanel('en'), container);
      expect(container.querySelector('.code-box')).not.toBeNull();
    });
  }

  const CODE = `lumepeer1:${'x'.repeat(200)}`;

  // Two controls used to copy the code: the code box was a button as well as
  // the Copy button next to it. One affordance, on the button that says so.
  it('offers exactly one control that copies, and it is not the code itself', async () => {
    const view = await load();
    await withCode(view, CODE);

    const codeBox = container.querySelector('.code-box');
    expect(codeBox).not.toBeNull();
    expect(codeBox?.tagName).not.toBe('BUTTON');

    // The other button shows the QR code; it copies nothing (ADR 0192).
    const buttons = container.querySelectorAll('button:not([data-testid="invite-qr-open"])');
    expect(buttons).toHaveLength(1);
    expect(buttons[0]?.className).toBe('copy-btn');
    expect(buttons[0]?.textContent?.trim()).toBe('Copy invite code');
  });

  it('copies the whole code, not the truncated line on screen', async () => {
    const writeText = vi.fn().mockResolvedValue(undefined);
    Object.defineProperty(navigator, 'clipboard', {
      configurable: true,
      value: { writeText },
    });
    const view = await load();
    await withCode(view, CODE);

    container.querySelector<HTMLButtonElement>('.copy-btn')?.click();
    await vi.waitFor(() => {
      expect(writeText).toHaveBeenCalledWith(CODE);
    });
  });

  // The line is clipped by CSS, which jsdom has no layout engine to apply, so
  // what is pinned here is the part that survives without one: the whole code
  // is on `title` and can be read by hovering.
  it('keeps the whole code on title even though the line is truncated', async () => {
    const view = await load();
    await withCode(view, CODE);
    expect(container.querySelector('.code-box')?.getAttribute('title')).toBe(CODE);
  });

  // Reissuing retires every code handed out before it (ADR 0016). That is a
  // revoke, and it belongs in settings under a name that says so — not one
  // button below Copy.
  it('does not offer to reissue the code from the sidebar', async () => {
    const view = await load();
    await withCode(view, CODE);
    expect(container.querySelector('.create-btn')).toBeNull();
    expect(container.textContent).not.toContain('Refresh');
  });
});

describe('invite as a QR code (ADR 0192)', () => {
  const QR = {
    link: 'https://insigmo.github.io/lumepeer/c#lumepeer1:AAAA',
    svg: '<svg xmlns="http://www.w3.org/2000/svg"><path fill="#000000" d="M0 0"/></svg>',
    expires_at: 1_830_000_000,
  };

  async function open(view: InviteView): Promise<void> {
    invoke.mockImplementation((command: string) =>
      Promise.resolve(command === 'invite_qr' ? QR : { code: 'lumepeer1:AAAA' }),
    );
    render(view.inviteCodePanel('en'), container);
    container.querySelector<HTMLButtonElement>('.create-btn')?.click();
    await vi.waitFor(() => {
      render(view.inviteCodePanel('en'), container);
      expect(container.querySelector('[data-testid="invite-qr-open"]')).not.toBeNull();
    });
    container.querySelector<HTMLButtonElement>('[data-testid="invite-qr-open"]')?.click();
    await vi.waitFor(() => expect(view.isQrShown()).toBe(true));
    render(view.inviteQrPanel('en'), container);
  }

  it('draws the code already on screen, and says when it dies and who still asks', async () => {
    const view = await load();
    await open(view);
    expect(invoke).toHaveBeenCalledWith('invite_qr', { args: { code: 'lumepeer1:AAAA' } });
    const src = container.querySelector<HTMLImageElement>('.invite-qr-code')?.getAttribute('src');
    expect(src).toBe(`data:image/svg+xml,${encodeURIComponent(QR.svg)}`);
    expect(container.textContent).toContain('2027');
    expect(container.textContent).toContain('still asks');
  });

  it('closes on Escape and on its button', async () => {
    const view = await load();
    await open(view);
    container
      .querySelector('[data-testid="invite-qr"]')
      ?.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true }));
    expect(view.isQrShown()).toBe(false);

    await open(view);
    container.querySelector<HTMLButtonElement>('[data-testid="invite-qr-close"]')?.click();
    expect(view.isQrShown()).toBe(false);
  });

  it('says so when the code could not be drawn', async () => {
    const view = await load();
    invoke.mockImplementation((command: string) =>
      command === 'invite_qr'
        ? Promise.reject({ code: 'BAD_TICKET', message: 'no' })
        : Promise.resolve({ code: 'lumepeer1:AAAA' }),
    );
    render(view.inviteCodePanel('en'), container);
    container.querySelector<HTMLButtonElement>('.create-btn')?.click();
    await settle();
    render(view.inviteCodePanel('en'), container);
    container.querySelector<HTMLButtonElement>('[data-testid="invite-qr-open"]')?.click();
    await settle();
    render(view.inviteCodePanel('en'), container);
    expect(container.querySelector('.invite-error')).not.toBeNull();
    expect(view.isQrShown()).toBe(false);
  });
});

describe('an invite link that opened the app (ADR 0192)', () => {
  const CODE = 'lumepeer1:LINKED';

  it('fills the form in and dials nothing until Connect is pressed', async () => {
    const view = await load();
    view.onInviteStateChange(() => render(view.connectPanel('en'), container));
    render(view.connectPanel('en'), container);
    invoke.mockImplementation((command: string) =>
      Promise.resolve(command === 'invite_link_take' ? CODE : undefined),
    );
    await view.takeInviteLink();
    await settle();

    const input = container.querySelector<HTMLInputElement>('#ticket-input');
    expect(input?.value).toBe(CODE);
    expect(container.querySelector('[data-testid="link-filled"]')).not.toBeNull();
    // Neither the button nor the field: the next Enter must not be a dial.
    expect(container.contains(document.activeElement)).toBe(false);
    expect(invoke).not.toHaveBeenCalledWith('invite_connect', expect.anything());

    submit(CODE);
    await settle();
    expect(invoke).toHaveBeenCalledWith('invite_connect', { args: { ticket: CODE } });
    expect(container.querySelector('[data-testid="link-filled"]')).toBeNull();
  });

  it('waits for a running attempt to end before it touches the field', async () => {
    const view = await load();
    view.onInviteStateChange(() => render(view.connectPanel('en'), container));
    view.setConnectPhase('awaiting_consent');
    invoke.mockResolvedValue(CODE);
    await view.takeInviteLink();
    await settle();
    expect(container.querySelector<HTMLInputElement>('#ticket-input')?.value).toBe('');

    view.setConnectPhase('denied');
    await settle();
    expect(container.querySelector<HTMLInputElement>('#ticket-input')?.value).toBe(CODE);
  });

  it('leaves the form alone when no link is waiting', async () => {
    const view = await load();
    view.onInviteStateChange(() => render(view.connectPanel('en'), container));
    render(view.connectPanel('en'), container);
    invoke.mockResolvedValue(null);
    await view.takeInviteLink();
    await settle();
    expect(container.querySelector<HTMLInputElement>('#ticket-input')?.value).toBe('');
    expect(container.querySelector('[data-testid="link-filled"]')).toBeNull();
  });
});

describe('invite refresh (docs/bugs/05-settings-window.md, task 4)', () => {
  // The button that used to sit under Copy in the sidebar now lives in
  // settings, under a name that says what it does: reissuing retires every
  // code handed out before it (ADR 0016).
  it('revokes and reissues through invite_create when pressed', async () => {
    invoke.mockResolvedValue({ code: 'lumepeer1:new' });
    const view = await load();
    render(view.inviteRefreshPanel('en'), container);

    container.querySelector<HTMLButtonElement>('.invite-refresh-btn')?.click();
    await vi.waitFor(() => {
      // `renew` is what tells the host to retire the codes it handed out
      // before. Without it the host returns the live code unchanged, which is
      // what the sidebar asks for (ADR 0062).
      expect(invoke).toHaveBeenCalledWith('invite_create', {
        args: { role: 'view_only', renew: true },
      });
    });
  });

  it('asks the sidebar button for the code that is already live, not a new one', async () => {
    invoke.mockResolvedValue({ code: 'lumepeer1:live' });
    const view = await load();
    render(view.inviteCodePanel('en'), container);

    container.querySelector<HTMLButtonElement>('.create-btn')?.click();
    await vi.waitFor(() => {
      expect(invoke).toHaveBeenCalledWith('invite_create', {
        args: { role: 'view_only', renew: false },
      });
    });
  });

  // ADR 0170: a refused invite used to be an unhandled rejection, and the
  // button looked as if it had never been pressed.
  it('says why no code came back instead of doing nothing', async () => {
    invoke.mockRejectedValue({ code: 'HOST_SERVICE_REFUSED', message: 'refused' });
    const view = await load();
    const { t } = await import('./i18n');
    render(view.inviteCodePanel('en'), container);

    container.querySelector<HTMLButtonElement>('.create-btn')?.click();
    await vi.waitFor(() => {
      render(view.inviteCodePanel('en'), container);
      expect(container.querySelector('[data-testid="invite-error"]')?.textContent).toBe(
        t('en', 'invite.createFailed'),
      );
    });
    expect(container.querySelector<HTMLButtonElement>('.create-btn')?.disabled).toBe(false);
  });

  it('says the service is not running when nothing hosts this machine', async () => {
    invoke.mockRejectedValue({ code: 'HOST_SERVICE_UNREACHABLE', message: 'no answer' });
    const view = await load();
    const { t } = await import('./i18n');
    render(view.inviteCodePanel('en'), container);

    container.querySelector<HTMLButtonElement>('.create-btn')?.click();
    await vi.waitFor(() => {
      render(view.inviteCodePanel('en'), container);
      expect(container.querySelector('[data-testid="invite-error"]')?.textContent).toBe(
        t('en', 'status.unreachable'),
      );
    });
  });

  it('names what the button does rather than saying "Refresh"', async () => {
    const view = await load();
    render(view.inviteRefreshPanel('en'), container);
    const button = container.querySelector('.invite-refresh-btn');
    expect(button?.textContent?.trim()).toBe('Revoke current code and issue a new one');
  });
});

describe('credentials form: a refused password can be corrected', () => {
  function credentialsSubmitButton(): HTMLButtonElement {
    const button = container.querySelector<HTMLButtonElement>('button.credentials-submit');
    if (!button) {
      throw new Error('the credentials form has no submit button');
    }
    return button;
  }

  /** Fills the password field and submits, the way typing and Enter does. */
  function submitCredentials(password: string): void {
    const input = container.querySelector<HTMLInputElement>('#device-password');
    const form = container.querySelector('form.credentials-form');
    if (!input || !form) {
      throw new Error('the credentials form is not rendered');
    }
    input.value = password;
    form.dispatchEvent(new Event('submit', { bubbles: true, cancelable: true }));
  }

  // docs/bugs/02-connect-form.md, task 4: `submitting` used to be reset only
  // on a phase change, and a bad password leaves the phase at
  // `awaiting_credentials` — so the submit button, and with it implicit
  // submission on Enter, stayed disabled forever after one wrong guess.
  it('lets a second, corrected password reach unattended_submit', async () => {
    const view = await load();
    view.setConnectPhase('awaiting_credentials');
    render(view.credentialsPanel('en'), container);

    submitCredentials('wrong-password');
    await settle();
    expect(invoke).toHaveBeenCalledWith('unattended_submit', {
      args: { password: 'wrong-password', code: null, remember: false },
    });

    view.setConnectPhase('awaiting_credentials', 'UNATTENDED_BAD_PASSWORD');
    render(view.credentialsPanel('en'), container);
    expect(credentialsSubmitButton().disabled).toBe(false);

    submitCredentials('right-password');
    await settle();
    expect(invoke).toHaveBeenCalledWith('unattended_submit', {
      args: { password: 'right-password', code: null, remember: false },
    });

    view.setConnectPhase('connected');
  });
});

describe('remembered hosts', () => {
  it('reconnects by label, never by handing the invite code back to the webview', async () => {
    const view = await load();
    await view.reconnect('host-ab12');
    expect(invoke).toHaveBeenCalledWith('history_connect', {
      args: { peer: 'host-ab12', terminal_only: false, files_only: false },
    });
    view.setConnectPhase('connected');
  });

  it('asks for the files alone when the file manager is what was picked', async () => {
    const view = await load();
    await view.reconnect('host-ab12', 'files');
    expect(invoke).toHaveBeenCalledWith('history_connect', {
      args: { peer: 'host-ab12', terminal_only: false, files_only: true },
    });
    view.setConnectPhase('connected');
  });
});

// ADR 0169 §3, pack 07: a remembered host that no longer takes the remembered
// password because this computer has a new guest key gets one line saying so.
describe('a new guest key', () => {
  function hint(): Element | null {
    return container.querySelector('[data-testid="guest-key-hint"]');
  }

  it('is explained when a remembered host asks its person instead', async () => {
    invoke.mockImplementation(async (command: string) => command === 'guest_key_hint');
    const view = await load();
    await view.reconnect('host-ab12');
    view.setConnectPhase('awaiting_consent');
    await settle();
    expect(invoke).toHaveBeenCalledWith('guest_key_hint', { args: { peer: 'host-ab12' } });
    render(view.connectPanel('en'), container);
    expect(hint()?.textContent).toContain('new guest key');
    view.setConnectPhase('connected');
  });

  it('is asked about once per attempt, and only for a remembered host', async () => {
    const view = await load();
    render(view.connectPanel('en'), container);
    submit('lumepeer1:code');
    await settle();
    view.setConnectPhase('awaiting_consent');
    await settle();
    expect(invoke).not.toHaveBeenCalledWith('guest_key_hint', expect.anything());

    view.setConnectPhase('idle');
    await view.reconnect('host-ab12');
    view.setConnectPhase('failed', 'REJECTED');
    view.setConnectPhase('denied');
    await settle();
    const asks = invoke.mock.calls.filter(([command]) => command === 'guest_key_hint');
    expect(asks).toHaveLength(1);
    render(view.connectPanel('en'), container);
    expect(hint()).toBeNull();
  });

  it('is not asked about when the host took the password as before', async () => {
    const view = await load();
    await view.reconnect('host-ab12');
    view.setConnectPhase('awaiting_credentials', null, false, null, true);
    view.setConnectPhase('connected');
    await settle();
    expect(invoke).not.toHaveBeenCalledWith('guest_key_hint', expect.anything());
  });
});
