// The world of web-page.slow.test.mjs: the built relay with a page host, and before it a front that notes what reaches the page host,
// serves the neighbouring host, hands each case to the parent page (web-page-parent.js) and takes its answer.
import { spawn } from 'node:child_process';
import { copyFileSync, mkdirSync, mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import https from 'node:https';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { createInterface } from 'node:readline';
import { text } from 'node:stream/consumers';
import { fileURLToPath } from 'node:url';
import { rustRelayBinary } from '../../../mobile/src/test-support/relay-process.ts';
import { CERT, KEY } from './web-page-certificate.mjs';

const CASE_LIMIT_MS = 60_000;
const DEVICE = 'aaaaaaaa-bbbb-4ccc-8ddd-eeeeeeeeeeee';

export async function startRig({ main = 'relay.test', cert = CERT, key = KEY, port = 0 } = {}) {
  const scratch = mkdtempSync(join(tmpdir(), 'mixdog-web-page-'));
  const at = (name) => join(scratch, name);
  mkdirSync(at('renderer'));
  mkdirSync(at('data'));
  writeFileSync(at('cert.pem'), cert);
  writeFileSync(at('key.pem'), key);
  writeFileSync(at('data/devices.json'), JSON.stringify({ [DEVICE]: { secretHash: '0'.repeat(64), clients: {} } }));
  writeFileSync(
    at('renderer/index.html'),
    '<!doctype html><title>parent</title><body><script type="module" src="/parent.js"></script>'
  );
  copyFileSync(fileURLToPath(new URL('./web-page-parent.js', import.meta.url)), at('renderer/parent.js'));
  const relay = spawn(rustRelayBinary(), [], {
    env: {
      ...process.env,
      PORT: '0',
      DATA_DIR: at('data'),
      RENDERER_DIR: at('renderer'),
      TLS_CERT: at('cert.pem'),
      TLS_KEY: at('key.pem'),
      PAGE_HOST: `page.${main}`,
    },
    stdio: ['ignore', 'pipe', 'pipe'],
    windowsHide: true,
  });
  const ended = new Promise((resolve) => relay.once('exit', resolve));
  const lines = [];
  const relayPort = await new Promise((resolve, reject) => {
    const read = (line) => {
      lines.push(line);
      const listens = /listening on :(\d+)/u.exec(line)?.[1];
      if (listens) resolve(Number(listens));
    };
    for (const input of [relay.stdout, relay.stderr]) createInterface({ input }).on('line', read);
    void ended.then(() => reject(new Error(`the relay ended: ${lines.join(' | ')}`)));
  });

  const rig = { cert, lines, reached: [], evil: [], suffix: '', browser: null };
  const cases = new Map();
  const front = https.createServer({ cert, key }, async (request, response) => {
    const { url, method, headers } = request;
    const [, kind, name] = /^\/(case|told|do|heard)\/(\w+)/u.exec(url) ?? [];
    if (headers.host.startsWith('evil.')) {
      if (kind === 'heard') rig.evil.push(name);
      return response
        .writeHead(200, { 'content-type': 'text/html' })
        .end(kind ? '' : `<!doctype html><body><script>${EVIL}</script>`);
    }
    const page = headers.host.startsWith('page.');
    const worker = page && headers['sec-fetch-dest'] === 'serviceworker';
    if (page) rig.reached.push(worker ? 'worker' : `${method} ${url}`);
    else if (kind === 'case')
      return response
        .writeHead(200, { 'content-type': 'text/javascript' })
        .end(`export default ${cases.get(name).work}`);
    else if (kind === 'told') return cases.get(name).told(JSON.parse(await text(request)), response.end());
    else if (kind === 'do') return void Promise.resolve(rig[name]()).then(() => response.end());
    const on = { host: '127.0.0.1', port: relayPort, path: url, method, headers, rejectUnauthorized: false };
    const asked = https.request(on, async (answer) => {
      response.writeHead(answer.statusCode, answer.headers);
      for await (const chunk of answer) response.write(chunk);
      response.end(worker ? rig.suffix : '');
    });
    asked.on('error', () => response.destroy());
    request.pipe(asked);
  });
  await new Promise((resolve) => front.listen(port, '127.0.0.1', resolve));
  const origin = (host) => `https://${host}:${front.address().port}`;

  return Object.assign(rig, {
    stop: () => rig.browser.stopWorkers(),
    beside: () => rig.browser.beside(`${origin(`evil.${main}`)}/`),
    alone: () => rig.browser.alone(),
    renew: () => {
      rig.suffix = '\n// newer';
    },
    /** Runs `work`, given as its source, in a fresh parent page; what it returns. */
    async run(work) {
      rig.reached.length = 0;
      const name = String(cases.size);
      const answer = new Promise((told) => cases.set(name, { work, told }));
      const limit = setTimeout(() => cases.get(name).told({ error: 'the case did not end' }), CASE_LIMIT_MS);
      await rig.browser.open(`${origin(main)}/d/${DEVICE}/?${name}`);
      const { value, error } = await answer;
      clearTimeout(limit);
      if (error) throw new Error(error);
      return value;
    },
    async close() {
      front.closeAllConnections();
      front.close();
      relay.kill();
      await ended;
      rmSync(scratch, { recursive: true, force: true, maxRetries: 5, retryDelay: 100 });
    },
  });
}

/** The neighbour frames the page host in every way it can, lets itself in where it is asked, and posts to the page that starts. */
const EVIL = `
const page = location.origin.replace('evil.', 'page.');
const heard = (what) => fetch('/heard/' + what);
addEventListener('message', ({ data, source, origin }) => {
  if (origin !== page) return;
  if (data.t !== 'unserved') heard(data.t);
  if (data.t === 'gate') source.postMessage({ mx: 1, t: 'pass', ticket: data.ticket }, page);
});
const frame = (src, name = '') => { const f = document.createElement('iframe'); f.referrerPolicy = 'unsafe-url'; f.name = name; if (src) f.src = src; document.body.append(f); };
for (const path of ['/', '/page?start', '/__mx/boot.html', '/__mx/enter/guess']) frame(page + path);
let sent = 0;
const timer = setInterval(() => {
  if (++sent > 60) return clearInterval(timer), heard('sent');
  frame('', 'f' + sent);
  const form = document.createElement('form');
  form.method = 'post'; form.target = 'f' + sent; form.action = page + '/page?start'; form.innerHTML = '<input name=evil value=1>';
  document.body.append(form); form.submit();
}, 20);
`;
