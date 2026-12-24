// `@tauri-apps/api/core` and `@tauri-apps/api/window` for the browser build
// (ADR 0203) and the phone's (ADR 0202): their Vite configurations put this
// module in place of the two, so the view window and everything it draws ask for
// the same things by the same names and get them from the session in this page.

import type { WebSession } from './session';

let session: WebSession | null = null;
let keysGrabbed = true;
const closing: (() => Promise<void> | void)[] = [];

/** Makes `next` the session every command below goes to. */
export function serve(next: WebSession): void {
  session = next;
}

export async function invoke(command: string, args?: Record<string, unknown>): Promise<unknown> {
  if (!session) {
    throw new Error('no session yet');
  }
  return session.invoke(command, args);
}

/** The Keyboard Lock API, which only Chromium has and TypeScript does not know. */
interface KeyboardLock {
  lock(): Promise<void>;
  unlock(): void;
}

function keyboard(): KeyboardLock | undefined {
  return (navigator as Navigator & { keyboard?: KeyboardLock }).keyboard;
}

/**
 * Takes the system's own chords for the host, or leaves them here. A browser
 * hands them over in full screen only, so this has no effect outside it.
 */
export function grabKeys(on: boolean): void {
  keysGrabbed = on;
  if (on && document.fullscreenElement) {
    keyboard()?.lock().catch(() => {
      // Refused: the chords stay with this machine, as in any other browser.
    });
  } else {
    keyboard()?.unlock();
  }
}

/** Takes the whole screen for the page, or gives it back. */
let takeScreen = async (on: boolean): Promise<void> => {
  if (on) {
    await document.documentElement.requestFullscreen({ navigationUI: 'hide' });
  } else if (document.fullscreenElement) {
    await document.exitFullscreen();
  }
};

/** Full screen where the page itself has none: in an application's WebView. */
export function screenBy(taking: (on: boolean) => Promise<void>): void {
  takeScreen = taking;
}

/** The part of a Tauri window the view uses, on the page's own window. */
export function getCurrentWindow(): {
  setFullscreen(on: boolean): Promise<void>;
  close(): Promise<void>;
  onCloseRequested(handler: () => Promise<void> | void): Promise<void>;
} {
  return {
    async setFullscreen(on) {
      await takeScreen(on);
      grabKeys(keysGrabbed);
    },
    async close() {
      for (const handler of closing) {
        await handler();
      }
    },
    async onCloseRequested(handler) {
      closing.push(handler);
    },
  };
}
