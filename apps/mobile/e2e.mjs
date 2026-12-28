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
// it is the port of WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS. With E2E_UDID, a
// simulator, and E2E_BUNDLE, the application in it, the address is Appium's.
//
// With E2E_ADB, how to call `adb`, the sizes of the text and of the display are
// changed during the session, and it has to live through that (ADR 0208).
//
// What the host received is on the rig's stderr.
import { execSync } from 'node:child_process';
import { writeFile } from 'node:fs/promises';
import { join } from 'node:path';

import { activityOf, appium, devtools, LARGER } from './e2e-drivers.mjs';

const [address, code, shots, linked] = process.argv.slice(2);
const MEASURE_MS = 10_000;
const wait = (ms) => new Promise((resolve) => setTimeout(resolve, ms));
let failed = 0;

const { E2E_UDID: udid, E2E_BUNDLE: bundle, E2E_ADB: adb } = process.env;
const page = udid
  ? await appium(address, { udid, bundle, link: `lumepeer://c#${code}` })
  : await devtools(address);
const { evaluate } = page;

/**
 * Gives the page `ms` of its own time. On GitHub's Mac an answer has been a
 * minute on its way and told of a picture that was not there when it left. A
 * page that does not answer at all pays for the time by the clock here.
 */
async function until(what, expression, ms = 30_000) {
  const started = Date.now();
  let left = ms;
  let before;
  while (left > 0) {
    const asked = Date.now();
    const answer = await evaluate(`(async () => {
      const at = Date.now();
      const value = await (async () => (${expression}))().catch(() => false);
      return { at, value: Boolean(value) };
    })()`).catch(() => undefined);
    if (answer?.value) {
      console.log(`ok   ${what} (${Date.now() - started} ms)`);
      return true;
    }
    await wait(50);
    left -= answer ? answer.at - (before ?? answer.at) : Date.now() - asked;
    before = answer?.at;
  }
  failed += 1;
  const says = (expression) => evaluate(expression).catch(({ message }) => message);
  console.log(`FAIL ${what}; the page shows: ${await says('document.body.innerText.slice(0, 300)')}`);
  console.log(`     clicked last: ${await says('window.clicked')}`);
  return undefined;
}

async function shoot(name) {
  if (shots) {
    await writeFile(join(shots, `${name}.png`), Buffer.from(await page.screenshot(), 'base64'));
  }
}

/** Clicks what has come to rest: a phone's keyboard moves the page as it goes. */
async function click(selector) {
  const there = await until(
    `${selector} to click`,
    `(async () => {
      const place = () => {
        const box = document.querySelector(${JSON.stringify(selector)})?.getBoundingClientRect();
        return box?.width > 0 ? [box.x, box.y, innerHeight].join() : null;
      };
      const before = place();
      await new Promise((resolve) => setTimeout(resolve, 400));
      return before !== null && before === place();
    })()`,
  );
  if (there) {
    await page.click(selector);
  }
}

async function finish(status) {
  await page.close();
  process.exit(status);
}

// First of all: before the form is there, the page may still be the empty one that
// the application's own takes the place of, with all that is put into it here.
await until('the form', `document.querySelector('[data-testid=mobile-invite]')`);
await evaluate(`{
  window.pictures = [];
  const { decode } = VideoDecoder.prototype;
  VideoDecoder.prototype.decode = function (chunk) {
    if (chunk.timestamp > 0) window.pictures.push([performance.now(), chunk.timestamp, chunk.byteLength]);
    return decode.call(this, chunk);
  };
}`);
await evaluate(`addEventListener('click', ({ target, clientX, clientY }) => {
  window.clicked = [clientX, clientY, innerHeight, target.outerHTML.slice(0, 80)].join(' ');
}, true)`);
console.log(await evaluate('navigator.userAgent'));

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
  await finish(1);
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

if (adb) {
  const activity = activityOf(adb);
  for (const [what, larger, before, size] of LARGER) {
    const was = await evaluate(size);
    execSync(`${adb} shell ${larger}`);
    await until(`a larger ${what}`, `${size} > ${was * 1.1}`);
    if (failed === 0) {
      const seen = await evaluate('window.pictures.length');
      await until('the picture goes on', `!document.querySelector('#view').hidden && window.pictures.length > ${seen + 20}`);
    }
    if (activity === undefined || activityOf(adb) !== activity) {
      failed += 1;
      console.log('FAIL the activity was made anew');
    }
    await shoot(`2-larger-${what}`);
    execSync(`${adb} shell ${before}`);
    if (failed > 0) {
      await finish(1);
    }
    await until(`the ${what} as before`, `Math.abs(${size} - ${was}) < ${was * 0.02}`);
  }
}

// A finger, which `view-touch.ts` turns into a click, and a key.
await page.touch('#screen');
await wait(500);
const clipboard = (command, args = '') =>
  `window.__TAURI_INTERNALS__.invoke('plugin:clipboard-manager|${command}', {${args}})`;
await until('the host clipboard is here', `${clipboard('read_text')}.then((text) => text === 'copied on the host')`);
await evaluate(clipboard('write_text', `text: 'copied on the phone'`));
await evaluate(`{
  for (const type of ['keydown', 'keyup']) {
    document.dispatchEvent(
      new KeyboardEvent(type, { bubbles: true, key: 'v', code: 'KeyV', ctrlKey: true }),
    );
  }
}`);

await click('[data-testid=toolbar-chat]');
await until('the host wrote', `document.querySelector('#chat-panel').textContent.includes('Hello from the host')`);
const height = await evaluate('visualViewport.height');
await click('.chat-input');
// A slow phone brings the keyboard late, and it would move what is clicked
// next. A computer has none to wait for.
for (let turn = 0; turn < 200 && (await evaluate('visualViewport.height')) === height; turn += 1) {
  await wait(100);
}
await page.write('.chat-input', 'Hello from the phone');
await click('.chat-send');
await until('the phone wrote', `document.querySelector('.chat-out')?.textContent.includes('Hello from the phone')`);

// The keyboard goes, and the page is as large as before it.
await evaluate('document.activeElement.blur()');
await until('the whole page again', `visualViewport.scale === 1 && visualViewport.height === ${height}`);
await wait(1_000);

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
// A second session in the same application: the computer is in the list now,
// under the name it said, and a tap away.
await until('the host in the list', `document.querySelector('[data-testid=mobile-host] .peer-label')?.textContent`);
await click('[data-testid=mobile-host]');
await until('a second session', `document.querySelector('#view') && !document.querySelector('#view').hidden`, 60_000);
await shoot('5-again');
console.log(failed === 0 ? 'all of it works' : `${failed} did not work`);
await finish(failed === 0 ? 0 : 1);
