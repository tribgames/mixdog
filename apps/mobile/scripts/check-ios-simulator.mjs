#!/usr/bin/env node
// Runs a simulator build of the app on the newest and the oldest installed iOS, each in a simulator made for the run,
// and fails unless the app stays running and a pairing link opened from outside reaches the page: while the app runs, as
// the launch of an app used before, and as the first launch after an install. The "relay" the links name is a server in
// this process.
//
//   node scripts/check-ios-simulator.mjs <App.app> [--require-ios=<major>] [--evidence=<folder>]
//
// Before the app is installed, Safari has to show a page of that server: until it does, the simulator cannot show any web
// page and the app is not judged; another simulator is then made, once. A link that does not arrive in time fails the check; the check then goes on waiting only
// to say whether the link was late (a slow start) or never came, and asks Safari again. One failure stops neither the other
// cold link nor the other iOS. The evidence folder gets the screenshots, the log of the app and its web processes (WebKit's
// process launches, page loads and script calls) and the Mac's processes.
import { execFileSync, spawn } from 'node:child_process';
import { closeSync, mkdirSync, openSync, readFileSync, writeFileSync } from 'node:fs';
import { createServer } from 'node:http';
import { loadavg } from 'node:os';
import { join, resolve } from 'node:path';
import { setTimeout as sleep } from 'node:timers/promises';
import { parseArgs } from 'node:util';

const { values, positionals } = parseArgs({
  allowPositionals: true,
  options: { 'require-ios': { type: 'string' }, evidence: { type: 'string' } },
});
if (positionals.length !== 1)
  throw new Error('usage: check-ios-simulator.mjs <App.app> [--require-ios=N] [--evidence=DIR]');
const app = resolve(positionals[0]);
const BUNDLE = 'io.mixdog.app';
const STAYS_MS = 15_000;
// A page load on a hosted Mac's first boot of a simulator takes tens of seconds.
const ARRIVES_MS = 120_000;
const LATE_MS = 180_000;
// Only bounds a simulator that never gets ready, or a command to it that never returns.
const READY_MS = 600_000;
class NotReady extends Error {}
const APP_AND_WEB = 'process == "App" OR process BEGINSWITH "com.apple.WebKit"';
if (values.evidence) mkdirSync(values.evidence, { recursive: true });

const simctl = (...args) =>
  execFileSync('xcrun', ['simctl', ...args], { encoding: 'utf8', timeout: READY_MS, killSignal: 'SIGKILL' }).trim();
const say = (text) => console.log(`${new Date().toISOString().slice(11, 23)} [ios-simulator] ${text}`);

const PAGE = `<!doctype html><meta name="viewport" content="width=device-width"><title>relay</title><h1>relay page</h1><script>
const tell = (event, more) => fetch('/event', { method: 'POST', body: JSON.stringify({ path: location.pathname, event, ...more }) });
document.addEventListener('pause', () => tell('pause'));
document.addEventListener('resume', () => tell('resume'));
tell('script');
(async () => {
  const launch = await window.Capacitor?.Plugins?.App?.getLaunchUrl();
  await tell('loaded', { launchUrl: launch?.url ?? null, bridge: window.mixdogNative?.platform ?? null });
})().catch((error) => tell('failed', { error: String(error) }));
</script>`;

const events = [];
const server = createServer(async (request, response) => {
  if (request.method === 'POST' && request.url === '/event') {
    let body = '';
    for await (const chunk of request) body += chunk;
    events.push(JSON.parse(body));
    response.writeHead(204).end();
  } else if (request.method === 'GET' && request.url.startsWith('/d/')) {
    events.push({ path: request.url, event: 'requested' });
    response.writeHead(200, { 'Content-Type': 'text/html' }).end(PAGE);
  } else response.writeHead(404).end();
});
await new Promise((done) => server.listen(0, '127.0.0.1', done));
const origin = `http://127.0.0.1:${server.address().port}`;

async function arrives(device, event, within = ARRIVES_MS) {
  const path = `/d/${device}/`;
  for (const end = Date.now() + within; Date.now() < end; await sleep(250)) {
    const found = events.find((entry) => entry.path === path && (entry.event === event || entry.event === 'failed'));
    if (found?.event === event) return found;
    if (found) throw new Error(`the page of ${device} failed: ${found.error}`);
  }
  throw new Error(`no "${event}" from ${path} within ${within / 1000} s; received ${JSON.stringify(events)}`);
}

function assertRunning(pid, when) {
  try {
    // A simulator's processes are this Mac's own.
    process.kill(pid, 0);
  } catch {
    throw new Error(`the app is not running ${when}`);
  }
}

const pairingLink = (device) => `mixdog://pair?link=${encodeURIComponent(`${origin}/d/${device}/`)}`;
const timed = (name, action) => {
  const start = Date.now();
  action();
  say(`  ${name} took ${((Date.now() - start) / 1000).toFixed(1)} s (load ${loadavg()[0].toFixed(1)})`);
};
const launch = (udid, bundle) => Number(/: (\d+)$/.exec(simctl('launch', udid, bundle))[1]);

