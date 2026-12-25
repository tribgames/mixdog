import assert from 'node:assert/strict';
import { execFileSync, spawn } from 'node:child_process';
import { once } from 'node:events';
import { mkdtemp, rm } from 'node:fs/promises';
import { createServer } from 'node:http';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import test from 'node:test';
import { setTimeout as delay } from 'node:timers/promises';
import puppeteer, { TimeoutError } from 'puppeteer-core';
import { BROWSER_POOL_ENV, leaseLaunches, startBrowserPool } from '../../../scripts/lib/test-browser-pool.mjs';
import { VIRTUAL_CLOCK } from '../src/renderer/test-support/virtual-clock.mjs';

const PUPPETEER_URL = import.meta.resolve('puppeteer-core');
const LAUNCH = {
  ...(process.env.CHROME_PATH ? { executablePath: process.env.CHROME_PATH } : { channel: 'chrome' }),
  headless: true,
};

async function createPrivatePoolClient(t) {
  const dir = await mkdtemp(join(tmpdir(), 'mixdog-pool-test-'));
  const pool = await startBrowserPool({ profileRoot: join(dir, 'profiles') });
  t.after(async () => {
    await pool.close();
    await rm(dir, { recursive: true, force: true }).catch(() => {});
  });
  const client = {
    launch: puppeteer.launch.bind(puppeteer),
    connect: puppeteer.connect.bind(puppeteer),
  };
  leaseLaunches(client, PUPPETEER_URL, pool.env);
  return { client, pool, dir };
}

async function startOrigin(t) {
  let cachedHits = 0;
  const server = createServer((request, response) => {
    if (request.url === '/cached') {
      cachedHits += 1;
      response.writeHead(200, {
        'content-type': 'text/plain',
        'cache-control': 'public, max-age=3600',
      });
      response.end(`hit-${cachedHits}`);
      return;
    }
    if (request.url === '/sw.js') {
      response.writeHead(200, { 'content-type': 'application/javascript' });
      response.end('self.addEventListener("install", () => self.skipWaiting());');
      return;
    }
    response.writeHead(200, { 'content-type': 'text/html' });
    response.end('<!doctype html><title>pool</title>');
  });
  server.listen(0, '127.0.0.1');
  await once(server, 'listening');
  t.after(() => server.close());
  return {
    url: `http://127.0.0.1:${server.address().port}/`,
    getCachedHits: () => cachedHits,
  };
}

function chromePidsForProfile(marker) {
  if (process.platform === 'win32') {
    const out = execFileSync(
      'powershell',
      [
        '-NoProfile',
        '-NonInteractive',
        '-Command',
        `@(Get-CimInstance Win32_Process | Where-Object { $_.Name -eq 'chrome.exe' -and $_.CommandLine -like '*${marker}*' } | ForEach-Object { $_.ProcessId }) -join ','`,
      ],
      { encoding: 'utf8' }
    ).trim();
    return out ? out.split(',').map(Number) : [];
  }
  const out = execFileSync('ps', ['-A', '-o', 'pid=,args='], { encoding: 'utf8' });
  return out
    .split('\n')
    .filter((line) => line.includes(marker) && /chrom/i.test(line))
    .map((line) => Number(line.trim().split(/\s+/)[0]))
    .filter(Number.isFinite);
}

