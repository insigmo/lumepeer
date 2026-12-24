// Runs the browser guest in a real, headless Chrome with a profile of its own
// and prints what it measured (plan batch 10, ADR 0200).
//
//   node run.mjs <web dir> <invite code> [secs] [extra fragment] [screenshot.png]
import { writeFile } from 'node:fs/promises';

import { launch, serve } from './chrome.mjs';

const [dir, code, secs = '40', extra = '', shot] = process.argv.slice(2);
const site = await serve(dir);
const chrome = await launch();

const fragment = new URLSearchParams(extra);
fragment.set('code', code);
fragment.set('secs', secs);
await chrome.call('Page.navigate', { url: `${site}/index.html#${fragment}` });
if (shot) {
  setTimeout(async () => {
    const { result } = await chrome.call('Page.captureScreenshot');
    await writeFile(shot, Buffer.from(result.data, 'base64'));
  }, 12_000);
}
const limit = setTimeout(() => finish(1), (Number(secs) + 45) * 1000);
let done;
for (let i = 0; i < 100 && !done; i++) {
  done = await chrome.evaluate('window.spike');
  if (!done) await new Promise((resolve) => setTimeout(resolve, 100));
}
console.log('browser:', JSON.stringify(done));
await finish(done?.error ? 1 : 0);

async function finish(status) {
  clearTimeout(limit);
  await chrome.close();
  process.exit(status);
}