/** What the Mac is busy with, summed by command. */
function busiest() {
  const sums = new Map();
  for (const line of execFileSync('ps', ['-Aceo', 'pcpu=,comm='], { encoding: 'utf8', maxBuffer: 1e8 }).split('\n')) {
    const [, cpu, name] = /^\s*([\d.]+)\s+(.+)$/u.exec(line) ?? [];
    if (name) sums.set(name, (sums.get(name) ?? 0) + Number(cpu));
  }
  return [...sums]
    .sort((a, b) => b[1] - a[1])
    .slice(0, 8)
    .map(([name, cpu]) => `${name} ${cpu.toFixed(0)}%`)
    .join(', ');
}

async function check(runtime, type, label) {
  events.length = 0;
  const failures = [];
  const udid = simctl('create', `mixdog-check-${process.pid}`, type.identifier, runtime.identifier);
  const evidence = (name) => join(values.evidence, `${label}-${name}`);
  const shot = (name) => {
    if (!values.evidence) return;
    try {
      simctl('io', udid, 'screenshot', evidence(`${name}.png`));
    } catch (error) {
      say(`no screenshot "${name}": ${error.message}`);
    }
  };
  const processes = (name) => {
    say(`  busiest (${name}, load ${loadavg()[0].toFixed(1)}): ${busiest()}`);
    if (values.evidence)
      writeFileSync(
        evidence(`${name}-processes.txt`),
        execFileSync('ps', ['-axro', 'pid,ppid,pcpu,stat,etime,time,command'], { maxBuffer: 1e8 })
      );
  };
  /** Safari shows a page of the server, so this simulator starts web processes and reaches this Mac. */
  async function safariShows(device, within) {
    const start = Date.now();
    simctl('openurl', udid, `${origin}/d/${device}/`);
    await arrives(device, 'script', within);
    say(`Safari showed a page after ${((Date.now() - start) / 1000).toFixed(1)} s`);
    simctl('terminate', udid, 'com.apple.mobilesafari');
  }
  let log;
  const webProcessLaunches = () =>
    log ? [...readFileSync(evidence('app.log'), 'utf8').matchAll(/(\w+) process \(\w+\) took ([\d.]+) seconds/gu)] : [];

  /** Opens a pairing link once the system knows the app's scheme, which it may learn only after `simctl install` returns. */
  async function openLink(device) {
    for (const start = Date.now(); ; await sleep(250)) {
      try {
        simctl('openurl', udid, pairingLink(device));
        say(`  openurl took ${((Date.now() - start) / 1000).toFixed(1)} s (load ${loadavg()[0].toFixed(1)})`);
        return;
      } catch (error) {
        // iOS 27 gives 115 and iOS 26 -10814 when no app opens the scheme, so the link has not gone anywhere.
        if (
          !/LSApplicationWorkspaceErrorDomain, code=115|NSOSStatusErrorDomain, code=-10814/u.test(error.message) ||
          Date.now() - start > ARRIVES_MS
        )
          throw error;
        say('  the system does not know the scheme yet');
      }
    }
  }

  /** Opens a link that has to start the app, and waits for its page. */
  async function coldLink(name, device) {
    const before = webProcessLaunches().length;
    await openLink(device);
    const opened = Date.now();
    const seconds = () => ((Date.now() - opened) / 1000).toFixed(1);
    const launches = () =>
      webProcessLaunches()
        .slice(before)
        .map(([, process, took]) => `${process} ${took} s`)
        .join(', ') || 'none logged';
    try {
      const page = await arrives(device, 'loaded');
      if (page.launchUrl !== pairingLink(device)) {
        failures.push(`${name}: getLaunchUrl gave ${page.launchUrl} on a cold start`);
        return;
      }
      say(`${name}: reached the page after ${seconds()} s (web process launches: ${launches()})`);
      shot(name.replaceAll(' ', '-'));
    } catch (error) {
      shot(`${name.replaceAll(' ', '-')}-failed`);
      processes(name.replaceAll(' ', '-'));
      const verdict = await arrives(device, 'loaded', LATE_MS).then(
        () => `it came late, ${seconds()} s after the link was opened`,
        () => `it had not come ${seconds()} s after the link was opened`
      );
      shot(`${name.replaceAll(' ', '-')}-later`);
      const safari = await safariShows(`${device.slice(1)}f`, ARRIVES_MS).then(
        () => 'Safari showed a page afterwards',
        (failure) => `Safari showed no page either (${failure.message})`
      );
      failures.push(`${name}: ${verdict}; ${safari}; web process launches: ${launches()}; ${error.message}`);
    }
  }
  try {
    say(`${runtime.name}: ${type.name}`);
    try {
      timed('boot', () => simctl('bootstatus', udid, '-b'));
    } catch (error) {
      throw new NotReady(`the simulator did not boot, the app was not judged: ${error.message}`, { cause: error });
    }
    if (values.evidence) {
      const file = openSync(evidence('app.log'), 'w');
      log = spawn(
        'xcrun',
        ['simctl', 'spawn', udid, 'log', 'stream', '--style', 'compact', '--predicate', APP_AND_WEB],
        {
          stdio: ['ignore', file, 'inherit'],
        }
      );
      closeSync(file);
      log.unref();
    }
    processes('booted');
    try {
      await safariShows('0'.repeat(32), READY_MS);
    } catch (error) {
      throw new NotReady(`the simulator never got ready, the app was not judged: ${error.message}`, { cause: error });
    } finally {
      processes('ready');
    }
    // Without this the system asks "Open in Mixdog?" and waits for a tap.
    simctl(
      'spawn',
      udid,
      'defaults',
      'write',
      'com.apple.launchservices.schemeapproval',
      'com.apple.CoreSimulator.CoreSimulatorBridge-->mixdog',
      BUNDLE
    );
    timed('install', () => simctl('install', udid, app));

    let pid;
    timed('launch', () => {
      pid = launch(udid, BUNDLE);
    });
    await sleep(STAYS_MS);
    assertRunning(pid, `${STAYS_MS / 1000} s after its launch`);
    shot('launched');
    say('launched and stayed running');

    const warm = 'a'.repeat(32);
    await openLink(warm);
    const opened = await arrives(warm, 'loaded');
    assertRunning(pid, 'after a link opened it');
    if (opened.launchUrl !== pairingLink(warm)) throw new Error(`getLaunchUrl gave ${opened.launchUrl}`);
    if (opened.bridge !== 'ios') throw new Error('the relay page has no window.mixdogNative');
    say('a link opened while running reached the page');

    simctl('launch', udid, 'com.apple.Preferences');
    await sleep(3_000);
    if (launch(udid, BUNDLE) !== pid) throw new Error('the app did not survive the background');
    await arrives(warm, 'pause');
    await arrives(warm, 'resume');
    say('background and foreground reached the page');

    simctl('terminate', udid, BUNDLE);
    await coldLink('cold link', 'b'.repeat(32));

    // Installed anew it has no saved PC, so only the link can bring it to a relay page.
    timed('uninstall', () => simctl('uninstall', udid, BUNDLE));
    timed('install', () => simctl('install', udid, app));
    await coldLink('cold link after install', 'c'.repeat(32));
  } catch (error) {
    shot('failed');
    if (error instanceof NotReady) throw error;
    failures.push(error.message);
  } finally {
    log?.kill();
    try {
      simctl('shutdown', udid);
      simctl('delete', udid);
    } catch (error) {
      say(`the simulator was not removed: ${error.message}`);
    }
  }
  return failures;
}

