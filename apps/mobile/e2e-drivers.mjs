// How e2e.mjs reaches into the application's page: over the devtools protocol
// of a Chromium WebView (Android, Windows), or through Appium, the one way into
// a WebView on an iPhone. Both give the same handful of functions.

import { execSync } from 'node:child_process';
import { request } from 'node:http';
import { json } from 'node:stream/consumers';

const wait = (ms) => new Promise((resolve) => setTimeout(resolve, ms));
const TRIES = 60;
/** A page or a device that is stuck never answers. */
const ANSWER_MS = 60_000;

/** Asks once a second until there is an answer. */
async function patiently(what, ask) {
  for (let left = TRIES; left > 0; left -= 1) {
    const got = await ask().catch(() => undefined);
    if (got) {
      return got;
    }
    await wait(1000);
  }
  throw new Error(`no ${what}`);
}

/** In a page: how wide a line of text is there, which grows with the system's text size. */
const LINE = `(() => {
  const line = document.createElement('span');
  line.textContent = 'as wide as the system wants it';
  line.style.cssText = 'position: absolute; white-space: nowrap; font: 20px sans-serif';
  document.body.append(line);
  const { width } = line.getBoundingClientRect();
  line.remove();
  return width;
})()`;

/**
 * What a person makes larger in the settings: by which command, by which it is
 * as before, and what of it a page shows.
 */
export const LARGER = [
  ['text', 'settings put system font_scale 1.3', 'settings put system font_scale 1.0', LINE],
  ['display', 'wm density 500', 'wm density reset', 'devicePixelRatio'],
];

/**
 * The name `adb` has for the application's activity. Another one is an activity
 * made anew, whose page started over (ADR 0208). The page from before says
 * nothing about that: it goes on where nobody sees it.
 */
export const activityOf = (adb) =>
  execSync(`${adb} shell dumpsys activity io.insigmo.lumepeer/.MainActivity`)
    .toString()
    .match(/Local Activity (\w+)/)?.[1];

/** The devtools protocol at `address`. */
export async function devtools(address) {
  const page = await patiently('page to attach to', async () => {
    const pages = await (await fetch(`${address}/json`)).json();
    return pages.find(({ type, url }) => type === 'page' && url.includes('tauri'));
  });
  const socket = new WebSocket(page.webSocketDebuggerUrl);
  await new Promise((resolve, reject) => {
    socket.onopen = resolve;
    socket.onerror = reject;
  });
  const pending = new Map();
  let id = 0;
  const heard = {
    'Runtime.exceptionThrown': ({ exceptionDetails }) => exceptionDetails.exception?.description,
    'Runtime.consoleAPICalled': ({ args }) =>
      args.map((arg) => arg.value ?? arg.description).join(' '),
    'Log.entryAdded': ({ entry }) => entry.text,
  };
  socket.onmessage = ({ data }) => {
    const message = JSON.parse(data);
    pending.get(message.id)?.(message);
    pending.delete(message.id);
    if (message.method in heard) {
      console.log('  page:', heard[message.method](message.params));
    }
  };
  const call = (method, params = {}) =>
    new Promise((resolve, reject) => {
      if (socket.readyState !== WebSocket.OPEN) {
        reject(new Error('the page is gone'));
        return;
      }
      id += 1;
      const late = setTimeout(() => reject(new Error(`no answer to ${method}`)), ANSWER_MS);
      pending.set(id, (message) => {
        clearTimeout(late);
        resolve(message);
      });
      socket.send(JSON.stringify({ id, method, params }));
    });
  for (const domain of ['Runtime', 'Log', 'Page']) {
    await call(`${domain}.enable`);
  }

  async function evaluate(expression) {
    const { result } = await call('Runtime.evaluate', {
      expression,
      awaitPromise: true,
      returnByValue: true,
    });
    if (result?.exceptionDetails) {
      throw new Error(result.exceptionDetails.exception?.description ?? 'the page threw');
    }
    return result?.result?.value;
  }
  const middle = (selector) =>
    evaluate(`(() => {
      const box = document.querySelector(${JSON.stringify(selector)}).getBoundingClientRect();
      return { x: box.x + box.width / 2, y: box.y + box.height / 2 };
    })()`);

  return {
    evaluate,
    /** A real click, which is what a WebView wants before sound. */
    async click(selector) {
      const at = await middle(selector);
      // All at once. Pressed, a button takes the focus from a field, the
      // keyboard goes and the page grows: a release that came after that would
      // be beside the button.
      await Promise.all(
        ['mouseMoved', 'mousePressed', 'mouseReleased'].map((type) =>
          call('Input.dispatchMouseEvent', { type, ...at, button: 'left', clickCount: 1 }),
        ),
      );
    },
    async touch(selector) {
      const at = await middle(selector);
      await call('Input.dispatchTouchEvent', { type: 'touchStart', touchPoints: [at] });
      await call('Input.dispatchTouchEvent', { type: 'touchEnd', touchPoints: [] });
    },
    write: (_selector, text) => call('Input.insertText', { text }),
    async screenshot() {
      // Android draws the picture past the page, so the page's own screenshot
      // has a hole there: the device takes it.
      const { E2E_SCREENSHOT: take } = process.env;
      if (take) {
        return execSync(take, { maxBuffer: 64 * 1024 * 1024, timeout: ANSWER_MS }).toString('base64');
      }
      const { result } = await call('Page.captureScreenshot');
      return result.data;
    },
    close: async () => socket.close(),
  };
}

