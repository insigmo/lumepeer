// A real Chrome with a profile of its own, driven over the DevTools protocol,
// and a static server for what it opens. No dependencies: Node's own WebSocket
// (Node 22 or newer).
import { spawn } from 'node:child_process';
import { mkdtemp, readFile, rm } from 'node:fs/promises';
import { createServer } from 'node:http';
import { tmpdir } from 'node:os';
import { extname, join, normalize } from 'node:path';

const types = {
  '.html': 'text/html',
  '.js': 'text/javascript',
  '.css': 'text/css',
  '.wasm': 'application/wasm',
};

/** Serves `dir` on this machine; `page` may change a page on its way out. */
export async function serve(dir, page = (text) => text) {
  const server = createServer(async (request, response) => {
    const path = normalize(new URL(request.url, 'http://x').pathname).replace(/^[\\/]+/, '');
    if (path.startsWith('..')) return response.writeHead(400).end();
    const file = path || 'index.html';
    const type = types[extname(file)] ?? 'text/html';
    try {
      const body = await readFile(join(dir, file));
      response
        .writeHead(200, { 'content-type': type })
        .end(type === 'text/html' ? page(body.toString()) : body);
    } catch {
      response.writeHead(404).end();
    }
  }).listen(0, '127.0.0.1');
  await new Promise((resolve) => server.once('listening', resolve));
  return `http://127.0.0.1:${server.address().port}`;
}

/** Starts the browser with one empty page. */
export async function launch(...args) {
  const program = process.env.CHROME ?? 'C:/Program Files/Google/Chrome/Application/chrome.exe';
  const profile = await mkdtemp(join(tmpdir(), 'lumepeer-spike-'));
  const browser = spawn(program, [
    '--headless=new',
    '--remote-debugging-port=0',
    `--user-data-dir=${profile}`,
    '--no-first-run',
    '--window-size=1300,900',
    ...args,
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
    } else if (message.method === 'Log.entryAdded') {
      console.log('  browser:', message.params.entry.text);
    }
  });
  const send = (method, params, sessionId) =>
    new Promise((resolve) => {
      id += 1;
      pending.set(id, resolve);
      socket.send(JSON.stringify({ id, method, params, sessionId }));
    });
  const { result: target } = await send('Target.createTarget', { url: 'about:blank' });
  const { result: attached } = await send('Target.attachToTarget', {
    targetId: target.targetId,
    flatten: true,
  });
  const call = (method, params = {}) => send(method, params, attached.sessionId);
  await call('Runtime.enable');
  await call('Page.enable');
  return {
    /** A command to the page. */
    call,
    /** A command to the browser itself. */
    browser: (method, params = {}) => send(method, params),
    async evaluate(expression) {
      const { result } = await call('Runtime.evaluate', {
        expression,
        awaitPromise: true,
        returnByValue: true,
      });
      if (result?.exceptionDetails) {
        throw new Error(result.exceptionDetails.exception?.description ?? 'the page threw');
      }
      return result?.result?.value;
    },
    async close() {
      browser.removeAllListeners('exit');
      const gone = new Promise((resolve) => browser.once('exit', resolve));
      await Promise.race([send('Browser.close'), new Promise((r) => setTimeout(r, 2000))]);
      await Promise.race([gone, new Promise((r) => setTimeout(r, 3000))]);
      await rm(profile, { recursive: true, force: true, maxRetries: 5 }).catch(() => {});
    },
  };
}