try {
  // iPhone Duo has iOS 27.1 and 27.2 runtimes of its own, which run no other phone.
  const runtimes = JSON.parse(simctl('list', 'runtimes', 'available', '-j'))
    .runtimes.filter(
      (entry) =>
        entry.platform === 'iOS' &&
        entry.supportedDeviceTypes.filter((type) => type.productFamily === 'iPhone').length > 1
    )
    .sort((a, b) => b.version.localeCompare(a.version, 'en', { numeric: true }));
  if (!runtimes.length) throw new Error('no iOS simulator runtime for the common iPhones is installed');
  if (values['require-ios'] && Number(runtimes[0].version.split('.')[0]) < Number(values['require-ios']))
    throw new Error(`iOS ${values['require-ios']} simulator is required, the newest installed is ${runtimes[0].name}`);
  const checked = [...new Set([runtimes.at(-1), runtimes[0]])];
  const type = checked[0].supportedDeviceTypes.find(
    (entry) =>
      entry.productFamily === 'iPhone' &&
      checked.every((runtime) => runtime.supportedDeviceTypes.some((other) => other.identifier === entry.identifier))
  );
  if (!type) throw new Error(`no iPhone runs on each of ${checked.map((runtime) => runtime.name).join(', ')}`);
  const results = [];
  for (const runtime of checked) {
    const failures = await check(runtime, type, `ios-${runtime.version}`)
      .catch((error) => {
        if (!(error instanceof NotReady)) throw error;
        say(`${runtime.name}: ${error.message}; trying another simulator`);
        return check(runtime, type, `ios-${runtime.version}-second`);
      })
      .catch((error) => [error.message]);
    results.push(...failures.map((failure) => `${runtime.name}: ${failure}`));
    say(`${runtime.name}: ${failures.length ? `FAILED\n  ${failures.join('\n  ')}` : 'ok'}`);
  }
  if (results.length) throw new Error(results.join('\n'));
  say('ok');
} finally {
  server.close();
  server.closeAllConnections();
}
