import assert from 'node:assert/strict';
import { mkdtemp, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import test from 'node:test';
import { pathToFileURL } from 'node:url';
import { launchPuppeteerBrowser } from '../../src/runtime/shared/browser-launch.mjs';
import { leaseLaunches, pooledProcessOptions, startBrowserPool } from './test-browser-pool.mjs';

test('launches that differ only in their connection share one kind of browser', () => {
  const plain = pooledProcessOptions({ channel: 'chrome', headless: true });
  assert.deepEqual(plain, { channel: 'chrome', headless: true });
  assert.deepEqual(pooledProcessOptions({ headless: true, channel: 'chrome', defaultViewport: null, timeout: 5 }), plain);
  assert.deepEqual(pooledProcessOptions({ channel: 'chrome' }), plain);
  assert.notDeepEqual(pooledProcessOptions({ channel: 'chrome', args: ['--force-device-scale-factor=2'] }), plain);
});

test('a launch the pool cannot reproduce starts its own browser', () => {
  for (const options of [
    { channel: 'chrome', headless: false },
    { channel: 'chrome', userDataDir: 'profile' },
    { channel: 'chrome', pipe: true },
    { channel: 'chrome', env: {} },
    { channel: 'chrome', ignoreDefaultArgs: true },
    { channel: 'chrome', ignoreDefaultArgs: ['--headless=new'] },
    { channel: 'chrome', args: ['--user-data-dir=profile'] },
    { channel: 'chrome', args: ['--remote-debugging-port=9222'] },
  ])
    assert.equal(pooledProcessOptions(options), null, JSON.stringify(options));
});

test('pooled launch forwards timeout, preserves TimeoutError kind, and retries in launchPuppeteerBrowser', async (t) => {
  const dir = await mkdtemp(join(tmpdir(), 'pool-error-test-'));
  t.after(() => rm(dir, { recursive: true, force: true }));
  const fakeModulePath = join(dir, 'fake-puppeteer.mjs');
  const logPath = join(dir, 'attempts.json');
  await writeFile(
    fakeModulePath,
    `import { readFileSync, writeFileSync } from 'node:fs';
export class PuppeteerError extends Error {
  constructor(message) {
    super(message);
    this.name = this.constructor.name;
  }
}
export class TimeoutError extends PuppeteerError {}
const logPath = ${JSON.stringify(logPath)};
export default {
  async launch(options = {}) {
    let attempts = [];
    try { attempts = JSON.parse(readFileSync(logPath, 'utf8')); } catch {}
    attempts.push({ timeout: options.timeout, pipe: options.pipe, args: options.args });
    writeFileSync(logPath, JSON.stringify(attempts));
    if (options.args?.includes('--hang-for-test')) {
      await new Promise((_, reject) => {
        if (options.signal?.aborted) return reject(new Error('Launch aborted'));
        options.signal?.addEventListener('abort', () => reject(new Error('Launch aborted')), { once: true });
      });
    }
    throw new TimeoutError('Timed out after waiting ' + options.timeout + 'ms');
  },
  async connect() {
    throw new Error('connect should not be called when launch fails');
  },
};
`
  );

  const moduleUrl = pathToFileURL(fakeModulePath).href;
  const fakeMod = await import(moduleUrl);
  const pool = await startBrowserPool({ profileRoot: join(dir, 'profiles'), report: () => {} });
  t.after(() => pool.close());

  const client = { launch: fakeMod.default.launch, connect: fakeMod.default.connect };
  leaseLaunches(client, moduleUrl, pool.env);

  await assert.rejects(
    () => launchPuppeteerBrowser(client, { channel: 'chrome', headless: true, timeout: 123 }),
    (error) => {
      assert.ok(error instanceof fakeMod.TimeoutError, `expected TimeoutError instance, got ${error?.constructor?.name}`);
      assert.equal(error.name, 'TimeoutError');
      assert.match(error.message, /123ms/);
      return true;
    }
  );

  const attempts = JSON.parse(await (await import('node:fs/promises')).readFile(logPath, 'utf8'));
  assert.equal(attempts.length, 2, 'launchPuppeteerBrowser must retry once on TimeoutError');
  assert.equal(attempts[0].timeout, 123);
  assert.equal(attempts[1].timeout, 123);
  assert.equal(attempts[0].pipe, true);
  assert.ok(attempts[0].args.includes('--remote-debugging-pipe'));
  assert.ok(attempts[0].args.includes('--remote-debugging-port=0'));

  const startedAt = Date.now();
  await assert.rejects(
    () => client.launch({ channel: 'chrome', headless: true, args: ['--hang-for-test'], timeout: 80 }),
    (error) => error instanceof fakeMod.TimeoutError && error.name === 'TimeoutError'
  );
  assert.ok(Date.now() - startedAt < 5000, 'client lease must respect timeout instead of waiting 30s');
});

test('a browser that exits at startup is reported once, with its process, its stderr and the endpoint wait', async (t) => {
  const dir = await mkdtemp(join(tmpdir(), 'pool-report-test-'));
  t.after(() => rm(dir, { recursive: true, force: true }));
  const fakeModulePath = join(dir, 'spawning-puppeteer.mjs');
  // Spawns the executable as puppeteer does and fails when it exits. Node as the browser refuses Chrome's flags and
  // exits at once, its reason on stderr.
  await writeFile(
    fakeModulePath,
    `import { spawn } from 'node:child_process';
export default {
  launch(options) {
    const child = spawn(options.executablePath, [...options.args, '--user-data-dir=' + options.userDataDir], {
      stdio: ['pipe', 'pipe', 'pipe', 'pipe', 'pipe'],
    });
    return new Promise((_, reject) => {
      child.once('error', reject);
      child.once('exit', (code) => reject(new Error('Failed to launch the browser process: Code: ' + code)));
    });
  },
  async connect() {
    throw new Error('connect should not be called when launch fails');
  },
};
`
  );
  const moduleUrl = pathToFileURL(fakeModulePath).href;
  const reports = [];
  const pool = await startBrowserPool({ profileRoot: join(dir, 'profiles'), report: (text) => reports.push(text) });
  t.after(() => pool.close());
  const client = (await import(moduleUrl)).default;
  leaseLaunches(client, moduleUrl, pool.env);

  const startedAt = Date.now();
  await assert.rejects(() => client.launch({ executablePath: process.execPath, headless: true }), /Failed to launch/);
  assert.ok(Date.now() - startedAt < 5000, `reported in ${Date.now() - startedAt} ms`);
  assert.equal(reports.length, 1, reports.join('\n---\n'));
  const [report] = reports;
  assert.match(report, /browser launch failed after \d+ ms, at puppeteer\.launch: Failed to launch/);
  assert.ok(report.includes(`executable: ${process.execPath}`), report);
  assert.match(report, /args: .*--remote-debugging-pipe --remote-debugging-port=0/);
  assert.match(report, /process: pid \d+, exited with code [1-9]\d*/);
  assert.match(report, /DevToolsActivePort: not waited on/);
  assert.match(report, /stderr \(last [1-9]\d* lines\):\n {4}.*--remote-debugging-pipe/);
});