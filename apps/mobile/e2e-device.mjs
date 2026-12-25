// An Android device for e2e-host.mjs and e2e-pair.mjs: what is on its screen and a finger on it,
// both through `adb`, so that nothing here is what the application says of
// itself. And the comparison of a guest's picture with that screen.

import { execFileSync } from 'node:child_process';
import { existsSync, readFileSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';

import { devtools } from './e2e-drivers.mjs';

export const APP = 'io.insigmo.lumepeer';
export const wait = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

const MAX = 256 * 1024 * 1024;
const ENTITIES = { amp: '&', lt: '<', gt: '>', quot: '"', apos: "'" };

const plain = (text) =>
  text
    .replace(/&#(\d+);/g, (_, code) => String.fromCodePoint(Number(code)))
    .replace(/&(amp|lt|gt|quot|apos);/g, (_, name) => ENTITIES[name]);

/** All the text of `nodes`, for a line of the log. */
export const words = (nodes) =>
  nodes.map(({ text }) => text).filter(Boolean).join(' | ').slice(0, 400);

/** Checks that go on after one that failed, with what `device` showed then in `out`. */
export function checks(device, out) {
  let failed = 0;
  return {
    /** Asks until the answer is `true`. Any other answer is what there was instead. */
    async check(what, ask, ms = 30_000) {
      const started = Date.now();
      let saw;
      do {
        try {
          saw = await ask();
        } catch (error) {
          saw = error.message;
        }
        if (saw === true) {
          console.log(`ok   ${what} (${Date.now() - started} ms)`);
          return true;
        }
        await wait(300);
      } while (Date.now() - started < ms);
      failed += 1;
      console.log(`FAIL ${what}; instead: ${String(saw).replaceAll('\n', ' / ')}`);
      writeFileSync(join(out, `failed-${device.serial}-${failed}.png`), device.screen());
      return false;
    },
    finish() {
      console.log(failed === 0 ? 'all of it works' : `${failed} did not work`);
      process.exit(failed === 0 ? 0 : 1);
    },
  };
}

/** What the launcher calls its two screens. */
export const HOME = /id\/workspace/;
export const RECENTS = /id\/(overview_panel|snapshot)/;

/** The names of what is on the screen. */
export const ids = (nodes) =>
  [...new Set(nodes.map((node) => node['resource-id']))].join(' ').slice(0, 600);

export class Device {
  constructor(serial) {
    this.serial = serial;
  }

  adb(...args) {
    try {
      return execFileSync('adb', ['-s', this.serial, ...args], {
        maxBuffer: MAX,
        stdio: ['ignore', 'pipe', 'pipe'],
        // A device that is stuck never answers.
        timeout: 60_000,
      });
    } catch ({ stdout, stderr, code = '' }) {
      throw new Error(`adb ${args[0]} on ${this.serial}: ${code} ${stdout}${stderr}`);
    }
  }

  shell(command) {
    return this.adb('shell', command).toString();
  }

  /** Everything the screen shows, by the system's own account. */
  async nodes() {
    const touchable = this.touchable();
    const dump = '/data/local/tmp/e2e.xml';
    const xml = this.adb(
      'exec-out',
      `uiautomator dump ${dump} >/dev/null; cat ${dump}; rm ${dump}`,
    ).toString();
    // The system puts every accessibility service aside while it looks, the
    // guest's finger included, and brings them back after.
    for (let left = 50; touchable && !this.touchable(); left -= 1) {
      if (left === 0) {
        throw new Error('the accessibility service did not come back');
      }
      await wait(200);
    }
    return [...xml.matchAll(/<node ([^>]*)>/g)].map(([, attributes]) => {
      const node = Object.fromEntries(
        [...attributes.matchAll(/([\w-]+)="([^"]*)"/g)].map(([, name, value]) => [name, plain(value)]),
      );
      const [left, top, right, bottom] = node.bounds.match(/-?\d+/g).map(Number);
      return { ...node, x: (left + right) / 2, y: (top + bottom) / 2 };
    });
  }

  /** The first thing on the screen whose text or description is like `what`. */
  async find(what) {
    return (await this.nodes()).find(
      (node) => what.test(node.text) || what.test(node['content-desc']),
    );
  }

  /**
   * Whether `press` brought the recent applications up. Asked again it presses
   * again, as a person would: the launcher of a busy emulator now and then
   * starts to open them and goes back.
   */
  async recents(press) {
    await press();
    let nodes = [];
    for (let look = 0; look < 3; look += 1) {
      nodes = await this.nodes();
      if (nodes.some((node) => RECENTS.test(node['resource-id']))) {
        return true;
      }
      await wait(500);
    }
    console.log('     no recent applications came');
    return ids(nodes);
  }

  /** The finger of the person who holds the device. */
  tap({ x, y }) {
    this.shell(`input tap ${Math.round(x)} ${Math.round(y)}`);
  }

  /** The activity in front, as `package/class`. */
  front() {
    return this.shell('dumpsys activity activities').match(/topResumedActivity=.*? ([\w.]+\/[\w.$]+)/)?.[1];
  }

  /** Whether the service that performs the guest's input is running. */
  touchable() {
    const [, bound] = this.shell('dumpsys accessibility').match(/Bound services:\{(.*)/) ?? [];
    return bound?.includes('Lumepeer') === true;
  }

  /** Opens the shade with the notifications and presses `what` in it. */
  async pressInShade(what) {
    this.shell('cmd statusbar expand-notifications');
    await wait(1500);
    let seen = [];
    for (let turn = 0; turn < 4; turn += 1) {
      seen = await this.nodes();
      const button = seen.find(({ text }) => what.test(text));
      if (button) {
        this.tap(button);
        await wait(500);
        this.shell('cmd statusbar collapse');
        return true;
      }
      // Folded, a notification shows no buttons.
      const mine = seen.findIndex(({ text }) => text === 'Lumepeer');
      const unfold = seen.slice(Math.max(mine, 0)).find((node) => node['content-desc'] === 'Expand');
      if (unfold) {
        this.tap(unfold);
      }
      await wait(1000);
    }
    return `the shade shows: ${words(seen)}`;
  }

  /**
   * Presses yes in a question of the system's own, and gives whose window it
   * was. The application's page is no such window.
   */
  async sayYes() {
    const nodes = await this.nodes();
    const yes = nodes.find(
      ({ text, package: whose }) =>
        whose !== APP && /^(Allow|Got it|Next|Start( now)?|Share screen)$/i.test(text),
    );
    if (!yes) {
      return null;
    }
    console.log(`     ${yes.package} asks: ${words(nodes)}`);
    this.tap(yes);
    await wait(1000);
    return yes.package;
  }

  /** Has the application show this screen, as a person does, and gives the invite. */
  async share(page, check) {
    const there = (id) => page.evaluate(`document.querySelector('[data-testid=${id}]') !== null`);
    await check('the offer to show this phone', () => there('share-start'));
    await page.click('[data-testid=share-start]');
    const asked = [];
    await check(
      'the screen is shown after the system was answered in its own windows',
      async () => {
        if (await there('share-copy')) {
          return asked.includes('com.android.systemui') || `nobody asked about the screen: ${asked}`;
        }
        asked.push(await this.sayYes());
        return `answered so far: ${asked.filter(Boolean)}`;
      },
      90_000,
    );
    await page.click('[data-testid=share-copy]');
    let code = '';
    await check('the page gives the invite', async () => {
      code = await page.evaluate(
        `window.__TAURI_INTERNALS__.invoke('plugin:clipboard-manager|read_text')`,
      );
      return code.startsWith('lumepeer1:') || code;
    });
    return code;
  }

  async open(what) {
    this.shell(`am start -W ${what}`);
    await wait(1500);
  }

  /** What the screen shows, as a PNG. */
  screen() {
    return this.adb('exec-out', 'screencap', '-p');
  }

  /** The application's page, once the application runs. */
  async page(port) {
    // One that came while the device was starting stays, whatever is said since.
    const slow = (await this.nodes()).find((node) => node['resource-id'] === 'android:id/aerr_wait');
    if (slow) {
      console.log('     a window about something slow is sent away');
      this.tap(slow);
      await wait(1000);
    }
    let pid = '';
    for (let left = 60; pid === '' && left > 0; left -= 1) {
      pid = this.shell(`pidof ${APP} || true`).trim();
      await wait(500);
    }
    this.adb('forward', `tcp:${port}`, `localabstract:webview_devtools_remote_${pid}`);
    return devtools(`http://127.0.0.1:${port}`);
  }
}

// --- pictures ------------------------------------------------------------------

/** The longer side two pictures are compared at. */
const COMPARED = 480;

export const sizeOfPng = (png) => ({ width: png.readUInt32BE(16), height: png.readUInt32BE(20) });

/** The last picture of `input` in shades of grey, `width` by `height`. */
function grey(input, format, { width, height }) {
  const pictures = execFileSync(
    'ffmpeg',
    ['-v', 'error', '-f', format, '-i', '-', '-fps_mode', 'passthrough', '-vf',
      `scale=${width}:${height}:flags=area`, '-pix_fmt', 'gray', '-f', 'rawvideo', '-'],
    { input, maxBuffer: MAX, stdio: ['pipe', 'pipe', 'ignore'] },
  );
  return pictures.subarray(pictures.length - width * height);
}

/**
 * The end of the H.264 stream in `file` from its last SPS on, which is where
 * the host began to encode the size it has now, and that size.
 */
export function lastSize(file) {
  const stream = existsSync(file) ? readFileSync(file) : Buffer.alloc(0);
  let at = stream.length;
  do {
    at = stream.lastIndexOf(Buffer.from([0, 0, 1]), at - 1);
    if (at < 0) {
      return null;
    }
  } while ((stream[at + 3] & 31) !== 7);
  const tail = stream.subarray(at);
  // Not through a pipe: ffprobe goes as soon as it has seen enough.
  writeFileSync(`${file}.end`, tail);
  const said = execFileSync(
    'ffprobe',
    ['-v', 'error', '-f', 'h264', '-i', `${file}.end`, '-show_entries', 'stream=width,height', '-of', 'csv=p=0'],
    { stdio: ['ignore', 'pipe', 'ignore'] },
  );
  const [width, height] = said.toString().split(',').map(Number);
  return width > 0 && height > 0 ? { tail, width, height } : null;
}

/**
 * How much two pictures are the same, 1 for quite the same and about 0 for two
 * that have nothing to do with each other: what is light in one is light in
 * the other. Any shade of compression passes, another screen does not. What lies
 * in `cover`, a box in pixels of the first picture, is not looked at.
 */
export function alike(png, input, format, cover = { x: 0, y: 0, width: 0, height: 0 }) {
  const { width, height } = sizeOfPng(png);
  const scale = COMPARED / Math.max(width, height);
  const size = { width: Math.round(width * scale), height: Math.round(height * scale) };
  const looked = (_, at) => {
    const [x, y] = [(at % size.width) / scale, Math.floor(at / size.width) / scale];
    return x < cover.x || x > cover.x + cover.width || y < cover.y || y > cover.y + cover.height;
  };
  const one = grey(png, 'png_pipe', size).filter(looked);
  const two = grey(input, format, size).filter(looked);
  const mean = (pixels) => pixels.reduce((sum, value) => sum + value, 0) / pixels.length;
  const [ofOne, ofTwo] = [mean(one), mean(two)];
  let [both, first, second] = [0, 0, 0];
  for (let at = 0; at < one.length; at += 1) {
    const [a, b] = [one[at] - ofOne, two[at] - ofTwo];
    both += a * b;
    first += a * a;
    second += b * b;
  }
  return both / Math.sqrt(first * second || 1);
}
