// A phone that looks at a phone: the same application on two devices, one shows
// its screen (ADR 0212) and the other one watches and uses it (ADR 0202). What
// came of it is read off the two screens by `adb`.
//
//   node e2e-pair.mjs <serial of the host> <serial of the guest> <dir for what they saw>
//
// Expects the application installed on both, and the accessibility service
// switched on at the host. ffmpeg compares the two screens.
import { execFileSync } from 'node:child_process';

import { alike, APP, checks, Device, HOME, RECENTS, sizeOfPng, words } from './e2e-device.mjs';

const [hostSerial, guestSerial, out] = process.argv.slice(2);
const host = new Device(hostSerial);
const guest = new Device(guestSerial);
const { check, finish } = checks(guest, out);
/** Less than for a guest without a window, whose picture nobody has scaled. */
const ALIKE = 0.9;
/** How far the shadow of the toolbar falls, in pixels of the page. */
const SHADOW = 24;
const ROW = /^Network & internet$/;
const OTHER_ROW = /^Connected devices$/;
const INSIDE_ROW = /^Airplane mode$/;

const settings = () => host.open('-n com.android.settings/.Settings --activity-clear-task');

async function shows(row, other) {
  const nodes = await host.nodes();
  const has = (what) => nodes.some(({ text }) => what.test(text));
  return (has(row) && !has(other)) || words(nodes);
}

/** Where `selector` is on the guest's page, in pixels of the screen. */
const boxOf = (selector, more = 0) =>
  seen.evaluate(`(() => {
    const { x, y, width, height } = document.querySelector('${selector}').getBoundingClientRect();
    return [x - ${more}, y - ${more}, width + 2 * ${more}, height + 2 * ${more}]
      .map((side) => side * devicePixelRatio);
  })()`);

/** Where the host's picture is on the guest's screen, in pixels of it. */
async function picture() {
  const box = await boxOf('#screen');
  const view = (await guest.nodes()).find((node) => node.class === 'android.webkit.WebView');
  const [left, top] = view.bounds.match(/-?\d+/g).map(Number);
  const [x, y, width, height] = box;
  return { x: left + x, y: top + y, width, height };
}

/** Whether the guest's screen has the host's on it, in its shape. */
async function sees() {
  const { x, y, width, height } = await picture();
  const screen = host.screen();
  const size = sizeOfPng(screen);
  if (Math.abs(width / height - size.width / size.height) > 0.01) {
    return `${Math.round(width)}x${Math.round(height)} of a screen of ${size.width}x${size.height}`;
  }
  const part = execFileSync(
    'ffmpeg',
    ['-v', 'error', '-f', 'png_pipe', '-i', '-', '-vf',
      `crop=${[width, height, x, y].map(Math.floor).join(':')}`, '-f', 'image2pipe', '-c:v', 'png', '-'],
    { input: guest.screen(), maxBuffer: 64 * 1024 * 1024, stdio: ['pipe', 'pipe', 'ignore'] },
  );
  // The toolbar lies on the picture: where, in pixels of the host's screen.
  const [on, bar] = [await boxOf('#screen'), await boxOf('[data-testid=toolbar]', SHADOW)];
  const scale = size.width / width;
  const cover = {
    x: (bar[0] - on[0]) * scale,
    y: (bar[1] - on[1]) * scale,
    width: bar[2] * scale,
    height: bar[3] * scale,
  };
  const same = alike(screen, part, 'png_pipe', cover);
  return same >= ALIKE || `a picture that is ${same.toFixed(3)} of the screen`;
}

/** The guest's finger on what the host shows. */
const touch = (what) =>
  check(`the guest's finger is on ${what}`, async () => {
    const there = await host.find(what);
    if (!there) {
      return words(await host.nodes());
    }
    const { x, y, width, height } = await picture();
    const size = sizeOfPng(host.screen());
    guest.tap({ x: x + (there.x / size.width) * width, y: y + (there.y / size.height) * height });
    return true;
  });

/** One of the three buttons a phone has, which stay on the folded toolbar. */
const press = (button) =>
  check(`the guest's finger is on ${button}`, async () => {
    await seen.click(`[data-testid=toolbar-phone-${button}]`);
    return true;
  });

// --- the way in -------------------------------------------------------------------

await host.open(`-n ${APP}/.MainActivity`);
const shown = await host.page(9223);
const code = await host.share(shown, check);

await guest.open(`-a android.intent.action.VIEW -d 'lumepeer://c#${code}' ${APP}`);
const seen = await guest.page(9224);
await check('the guest has the invite of the link', () =>
  seen.evaluate(`document.querySelector('[data-testid=mobile-invite]')?.value.endsWith('#${code}')`));
await seen.click('[data-testid=mobile-connect]');
await check('the host asks about the guest', async () => {
  await guest.sayYes();
  return shown.evaluate(`document.querySelector('[data-testid=share-asked]') !== null`);
}, 60_000);
await shown.click('[data-testid=share-allow]');
await check('the guest has a picture', () => seen.evaluate(`!document.querySelector('#view').hidden`));
// The first time an application takes the whole screen the system says how to
// leave it, over the picture.
await check('the guest was told how to leave the full screen', async () =>
  (await guest.sayYes()) !== null || 'nothing was said');
await check('the guest sees the host, in its shape', sees, 60_000);

// --- its fingers ------------------------------------------------------------------------

await settings();
await check('it sees another application', sees);
await touch(ROW);
await check('its tap opened what is under it', () => shows(INSIDE_ROW, OTHER_ROW));
await check('it sees what it opened', sees);
await press('back');
await check('its Back went back', () => shows(OTHER_ROW, INSIDE_ROW));
await check('its Recent apps came up', () => host.recents(() => press('recents')));
await press('home');
await check('its Home went home', async () => {
  const nodes = await host.nodes();
  const has = (id) => nodes.some((node) => id.test(node['resource-id']));
  return (has(HOME) && !has(RECENTS)) || words(nodes);
});

await settings();
host.shell('settings put system user_rotation 1');
await check('its picture turned with the host', sees);
host.shell('settings put system user_rotation 0');
await check('and back', sees);

await check('the notification stops it', () => host.pressInShade(/^Stop showing$/i));
await check('the session is over for the guest', () =>
  seen.evaluate(`Boolean(document.querySelector('[data-testid=web-ended]')?.textContent)`));

await Promise.all([shown.close(), seen.close()]);
finish();
