import assert from 'node:assert/strict';
import { execFileSync, spawn } from 'node:child_process';
import { once } from 'node:events';
import { mkdtemp, rm } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import test from 'node:test';
import { setTimeout as delay } from 'node:timers/promises';
import puppeteer from 'puppeteer-core';
import { BROWSER_POOL_ENV, leaseLaunches } from '../../../scripts/lib/test-browser-pool.mjs';

const PUPPETEER_URL = import.meta.resolve('puppeteer-core');
const LAUNCH = {
  ...(process.env.CHROME_PATH ? { executablePath: process.env.CHROME_PATH } : { channel: 'chrome' }),
  headless: true,
};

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