/**
 * Appium at `address`, driving the application `bundle` in the simulator
 * `udid`, opened by `link`. The page has to be built without its content
 * security policy, which forbids what Appium runs scripts with.
 */
export async function appium(address, { bundle, udid, link }) {
  const ask = async (method, path, body) => {
    // Not `fetch`: it gives up after five minutes, and a first session may take longer.
    const answer = await new Promise((resolve, reject) => {
      const headers = { 'content-type': 'application/json' };
      request(`${address}${path}`, { method, headers }, resolve)
        .on('error', reject)
        .end(body && JSON.stringify(body));
    });
    const { value } = await json(answer);
    if (answer.statusCode >= 400) {
      throw new Error(`${path}: ${value.message}`);
    }
    return value;
  };
  await patiently('Appium', () => ask('GET', '/status'));
  const { sessionId } = await ask('POST', '/session', {
    capabilities: {
      alwaysMatch: {
        platformName: 'iOS',
        'appium:automationName': 'XCUITest',
        'appium:udid': udid,
        'appium:bundleId': bundle,
        // A tap by the system and not an event made by a script.
        'appium:nativeWebTap': true,
        'appium:noReset': true,
        // Whoever listens to the system's log takes one of the three processors
        // of GitHub's Mac, whatever is said in it.
        'appium:skipLogCapture': true,
        'appium:simulatorStartupTimeout': 600_000,
        // Its window is one more program for a small machine to draw.
        'appium:isHeadless': true,
        'appium:wdaLaunchTimeout': 600_000,
        'appium:newCommandTimeout': 300,
      },
    },
  });
  const at = `/session/${sessionId}`;
  await ask('POST', `${at}/execute/sync`, {
    script: 'mobile: deepLink',
    args: [{ url: link, bundleId: bundle }],
  });
  const name = await patiently('page to attach to', async () =>
    (await ask('GET', `${at}/contexts`)).find((context) => context.startsWith('WEBVIEW')),
  );
  await ask('POST', `${at}/context`, { name });
  await ask('POST', `${at}/timeouts`, { script: 60_000 });

  const element = async (selector) =>
    Object.values(await ask('POST', `${at}/element`, { using: 'css selector', value: selector }))[0];
  const click = async (selector) =>
    ask('POST', `${at}/element/${await element(selector)}/click`, {});

  return {
    async evaluate(expression) {
      const body = expression.startsWith('{') ? expression : `{ return (${expression}); }`;
      const { value, error } = await ask('POST', `${at}/execute/async`, {
        script: `const done = arguments[arguments.length - 1];
          (async () => ${body})().then(
            (value) => done({ value: value === undefined ? null : value }),
            (error) => done({ error: String(error) }));`,
        args: [],
      });
      if (error) {
        throw new Error(error);
      }
      return value ?? undefined;
    },
    click,
    touch: click,
    write: async (selector, text) =>
      ask('POST', `${at}/element/${await element(selector)}/value`, { text }),
    screenshot: () => ask('GET', `${at}/screenshot`),
    close: () => ask('DELETE', at),
  };
}
