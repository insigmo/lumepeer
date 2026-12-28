// A computer with a device password, seen from the phone application (ADR 0217):
// the list it is in after the first time, the password that is kept, the one
// that is not, and the note of a computer that only shows itself. The host is
// `browser-spike-rig host --film --direct --password`.
//
//   node e2e-password.mjs <devtools address> <invite code> [dir for screenshots]
import { writeFile } from 'node:fs/promises';
import { join } from 'node:path';

import { devtools } from './e2e-drivers.mjs';

const [address, code, shots] = process.argv.slice(2);
const PASSWORD = 'correct horse';
const wait = (ms) => new Promise((resolve) => setTimeout(resolve, ms));
const page = await devtools(address);
const { evaluate } = page;

async function shoot(name) {
  if (shots) {
    await writeFile(join(shots, `${name}.png`), Buffer.from(await page.screenshot(), 'base64'));
  }
}

async function finish(status) {
  await page.close();
  process.exit(status);
}

async function until(what, expression, ms = 60_000) {
  const started = Date.now();
  while (Date.now() - started < ms) {
    if (await evaluate(`Boolean(${expression})`).catch(() => false)) {
      console.log(`ok   ${what} (${Date.now() - started} ms)`);
      return;
    }
    await wait(50);
  }
  const shown = await evaluate('document.body.innerText.slice(0, 300)').catch(({ message }) => message);
  console.log(`FAIL ${what}; the page shows: ${shown}`);
  await shoot('failed');
  await finish(1);
}

const at = (id) => `document.querySelector('[data-testid=${id}]')`;
const press = (id) => evaluate(`${at(id)}.click()`);
const PICTURE = `!document.querySelector('#view').hidden && document.querySelector('#screen').width > 300`;
const ASKED = `document.querySelector('input[name=password]')`;

async function answer(password, remember) {
  await until('the password is asked for', ASKED);
  await evaluate(`{
    document.querySelector('input[name=password]').value = ${JSON.stringify(password)};
    ${at('remember-password')}.checked = ${remember};
    document.querySelector('#gate form').requestSubmit();
  }`);
}

async function leave() {
  await wait(1500);
  await evaluate(`window.dispatchEvent(new PageTransitionEvent('pagehide'))`);
  await until('the way out', at('web-ended'));
}

await until('the form', at('mobile-invite'));
await evaluate(`${at('mobile-invite')}.value = ${JSON.stringify(code)}`);
await press('mobile-connect');
await until('the picture', PICTURE);
await leave();
await until('the computer in the list', `${at('mobile-host')}?.querySelector('.peer-label')?.textContent`);
await shoot('1-list');

await press('mobile-host');
await until('the password is asked for', ASKED);
await shoot('2-password');
await answer('wrong', true);
await until('a wrong one is refused', `document.querySelector('.problem')`);
await answer(PASSWORD, true);
await until('the picture', PICTURE);
await until('why nothing here moves it', `!document.querySelector('#watch-only').hidden`);
await wait(2000);
await shoot('3-view-only');
await leave();

await evaluate(`{
  window.asked = false;
  new MutationObserver(() => { window.asked ||= ${ASKED} !== null; })
    .observe(document.querySelector('#gate'), { childList: true, subtree: true });
}`);
await press('mobile-host');
await until('the picture', PICTURE);
// The page is a fresh one for each session, so the question would be there.
console.log(`ok   no question the third time: ${await evaluate('window.asked !== true')}`);
await leave();

await press('mobile-host-remove');
await until('a question first', at('mobile-host-remove-yes'));
await shoot('4-remove');
await press('mobile-host-remove-yes');
await until('an empty list', `!${at('mobile-hosts')}`);
await evaluate(`${at('mobile-invite')}.value = ${JSON.stringify(code)}`);
await press('mobile-connect');
await until('the password is gone with the computer', ASKED);
console.log('all of it works');
await finish(0);