test('a reused browser isolates cookies, storage, permissions, cache, downloads, and emulation', async (t) => {
  const { client } = await createPrivatePoolClient(t);
  const { url, getCachedHits } = await startOrigin(t);
  const origin = new URL(url).origin;

  const first = await client.launch(LAUNCH);
  const page = await first.newPage();
  assert.equal(page.browser(), first, 'page.browser() must return the leased browser');
  await page.goto(url);

  // Storage, cookies via both browser and page.browser(), permissions via browser and defaultBrowserContext(),
  // downloads, emulation, and HTTP cache.
  await first.setCookie({ name: 'fromBrowser', value: '1', url });
  await page.browser().setCookie({ name: 'fromPageBrowser', value: '2', url });
  await first.setPermission(origin, { permission: { name: 'notifications' }, state: 'granted' });
  await page.browser().defaultBrowserContext().overridePermissions(origin, ['geolocation']);
  await first.defaultBrowserContext().setDownloadBehavior({ policy: 'deny' });
  await page.emulateMediaFeatures([{ name: 'prefers-color-scheme', value: 'dark' }]);
  await page.evaluate(async () => {
    localStorage.setItem('left', 'behind');
    await fetch('/cached').then((r) => r.text());
  });
  assert.equal(getCachedHits(), 1);
  assert.equal((await first.cookies()).length, 2);
  await first.newPage();
  const pid = first.process().pid;
  await first.close();

  const next = await client.launch(LAUNCH);
  try {
    assert.equal(next.process().pid, pid, 'private pool reuses a clean Chrome');
    assert.deepEqual(await next.pages(), []);
    assert.deepEqual(await next.cookies(), [], 'browser-level cookies must not reach the next lease');

    const fresh = await next.newPage();
    await fresh.goto(url);
    const observed = await fresh.evaluate(async () => {
      const notifications = (await navigator.permissions.query({ name: 'notifications' })).state;
      const geolocation = (await navigator.permissions.query({ name: 'geolocation' })).state;
      const cachedText = await fetch('/cached').then((r) => r.text());
      const prefersDark = matchMedia('(prefers-color-scheme: dark)').matches;
      return {
        storage: localStorage.getItem('left'),
        cookie: document.cookie,
        notifications,
        geolocation,
        cachedText,
        prefersDark,
      };
    });
    assert.deepEqual(observed, {
      storage: null,
      cookie: '',
      notifications: 'prompt',
      geolocation: 'prompt',
      cachedText: 'hit-2',
      prefersDark: false,
    });
    assert.equal(getCachedHits(), 2, 'HTTP cache must not leak across leases');
  } finally {
    await next.close();
  }
});

test('service workers never leak to the next lease', async (t) => {
  const { client } = await createPrivatePoolClient(t);
  const { url } = await startOrigin(t);

  const first = await client.launch(LAUNCH);
  const page = await first.newPage();
  await page.goto(url);
  await page.evaluate(async () => {
    await navigator.serviceWorker.register('/sw.js');
    await navigator.serviceWorker.ready;
  });
  await first.close();

  const next = await client.launch(LAUNCH);
  try {
    const fresh = await next.newPage();
    await fresh.goto(url);
    const swCount = await fresh.evaluate(async () => (await navigator.serviceWorker.getRegistrations()).length);
    assert.equal(swCount, 0, 'service worker must not reach the next lease');
  } finally {
    await next.close();
  }
});

test('a lease that mutates browser-wide state is never reused', async (t) => {
  const { client } = await createPrivatePoolClient(t);
  const { url } = await startOrigin(t);

  const first = await client.launch(LAUNCH);
  const firstPid = first.process().pid;
  // Raw browser-target CDP session mutating Chrome's persistent default context directly.
  const cdp = await first.target().createCDPSession();
  await cdp.send('Storage.setCookies', { cookies: [{ name: 'tainted', value: 'yes', url }] });
  await first.close();

  const next = await client.launch(LAUNCH);
  t.after(() => next.close());
  assert.notEqual(next.process().pid, firstPid, 'a tainted Chrome must be closed instead of reused');
  assert.deepEqual(await next.cookies(), []);
});

test('a lease that obtains wsEndpoint and mutates via a second connection is never reused', async (t) => {
  const { client } = await createPrivatePoolClient(t);
  const { url } = await startOrigin(t);

  const first = await client.launch(LAUNCH);
  const firstPid = first.process().pid;
  const endpoint = first.wsEndpoint();
  const secondConn = await puppeteer.connect({ browserWSEndpoint: endpoint });
  try {
    await secondConn.setCookie({ name: 'viaSecondConn', value: 'leaked', url });
  } finally {
    await secondConn.disconnect();
  }
  await first.close();

  const next = await client.launch(LAUNCH);
  t.after(() => next.close());
  assert.notEqual(next.process().pid, firstPid, 'a Chrome whose wsEndpoint was exposed must not be reused');
  assert.deepEqual(await next.cookies(), []);
  const page = await next.newPage();
  await page.goto(url);
  assert.equal(await page.evaluate(() => document.cookie), '');
});

