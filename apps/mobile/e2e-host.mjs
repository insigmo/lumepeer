// A phone as a host (ADR 0212): the application shows the screen of a device,
// and a guest that is told what to do (`browser-spike-rig drive`) looks at it
// and uses it. What came of it is read off the device by `adb` and off the
// guest's picture, never from what the application says it did.
//
//   node e2e-host.mjs <serial of the device> <the rig> <dir for what it saw>
//
// Expects the application installed, its accessibility service switched on and
// nobody else at the device. ffmpeg decodes the guest's picture.
import { spawn } from 'node:child_process';
import { appendFileSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';

import { alike, APP, checks, Device, HOME, ids, lastSize, RECENTS, sizeOfPng, wait, words } from './e2e-device.mjs';
import { activityOf, LARGER } from './e2e-drivers.mjs';

const [serial, rig, out] = process.argv.slice(2);
const phone = new Device(serial);
/** How much of the screen a guest's picture has to be. */
const ALIKE = 0.95;
/** How long a host lets a guest wait for the person, in seconds, or a little less. */
const NO_ANSWER = 55;
/** Rows and a page of Android's settings, which every image has. */
const ROW = /^Network & internet$/;
const OTHER_ROW = /^Connected devices$/;
const INSIDE_ROW = /^Airplane mode$/;
const SETTINGS = 'com.android.settings';
const TURNS = 6;
const TYPED = 'Hello, Привет';

const { check, finish } = checks(phone, out);

/** The scripted guest, from its first knock on. */
class Guest {
  said = '';
  status = null;
  /** When it ended. */
  ended = null;

  constructor(name, code) {
    this.file = join(out, `${name}.h264`);
    this.name = name;
    this.child = spawn(rig, ['drive', code, this.file], { stdio: ['pipe', 'ignore', 'pipe'] });
    this.child.stderr.on('data', (data) => {
      this.said += data;
      appendFileSync(join(out, `${name}.log`), data);
    });
    this.child.on('exit', (status) => {
      this.status = status;
      this.ended = Date.now();
    });
    // One that is gone takes no more orders, and that is checked elsewhere.
    this.child.stdin.on('error', () => undefined);
  }

  /** Whether it has said `word`, which it puts a time before, or what it said. */
  has(word) {
    return new RegExp(`^"?\\d+ ms: ${word}`, 'm').test(this.said) || `${this.name} says: ${this.said.slice(-200)}`;
  }

  order(...lines) {
    this.child.stdin.write(`${lines.join('\n')}\n`);
  }

  /** Clicks what the device shows as `what`. */
  async click(what) {
    let node;
    await check(`the phone shows ${what}`, async () => {
      node = await phone.find(what);
      return node !== undefined || words(await phone.nodes());
    });
    if (!node) {
      return;
    }
    const { width, height } = sizeOfPng(phone.screen());
    const part = (at, whole) => Math.round((at / whole) * 1000);
    this.order(`move ${part(node.x, width)} ${part(node.y, height)}`, 'down', 'wait 60', 'up');
  }

  /** Whether its picture is the device's screen of this moment, in its shape. */
  sees() {
    const picture = lastSize(this.file);
    if (!picture) {
      return 'no picture';
    }
    const screen = phone.screen();
    const { width, height } = sizeOfPng(screen);
    const { tail, width: theirs, height: tall } = picture;
    // The host rounds each side down to an even number.
    if (Math.abs(theirs / tall - width / height) > 0.01) {
      return `${theirs}x${tall} of a screen of ${width}x${height}`;
    }
    const same = alike(screen, tail, 'h264');
    return same >= ALIKE || `a picture that is ${same.toFixed(3)} of the screen`;
  }

  async leave() {
    this.child.stdin.end();
    await check(`${this.name} left`, () => this.status === 0 || this.said.slice(-200));
  }
}

const settings = () => phone.open(`-n ${SETTINGS}/.Settings --activity-clear-task`);

/** Whether the settings are at the page one of `rows` is on, and not at `other`. */
async function shows(row, other) {
  const nodes = await phone.nodes();
  const has = (what) => nodes.some(({ text }) => what.test(text));
  return (has(row) && !has(other)) || words(nodes);
}

const page = await phone.page(9223);
const { evaluate } = page;
const says = async (id) =>
  (await evaluate(`document.querySelector('[data-testid=${id}]') !== null`)) ||
  (await evaluate('document.body.innerText.slice(0, 300)'));

const code = await phone.share(page, check);

// --- nobody answers ---------------------------------------------------------------

const ignored = new Guest('ignored', code);
await check('the phone asks about a guest', () => says('share-asked'), 60_000);
const asked = Date.now();
await check(
  'a guest nobody answers is refused within a minute',
  async () => {
    const waited = Math.round(((ignored.ended ?? Date.now()) - asked) / 1000);
    const refused = ignored.ended !== null && ignored.has('no session') === true;
    return (refused && waited >= NO_ANSWER) || `after ${waited} s: ${ignored.said}`;
  },
  (NO_ANSWER + 20) * 1000,
);
ignored.child.kill();
// One that had to be put away is missed only when its connection times out, and
// until then the phone would take an answer for it.
await check('the phone is ready for the next guest', () => says('share-copy'), 60_000);

// --- control ------------------------------------------------------------------------

const guest = new Guest('control', code);
await check('the phone asks about the second guest', () => says('share-asked'), 60_000);
await page.click('[data-testid=share-allow]');
await check('the guest is in', () => guest.has('Connected'));
await check('it sees this screen, in its shape', () => guest.sees(), 60_000);
await settings();
await check('it sees another application', () => guest.sees());

await guest.click(ROW);
await check('its tap opened what is under it', () => shows(INSIDE_ROW, OTHER_ROW));
await check('it sees what it opened', () => guest.sees());
guest.order('right');
await check('Back went back', () => shows(OTHER_ROW, INSIDE_ROW));

const inSettings = () => phone.front()?.startsWith(`${SETTINGS}/`) === true;
async function search() {
  await guest.click(/^Search settings$/i);
  await check('its tap opened the search', () => !inSettings() || phone.front());
  await wait(2000);
  guest.order(`type ${TYPED}`);
}
await search();
await check(
  'what it typed is in the field, in both alphabets',
  async () => {
    // The search is an application of its own, and on a new device the system
    // may end it under the guest's hands: "Killing ... change <its name>".
    if (inSettings()) {
      console.log('     the search went away');
      await search();
    }
    const field = (await phone.nodes()).find((node) => node.class === 'android.widget.EditText');
    return field?.text === TYPED || `a field with ${field?.text}`;
  },
  60_000,
);

await settings();
await check('Recent apps came up', () => phone.recents(() => guest.order('key e015 0 0')));
guest.order('middle');
await check('Home went home', async () => {
  const nodes = await phone.nodes();
  const has = (id) => nodes.some((node) => id.test(node['resource-id']));
  return (has(HOME) && !has(RECENTS)) || ids(nodes);
});
await check('it sees the home screen', () => guest.sees());

await settings();
// More than once: a turn that goes wrong only now and then has been there.
for (let turn = 1; turn <= TURNS; turn += 1) {
  phone.shell(`settings put system user_rotation ${turn % 2}`);
  await check(`turn ${turn} of the screen`, () => {
    const { width, height } = sizeOfPng(phone.screen());
    return width > height === (turn % 2 === 1) || `${width}x${height}`;
  });
  await check('its picture turned with it', () => guest.sees());
}
writeFileSync(join(out, 'control.png'), phone.screen());

await phone.open(`-n ${APP}/.MainActivity`);
const adb = `adb -s ${serial}`;
const activity = activityOf(adb);
for (const [what, larger, before, size] of LARGER) {
  const was = await evaluate(size);
  phone.shell(larger);
  await check(`a larger ${what}`, async () => (await evaluate(`${size} > ${was * 1.1}`)) || evaluate(size));
  await check('it sees that', () => guest.sees());
  await check('in the same activity', () => activity !== undefined && activityOf(adb) === activity, 1);
  phone.shell(before);
}
await check('it is still in', () => guest.status === null || guest.said.slice(-200), 1);
await guest.leave();

// --- view only, answered from the notification, ended by the person ---------------------

await settings();
const viewer = new Guest('viewer', code);
await check('the viewer asks', () => viewer.has('AwaitingConsent'), 60_000);
await check('the notification took the answer', () => phone.pressInShade(/^Allow view only$/i));
await check('the viewer is in', () => viewer.has('Connected'));
await check('it sees this screen too', () => viewer.sees(), 60_000);
await viewer.click(ROW);
viewer.order('wait 100', 'middle');
// As long as a tap may take to show, and then some.
await wait(5000);
await check('its tap and its buttons do nothing', () => shows(OTHER_ROW, INSIDE_ROW), 1);
await phone.open('-a android.settings.DISPLAY_SETTINGS');
await check('its picture goes on', () => viewer.sees());
await check('it is still in', async () => viewer.status === null || viewer.said, 1);
await check('the notification stops it', () => phone.pressInShade(/^Stop showing$/i));
await check('the session is over for the viewer', () => viewer.has('over'));
await phone.open(`-n ${APP}/.MainActivity`);
await check('the screen is not shown any more', () => says('share-start'));

await page.close();
finish();
