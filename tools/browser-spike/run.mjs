// Runs the browser guest in a real, headless Chrome with a profile of its own
// and prints what it measured (plan batch 10, ADR 0200).
//
//   node run.mjs <web dir> <invite code> [secs] [extra fragment] [screenshot.png]
//
// No dependencies: a static server, and the DevTools protocol over Node's own
// WebSocket (Node 22 or newer).
import { spawn } from 'node:child_process';
import { mkdtemp, readFile, rm, writeFile } from 'node:fs/promises';
import { createServer } from 'node:http';
import { tmpdir } from 'node:os';
import { extname, join, normalize } from 'node:path';

const [dir, code, secs = '40', extra = '', shot] = process.argv.slice(2);
const chrome = process.env.CHROME ?? 'C:/Program Files/Google/Chrome/Application/chrome.exe';
const types = { '.html': 'text/html', '.js': 'text/javascript', '.wasm': 'application/wasm' };

const server = createServer(async (request, response) => {
  const path = normalize(new URL(request.url, 'http://x').pathname).replace(/^[\\/]+/, '');
  if (path.startsWith('..')) return response.writeHead(400).end();
  try {
    const body = await readFile(join(dir, path || 'index.html'));
    response.writeHead(200, { 'content-type': types[extname(path)] ?? 'text/html' }).end(body);
  } catch {
    response.writeHead(404).end();
  }
}).listen(0, '127.0.0.1');
await new Promise((resolve) => server.once('listening', resolve));

const profile = await mkdtemp(join(tmpdir(), 'lumepeer-spike-'));
const browser = spawn(chrome, [
  '--headless=new',
  '--remote-debugging-port=0',
  `--user-data-dir=${profile}`,
  '--no-first-run',
  '--window-size=1300,900',
  'about:blank',
]);
const endpoint = await new Promise((resolve, reject) => {
  let text = '';
  browser.stderr.on('data', (chunk) => {
    text += chunk;
    const found = /DevTools listening on (ws:\S+)/.exec(text);
    if (found) resolve(found[1]);
  });
  browser.once('exit', () => reject(new Error(`Chrome ended: ${text}`)));
});

const socket = new WebSocket(endpoint);
await new Promise((resolve) => socket.addEventListener('open', resolve));
let id = 0;
const pending = new Map();
socket.addEventListener('message', ({ data }) => {
  const message = JSON.parse(data);
  if (message.id) {
    pending.get(message.id)?.(message);
    pending.delete(message.id);
  } else if (message.method === 'Runtime.consoleAPICalled') {
    console.log('  page:', ...message.params.args.map((a) => a.value ?? a.description));
  } else if (message.method === 'Runtime.exceptionThrown') {
    console.log('  page error:', message.params.exceptionDetails.exception?.description);
  }
});
const call = (method, params = {}, sessionId) =>
  new Promise((resolve) => {
    id += 1;
    pending.set(id, resolve);
    socket.send(JSON.stringify({ id, method, params, sessionId }));
  });

const fragment = new URLSearchParams(extra);
fragment.set('code', code);
fragment.set('secs', secs);
const url = `http://127.0.0.1:${server.address().port}/index.html#${fragment}`;
const { result: target } = await call('Target.createTarget', { url: 'about:blank' });
const { result: attached } = await call('Target.attachToTarget', {
  targetId: target.targetId,
  flatten: true,
});
const page = attached.sessionId;
await call('Runtime.enable', {}, page);
await call('Page.enable', {}, page);
await call('Page.navigate', { url }, page);
if (shot) {
  setTimeout(async () => {
    const { result } = await call('Page.captureScreenshot', {}, page);
    await writeFile(shot, Buffer.from(result.data, 'base64'));
  }, 12_000);
}
const limit = setTimeout(() => finish(1), (Number(secs) + 45) * 1000);
let done;
for (let i = 0; i < 100 && !done; i++) {
  const { result } = await call(
    'Runtime.evaluate',
    { expression: 'window.spike', awaitPromise: true, returnByValue: true },
    page,
  );
  done = result?.result?.value;
  if (!done) await new Promise((resolve) => setTimeout(resolve, 100));
}
console.log('browser:', JSON.stringify(done));
await finish(done?.error ? 1 : 0);

async function finish(status) {
  clearTimeout(limit);
  browser.removeAllListeners('exit');
  const gone = new Promise((resolve) => browser.once('exit', resolve));
  await Promise.race([call('Browser.close'), new Promise((r) => setTimeout(r, 2000))]);
  await Promise.race([gone, new Promise((r) => setTimeout(r, 3000))]);
  await rm(profile, { recursive: true, force: true, maxRetries: 5 }).catch(() => {});
  process.exit(status);
}
