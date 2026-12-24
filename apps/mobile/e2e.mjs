// Goes through the application of ADR 0202 against `browser-spike-rig host
// --talk`: the way in, the picture, a finger, a key, the chat, the
// clipboard, a file each way, the way out and in again. The application runs already and lets itself be
// debugged, which only a debug build does.
//
//   node e2e.mjs <devtools address> <invite code> [dir for screenshots] [--linked]
//
// `--linked` says that a link with the code has opened the application.
//
// On a phone or an emulator the address is what `adb forward tcp:9222
// localabstract:webview_devtools_remote_<pid>` leads to. In a window on Windows
// it is the port of WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS.
//
// What the host received is on the rig's stderr.
import { writeFile } from 'node:fs/promises';
import { join } from 'node:path';

const [address, code, shots, linked] = process.argv.slice(2);
const MEASURE_MS = 10_000;
const wait = (ms) => new Promise((resolve) => setTimeout(resolve, ms));
let failed = 0;

async function attach() {
  for (let left = 60; ; left -= 1) {
    try {
      const pages = await (await fetch(`${address}/json`)).json();
      const page = pages.find(({ type, url }) => type === 'page' && url.includes('tauri'));
      if (page) {
        return page.webSocketDebuggerUrl;
      }
    } catch {
      // The WebView is not up yet.
    }
    if (left === 0) {
      throw new Error('no page to attach to');
    }
    await wait(1000);
  }
}

const socket = new WebSocket(await attach());
await new Promise((resolve, reject) => {
  socket.onopen = resolve;
  socket.onerror = reject;
});
const pending = new Map();
let id = 0;
socket.onmessage = ({ data }) => {
  const message = JSON.parse(data);
  pending.get(message.id)?.(message);
  pending.delete(message.id);
  if (message.method === 'Runtime.exceptionThrown') {
    console.log('  page:', message.params.exceptionDetails.exception?.description);
  } else if (message.method === 'Runtime.consoleAPICalled') {
    console.log('  page:', ...message.params.args.map((arg) => arg.value ?? arg.description));
  } else if (message.method === 'Log.entryAdded') {
    console.log('  page:', message.params.entry.text);
  }
};
const call = (method, params = {}) =>
  new Promise((resolve) => {
    id += 1;
    pending.set(id, resolve);
    socket.send(JSON.stringify({ id, method, params }));
  });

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

async function until(what, expression, ms = 30_000) {
  const started = Date.now();
  while (Date.now() - started < ms) {
    const value = await evaluate(expression).catch(() => undefined);
    if (value) {
      console.log(`ok   ${what} (${Date.now() - started} ms)`);
      return value;
    }
    await wait(50);
  }
  failed += 1;
  console.log(`FAIL ${what}; the page shows: ${await evaluate('document.body.innerText.slice(0, 300)')}`);
  return undefined;
}

async function shoot(name) {
  if (shots) {
    const { result } = await call('Page.captureScreenshot');
    await writeFile(join(shots, `${name}.png`), Buffer.from(result.data, 'base64'));
  }
}

/** A real click, which is what a WebView wants before sound. */
async function click(selector) {
  const at = await until(
    `${selector} to click`,
    `(() => {
      const box = document.querySelector(${JSON.stringify(selector)})?.getBoundingClientRect();
      return box?.width ? { x: box.x + box.width / 2, y: box.y + box.height / 2 } : null;
    })()`,
  );
  if (at) {
    for (const type of ['mouseMoved', 'mousePressed', 'mouseReleased']) {
      await call('Input.dispatchMouseEvent', { type, ...at, button: 'left', clickCount: 1 });
    }
  }
}

await call('Runtime.enable');
await call('Log.enable');
await call('Page.enable');
await evaluate(`{
  window.pictures = [];
  const { decode } = VideoDecoder.prototype;
  VideoDecoder.prototype.decode = function (chunk) {
    if (chunk.timestamp > 0) window.pictures.push([performance.now(), chunk.timestamp, chunk.byteLength]);
    return decode.call(this, chunk);
  };
}`);
console.log(await evaluate('navigator.userAgent'));

await until('the form', `document.querySelector('[data-testid=mobile-invite]')`);
if (linked) {
  await until(
    'the invite of the link',
    `document.querySelector('[data-testid=mobile-invite]').value.endsWith(${JSON.stringify(`#${code}`)})`,
  );
} else {
  await evaluate(`document.querySelector('[data-testid=mobile-invite]').value = ${JSON.stringify(code)}`);
}
await shoot('1-form');
await click('[data-testid=mobile-connect]');
await until('the picture', `!document.querySelector('#view').hidden && window.pictures.length > 5`, 60_000);
if (failed > 0) {
  await shoot('failed');
  process.exit(1);
}
await wait(3000);
await shoot('2-picture');

