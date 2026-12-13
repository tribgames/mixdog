import assert from 'node:assert/strict';
import { createServer } from 'node:http';
import test, { after } from 'node:test';
import { fileURLToPath } from 'node:url';
import { build } from './test-support/cached-build.mjs';
import puppeteer from 'puppeteer-core';

// The IndexedDB backend and the owner locks in a real browser: every page of one origin is a window of one profile,
// sharing its IndexedDB and its Web Locks. Served from a loopback origin (a secure context, where both exist).
const bundle = await build({
  stdin: {
    contents: `
      import {
        createParkedPayloadStore,
        holdPayloadOwner,
        indexedDbParkedPayloadBackend,
        sweepClosedOwners,
      } from './composer-parked-payloads.ts';
      const backend = indexedDbParkedPayloadBackend(indexedDB);
      window.payloads = {
        async open(owner) {
          await holdPayloadOwner(navigator.locks, owner);
          window.store = createParkedPayloadStore({ backend, owner });
        },
        write: (data) => window.store.write(data),
        read: (id) => window.store.read(id).then((data) => data, () => null),
        has: (id) => window.store.has(id),
        remove: (id) => window.store.remove(id),
        sweep: (owner) => sweepClosedOwners(backend, navigator.locks, owner),
        // Granted once the browser has let go of a closed page's owner lock (a close releases it a moment later).
        released: (owner) => navigator.locks.request(\`mixdog-composer-payloads:\${owner}\`, () => {}),
        owners: () => backend.owners(),
      };
    `,
    resolveDir: fileURLToPath(new URL('.', import.meta.url)),
    loader: 'tsx',
  },
  bundle: true,
  write: false,
  format: 'iife',
  jsx: 'automatic',
  loader: { '.woff': 'dataurl', '.woff2': 'dataurl', '.ttf': 'dataurl', '.svg': 'dataurl', '.png': 'dataurl' },
  plugins: [
    {
      name: 'worker-stub',
      setup(builder) {
        builder.onResolve({ filter: /\?worker$/ }, (args) => ({ path: args.path, namespace: 'worker-stub' }));
        builder.onLoad({ filter: /.*/, namespace: 'worker-stub' }, () => ({
          contents: 'export default class {};',
          loader: 'js',
        }));
      },
    },
  ],
});
const script = bundle.outputFiles[0].text;
const server = createServer((request, response) => {
  if (request.url === '/payloads.js') {
    response.writeHead(200, { 'content-type': 'text/javascript' });
    response.end(script);
    return;
  }
  response.writeHead(200, { 'content-type': 'text/html' });
  response.end('<!doctype html><html><body><script src="/payloads.js"></script></body></html>');
});
await new Promise((resolve) => server.listen(0, '127.0.0.1', resolve));
const origin = `http://127.0.0.1:${server.address().port}/`;
const browser = await puppeteer.launch({
  ...(process.env.CHROME_PATH ? { executablePath: process.env.CHROME_PATH } : { channel: 'chrome' }),
  headless: true,
});
const context = await browser.createBrowserContext();
after(async () => {
  await browser.close();
  server.close();
});

async function windowAs(owner) {
  const page = await context.newPage();
  await page.goto(origin);
  await page.evaluate((name) => window.payloads.open(name), owner);
  return {
    page,
    write: (data) => page.evaluate((value) => window.payloads.write(value), data),
    read: (id) => page.evaluate((value) => window.payloads.read(value), id),
    has: (id) => page.evaluate((value) => window.payloads.has(value), id),
    remove: (id) => page.evaluate((value) => window.payloads.remove(value), id),
    sweep: () => page.evaluate((name) => window.payloads.sweep(name), owner),
    owners: () => page.evaluate(() => window.payloads.owners()),
  };
}

test('IndexedDB keeps a payload byte for byte; a window removes only its own ids', async () => {
  const one = await windowAs('own-1');
  const two = await windowAs('own-2');
  const big = `${'A'.repeat(3_000_000)}z`;
  const id = await one.write(big);
  const other = await two.write('of two');
  assert.notEqual(id, other);
  assert.equal(await two.read(id), big, 'one profile: any window reads it back, byte for byte');
  assert.equal(await one.has(id), true);
  await one.remove(id);
  assert.equal(await one.read(id), null);
  assert.equal(await one.has(id), false);
  assert.equal(await one.read(other), 'of two');
  await two.remove(other);
  await one.page.close();
  await two.page.close();
});

test('a starting window sweeps a closed or reloaded window, never a live one', async () => {
  const live = await windowAs('live-a');
  const closing = await windowAs('closed-b');
  const reloading = await windowAs('reloaded-c');
  const kept = await live.write('draft of the live window');
  const gone = await closing.write('draft of a closed window');
  const beforeReload = await reloading.write('draft before a reload');
  await closing.page.close();
  // A reload is a new page: its owner (and its lock) went with the old one, and so did its drafts' attachments.
  await reloading.page.reload();
  await reloading.page.evaluate(() => window.payloads.open('reloaded-c-2'));
  const starting = await windowAs('starting-d');
  await starting.page.evaluate(async () => {
    await window.payloads.released('closed-b');
    await window.payloads.released('reloaded-c');
  });
  await starting.sweep();
  assert.equal(await starting.read(kept), 'draft of the live window');
  assert.equal(await starting.read(gone), null);
  assert.equal(await starting.read(beforeReload), null);
  assert.deepEqual((await starting.owners()).sort(), ['live-a']);
  await live.remove(kept);
  await live.page.close();
  await reloading.page.close();
  await starting.page.close();
});