test('concurrent leases never share a browser and a killed browser is not handed out again', async (t) => {
  const { client } = await createPrivatePoolClient(t);
  const [one, two] = await Promise.all([client.launch(LAUNCH), client.launch(LAUNCH)]);
  t.after(() => Promise.all([one.close().catch(() => {}), two.close().catch(() => {})]));
  assert.notEqual(one.process().pid, two.process().pid);

  const killedPid = one.process().pid;
  const gone = once(one, 'disconnected');
  one.process().kill();
  await gone;
  await one.close();

  const replacement = await client.launch(LAUNCH);
  t.after(() => replacement.close());
  assert.notEqual(replacement.process().pid, killedPid);
  assert.notEqual(replacement.process().pid, two.process().pid);
  assert.equal(await (await replacement.newPage()).evaluate(() => 1 + 1), 2);
});

test('a leased browser that cannot be reached says why, where and whether it still runs', async (t) => {
  const { pool } = await createPrivatePoolClient(t);
  const client = {
    launch: puppeteer.launch.bind(puppeteer),
    connect: (options) =>
      puppeteer.connect({ ...options, browserWSEndpoint: 'ws://127.0.0.1:1/devtools/browser/none' }),
  };
  leaseLaunches(client, PUPPETEER_URL, pool.env);
  await assert.rejects(client.launch(LAUNCH), (error) => {
    assert.ok(error instanceof Error);
    assert.match(error.message, /ECONNREFUSED: no connection to the leased browser at ws:\/\/\S+ \(pid \d+, running\)/);
    return true;
  });
});
test('pooled launch honours timeout and throws puppeteer TimeoutError', async (t) => {
  const { client } = await createPrivatePoolClient(t);
  await assert.rejects(
    () => client.launch({ ...LAUNCH, timeout: 1 }),
    (error) => {
      assert.ok(error instanceof TimeoutError, `expected TimeoutError, got ${error?.constructor?.name}: ${error?.message}`);
      assert.equal(error.name, 'TimeoutError');
      return true;
    }
  );
});

/** What `expression`, which `page` never answers, fails with. */
async function unanswered(page, expression) {
  const session = await page.createCDPSession();
  await session.send('Runtime.enable');
  const thrown = once(session, 'Runtime.exceptionThrown');
  await session.send('Runtime.evaluate', { expression: `setTimeout(() => { throw new Error('left behind'); })` });
  await thrown;
  return session.send('Runtime.evaluate', { expression, awaitPromise: true }, { timeout: 500 }).then(
    () => assert.fail('the page answered'),
    (error) => error
  );
}

test('a call a page leaves unanswered fails with where it was made and what the page was doing', async (t) => {
  const { client } = await createPrivatePoolClient(t);
  const browser = await client.launch(LAUNCH);
  t.after(() => browser.close());
  // Settles in the observers of a frame, as the screen harnesses read what a frame paints.
  const painted = `new Promise((resolve) => {
    requestAnimationFrame(() => new ResizeObserver(resolve).observe(document.body));
  })`;

  const behind = await browser.newPage();
  await behind.setContent('<p>behind</p>');
  await behind.evaluate(VIRTUAL_CLOCK);
  const front = await browser.newPage();
  const hidden = await unanswered(behind, `${painted}\n//# sourceURL=pptr:evaluate;file%3A%2F%2F%2Fcase.mjs%3A12%3A3`);
  assert.match(hidden.message, /unanswered: new Promise/);
  assert.match(hidden.message, /asked at: file:\/\/\/case\.mjs:12:3/);
  assert.match(hidden.message, /page exception: Error: left behind/);
  assert.match(hidden.message, /page: hidden, draws no frame/);
  assert.match(hidden.message, /waiting for: the virtual clock at .*; [1-9]\d* of \d+ real frames did not come in 250 ms/);

  const waiting = await unanswered(front, 'new Promise(() => {})');
  assert.match(waiting.message, /page: visible, draws frames/);

  const spinning = await unanswered(front, 'for (;;);');
  assert.match(spinning.message, /page: stuck in a script that never ended/);
});

