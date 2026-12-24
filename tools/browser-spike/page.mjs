// Goes through the real page of ADR 0203 in a headless Chrome, against
// `browser-spike-rig host --talk` behind a relay on this machine: the way in,
// the picture, a key, the chat, the clipboard, a file each way, the way out.
//
//   node page.mjs <dist-web> <invite code> [secs to measure] [dir for screenshots]
//
// What the host received is on the rig's stderr.
import { mkdtemp, readdir, rm, stat, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';

import { launch, serve } from './chrome.mjs';

const [dir, code, secs = '20', shots] = process.argv.slice(2);
// The page's policy knows no plain `http:` relay, which only a test has.
const RELAY = 'http://127.0.0.1:3340 ws://127.0.0.1:3340';
const site = await serve(dir, (page) => page.replace("connect-src 'self'", `$& ${RELAY}`));
const downloads = await mkdtemp(join(tmpdir(), 'lumepeer-page-'));
const chrome = await launch(
  '--autoplay-policy=user-gesture-required',
  // Its own downloads would land among the page's.
  '--disable-component-update',
  '--disable-background-networking',
);

const wait = (ms) => new Promise((resolve) => setTimeout(resolve, ms));
let failed = 0;

async function until(what, expression, ms = 20_000) {
  const started = Date.now();
  while (Date.now() - started < ms) {
    const value = await chrome.evaluate(expression).catch(() => undefined);
    if (value) {
      console.log(`ok   ${what} (${Date.now() - started} ms)`);
      return value;
    }
    await wait(50);
  }
  failed += 1;
  const shown = await chrome.evaluate('document.body.innerText.slice(0, 300)').catch(() => '');
  console.log(`FAIL ${what}; the page shows: ${shown}`);
  return undefined;
}

async function shoot(name) {
  if (shots) {
    const { result } = await chrome.call('Page.captureScreenshot');
    await writeFile(join(shots, `${name}.png`), Buffer.from(result.data, 'base64'));
  }
}

/** A real click, which is what a browser wants before sound and clipboard. */
async function click(selector) {
  const at = await until(
    `${selector} to click`,
    `(() => {
      const box = document.querySelector(${JSON.stringify(selector)})?.getBoundingClientRect();
      return box?.width ? { x: box.x + box.width / 2, y: box.y + box.height / 2 } : null;
    })()`,
  );
  for (const type of ['mouseMoved', 'mousePressed', 'mouseReleased']) {
    await chrome.call('Input.dispatchMouseEvent', { type, ...at, button: 'left', clickCount: 1 });
  }
}

async function key(name, keyCode, modifiers = 0) {
  const known = { key: name, code: `Key${name.toUpperCase()}`, windowsVirtualKeyCode: keyCode };
  for (const type of ['keyDown', 'keyUp']) {
    await chrome.call('Input.dispatchKeyEvent', { type, modifiers, ...known });
  }
}

await chrome.call('Log.enable');
await chrome.browser('Browser.grantPermissions', {
  origin: site,
  permissions: ['clipboardReadWrite', 'clipboardSanitizedWrite'],
});
await chrome.browser('Browser.setDownloadBehavior', {
  behavior: 'allow',
  downloadPath: downloads,
});
// When each picture is handed to the decoder, and what the host stamped on it.
await chrome.call('Page.addScriptToEvaluateOnNewDocument', {
  source: `{
    window.pictures = [];
    const { decode } = VideoDecoder.prototype;
    VideoDecoder.prototype.decode = function (chunk) {
      if (chunk.timestamp > 0) window.pictures.push([performance.now(), chunk.timestamp, chunk.byteLength]);
      return decode.call(this, chunk);
    };
  }`,
});

await chrome.call('Page.navigate', { url: `${site}/index.html#${code}` });
await until('the page asks', `document.querySelector('[data-testid=web-connect]')`);
await shoot('1-ask');
await click('[data-testid=web-connect]');
await until('the host is asked', `document.querySelector('[data-testid=web-status]')`);
await until('the picture', `!document.querySelector('#view').hidden && window.pictures.length > 5`);
if (failed > 0) {
  await chrome.close();
  process.exit(1);
}
await wait(3000);
await shoot('2-picture');

const measured = await chrome.evaluate(`(async () => {
  const canvas = document.querySelector('#screen');
  const from = performance.now();
  const delays = [];
  const stamp = () => window.pictures.at(-1)[1] % 1000;
  let x = 200;
  while (performance.now() - from < ${Number(secs) * 1000}) {
    const before = stamp();
    const sent = performance.now();
    x = x === 200 ? 260 : 200;
    canvas.dispatchEvent(new PointerEvent('pointermove', { bubbles: true, pointerType: 'mouse', clientX: x, clientY: 300 }));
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
  const span = (steady.at(-1)[0] - steady[0][0]) / 1000;
  delays.sort((a, b) => a - b);
  return {
    fps: +(steady.length / span).toFixed(1),
    kbps: Math.round((steady.reduce((sum, [, , bytes]) => sum + bytes, 0) * 8) / 1000 / span),
    inputToPictureMs: {
      p50: Math.round(delays[Math.floor(delays.length * 0.5)]),
      p90: Math.round(delays[Math.floor(delays.length * 0.9)]),
      n: delays.length,
    },
  };
})()`);
console.log('page:', JSON.stringify(measured));

await click('#screen');
await key('a', 65);
await until('the host clipboard is here', `navigator.clipboard.readText().then((t) => t === 'copied on the host')`);
await chrome.evaluate(`navigator.clipboard.writeText('copied in the page')`);
await key('v', 86, 2);

await click('[data-testid=toolbar-chat]');
await until('the host wrote', `document.querySelector('#chat-panel').textContent.includes('Hello from the host')`);
await click('.chat-input');
await chrome.call('Input.insertText', { text: 'Hello from the page' });
await click('.chat-send');
await until('the page wrote', `document.querySelector('.chat-out')?.textContent.includes('Hello from the page')`);

await click('[data-testid=toolbar-files]');
await click('[data-testid=file-accept]');
await until('the file from the host', `document.querySelector('[data-testid=file-state]')`);
await wait(500);
for (const name of await readdir(downloads)) {
  console.log(`     saved ${name}, ${(await stat(join(downloads, name))).size} bytes`);
}
const file = join(downloads, 'from-the-page.bin');
await writeFile(file, Buffer.alloc(3 * 1024 * 1024, 9));
const { result: input } = await chrome.call('Runtime.evaluate', {
  expression: `document.querySelector('#files-panel input[type=file]')`,
});
await chrome.call('DOM.setFileInputFiles', { files: [file], objectId: input.result.objectId });
await until(
  'the file to the host',
  `document.querySelectorAll('[data-testid=file-state]').length === 2 && !document.querySelector('[data-testid=file-progress]')`,
);
await shoot('3-files');

await chrome.evaluate(`window.dispatchEvent(new PageTransitionEvent('pagehide'))`);
await until('the way out', `document.querySelector('[data-testid=web-ended]')?.textContent`);
await shoot('4-ended');
await chrome.close();
await rm(downloads, { recursive: true, force: true });
console.log(failed === 0 ? 'all of it works' : `${failed} did not work`);
process.exit(failed === 0 ? 0 : 1);