const measured = await evaluate(`(async () => {
  const canvas = document.querySelector('#screen');
  const box = canvas.getBoundingClientRect();
  const from = performance.now();
  const delays = [];
  const stamp = () => window.pictures.at(-1)[1] % 1000;
  let left = true;
  while (performance.now() - from < ${MEASURE_MS}) {
    const before = stamp();
    const sent = performance.now();
    left = !left;
    canvas.dispatchEvent(new PointerEvent('pointermove', {
      bubbles: true, pointerType: 'mouse',
      clientX: box.x + box.width * (left ? 0.3 : 0.5), clientY: box.y + box.height / 2,
    }));
    while (stamp() === before && performance.now() - sent < 2000) {
      await new Promise((resolve) => setTimeout(resolve, 1));
    }
    if (stamp() !== before) {
      const [at] = window.pictures.find(([at, stamp]) => at >= sent && stamp % 1000 !== before);
      delays.push(at - sent);
    }
    await new Promise((resolve) => setTimeout(resolve, 100 + Math.random() * 100));
  }
  const steady = window.pictures.filter(([at]) => at >= from);
  const seconds = ${MEASURE_MS / 1000};
  delays.sort((a, b) => a - b);
  return {
    fps: Math.round((steady.length / seconds) * 10) / 10,
    kbps: Math.round((steady.reduce((sum, [, , size]) => sum + size, 0) * 8) / 1000 / seconds),
    inputToPictureMs: { median: Math.round(delays[delays.length >> 1]), p90: Math.round(delays[Math.floor(delays.length * 0.9)]) },
  };
})()`);
console.log(JSON.stringify(measured));

// A finger, which `view-touch.ts` turns into a click, and a key.
const middle = await evaluate(`(() => {
  const box = document.querySelector('#screen').getBoundingClientRect();
  return { x: box.x + box.width / 2, y: box.y + box.height / 2 };
})()`);
await call('Input.dispatchTouchEvent', { type: 'touchStart', touchPoints: [middle] });
await call('Input.dispatchTouchEvent', { type: 'touchEnd', touchPoints: [] });
await wait(500);
const paste = { key: 'v', code: 'KeyV', windowsVirtualKeyCode: 86, modifiers: 2 };
const clipboard = (command, args = '') =>
  `window.__TAURI_INTERNALS__.invoke('plugin:clipboard-manager|${command}', {${args}})`;
await until('the host clipboard is here', `${clipboard('read_text')}.then((text) => text === 'copied on the host')`);
await evaluate(clipboard('write_text', `text: 'copied on the phone'`));
await call('Input.dispatchKeyEvent', { type: 'rawKeyDown', ...paste });
await call('Input.dispatchKeyEvent', { type: 'keyUp', ...paste });

await click('[data-testid=toolbar-chat]');
await until('the host wrote', `document.querySelector('#chat-panel').textContent.includes('Hello from the host')`);
await click('.chat-input');
await call('Input.insertText', { text: 'Hello from the phone' });
await click('.chat-send');
await until('the phone wrote', `document.querySelector('.chat-out')?.textContent.includes('Hello from the phone')`);

await click('[data-testid=toolbar-files]');
await click('[data-testid=file-accept]');
await until(
  'the file from the host',
  `document.querySelector('[data-testid=file-state]') && !document.querySelector('[data-testid=file-progress]')`,
);
await evaluate(`{
  const picked = new DataTransfer();
  picked.items.add(new File([new Uint8Array(3 * 1024 * 1024).fill(9)], 'from-the-phone.bin'));
  const input = document.querySelector('#files-panel input[type=file]');
  input.files = picked.files;
  input.dispatchEvent(new Event('change'));
}`);
await until(
  'the file to the host',
  `document.querySelectorAll('[data-testid=file-state]').length === 2 && !document.querySelector('[data-testid=file-progress]')`,
);
console.log('     ', await evaluate(`document.querySelector('#files-panel').innerText.replaceAll('\\n', ' | ')`));
await shoot('3-files');

await evaluate(`window.dispatchEvent(new PageTransitionEvent('pagehide'))`);
await until('the way out', `document.querySelector('[data-testid=web-ended]')?.textContent`);
await shoot('4-ended');
// A second session in the same application: the form comes back and works.
await click('[data-testid=mobile-connect]');
await until('a second session', `document.querySelector('#view') && !document.querySelector('#view').hidden`, 60_000);
await shoot('5-again');
console.log(failed === 0 ? 'all of it works' : `${failed} did not work`);
process.exit(failed === 0 ? 0 : 1);