test('hard-killing the pool owner exits all pooled Chrome processes', async (t) => {
  const dir = await mkdtemp(join(tmpdir(), 'mixdog-hardkill-pool-'));
  const marker = dir.split(/[\\/]/).pop();
  t.after(async () => {
    for (const pid of chromePidsForProfile(marker)) {
      try {
        process.kill(pid, 'SIGKILL');
      } catch {
        /* already gone */
      }
    }
    await rm(dir, { recursive: true, force: true }).catch(() => {});
  });

  const poolModuleUrl = new URL('../../../scripts/lib/test-browser-pool.mjs', import.meta.url).href;
  const runnerCode = `
    import { join } from 'node:path';
    import { startBrowserPool } from ${JSON.stringify(poolModuleUrl)};
    const pool = await startBrowserPool({ profileRoot: ${JSON.stringify(join(dir, 'profiles'))} });
    console.log('POOL=' + pool.env[${JSON.stringify(BROWSER_POOL_ENV)}]);
    setInterval(() => {}, 60000);
  `;
  const runner = spawn(process.execPath, ['--input-type=module', '-e', runnerCode], {
    stdio: ['ignore', 'pipe', 'pipe'],
  });
  t.after(() => {
    try {
      runner.kill('SIGKILL');
    } catch {
      /* already exited */
    }
  });

  const poolAddr = await new Promise((resolve, reject) => {
    let out = '';
    let err = '';
    runner.stderr.on('data', (chunk) => {
      err += chunk.toString();
    });
    runner.stdout.on('data', (chunk) => {
      out += chunk.toString();
      const match = out.match(/POOL=(\S+)/);
      if (match) resolve(match[1]);
    });
    runner.once('exit', (code) => reject(new Error(`pool runner exited (${code}): ${err}`)));
  });

  const client = {
    launch: puppeteer.launch.bind(puppeteer),
    connect: puppeteer.connect.bind(puppeteer),
  };
  leaseLaunches(client, PUPPETEER_URL, { [BROWSER_POOL_ENV]: poolAddr });

  const browser = await client.launch(LAUNCH);
  const page = await browser.newPage();
  await page.setContent('<h1>alive</h1>');
  const beforePids = chromePidsForProfile(marker);
  assert.ok(beforePids.length > 0, 'expected Chrome processes to be running before runner kill');

  const disconnected = once(browser, 'disconnected');
  process.kill(runner.pid, 'SIGKILL');
  await once(runner, 'exit');
  await disconnected;

  let remaining = chromePidsForProfile(marker);
  for (let attempt = 0; attempt < 25 && remaining.length > 0; attempt += 1) {
    await delay(200);
    remaining = chromePidsForProfile(marker);
  }
  assert.deepEqual(remaining, [], `Chrome processes survived runner SIGKILL: ${remaining.join(', ')}`);
});

test(
  'runner pool guarantees concurrent isolation without assuming exclusive PID reuse',
  { skip: !process.env[BROWSER_POOL_ENV] && 'runs when invoked as part of a multi-file runner batch' },
  async (t) => {
    const [one, two] = await Promise.all([puppeteer.launch(LAUNCH), puppeteer.launch(LAUNCH)]);
    t.after(() => Promise.all([one.close(), two.close()]));
    assert.notEqual(one.process().pid, two.process().pid);
    const page = await one.newPage();
    assert.equal(page.browser(), one);
    assert.equal(await page.evaluate(() => 2 + 2), 4);
  }
);