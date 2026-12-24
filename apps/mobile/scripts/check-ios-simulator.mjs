#!/usr/bin/env node
// Runs a simulator build of the app on the newest and the oldest installed iOS, each in a simulator made for the run,
// and fails unless the app stays running and a pairing link opened from outside reaches the page, both while the app
// runs and as the launch itself. The "relay" the links name is a server in this process.
//
//   node scripts/check-ios-simulator.mjs <App.app> [--require-ios=<major>] [--shots=<folder>]
import { execFileSync } from 'node:child_process';
import { mkdirSync } from 'node:fs';
import { createServer } from 'node:http';
import { join, resolve } from 'node:path';
import { setTimeout as sleep } from 'node:timers/promises';
import { parseArgs } from 'node:util';

const { values, positionals } = parseArgs({
  allowPositionals: true,
  options: { 'require-ios': { type: 'string' }, shots: { type: 'string' } },
});
if (positionals.length !== 1)
  throw new Error('usage: check-ios-simulator.mjs <App.app> [--require-ios=N] [--shots=DIR]');
const app = resolve(positionals[0]);
const BUNDLE = 'io.mixdog.app';
const STAYS_MS = 15_000;
// A page load on a hosted Mac's first boot of a simulator takes tens of seconds.
const ARRIVES_MS = 120_000;

const simctl = (...args) => execFileSync('xcrun', ['simctl', ...args], { encoding: 'utf8' }).trim();
const say = (text) => console.log(`[ios-simulator] ${text}`);

const PAGE = `<!doctype html><meta name="viewport" content="width=device-width"><title>relay</title><h1>relay page</h1><script>
const tell = (event, more) => fetch('/event', { method: 'POST', body: JSON.stringify({ path: location.pathname, event, ...more }) });
document.addEventListener('pause', () => tell('pause'));
document.addEventListener('resume', () => tell('resume'));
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
    response.writeHead(200, { 'Content-Type': 'text/html' }).end(PAGE);
  } else response.writeHead(404).end();
});
await new Promise((done) => server.listen(0, '127.0.0.1', done));
const origin = `http://127.0.0.1:${server.address().port}`;

async function arrives(device, event) {
  const path = `/d/${device}/`;
  for (const end = Date.now() + ARRIVES_MS; Date.now() < end; await sleep(250)) {
    const found = events.find((entry) => entry.path === path && (entry.event === event || entry.event === 'failed'));
    if (found?.event === event) return found;
    if (found) throw new Error(`the page of ${device} failed: ${found.error}`);
  }
  throw new Error(`no "${event}" from ${path} within ${ARRIVES_MS / 1000} s; received ${JSON.stringify(events)}`);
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
const launch = (udid, bundle) => Number(/: (\d+)$/.exec(simctl('launch', udid, bundle))[1]);

async function check(runtime) {
  events.length = 0;
  const type = runtime.supportedDeviceTypes.find((entry) => entry.productFamily === 'iPhone');
  if (!type) throw new Error(`${runtime.name} has no iPhone simulator`);
  const udid = simctl('create', `mixdog-check-${process.pid}`, type.identifier, runtime.identifier);
  const shot = (name) => {
    if (!values.shots) return;
    mkdirSync(values.shots, { recursive: true });
    simctl('io', udid, 'screenshot', join(values.shots, `ios-${runtime.version}-${name}.png`));
  };
  try {
    say(`${runtime.name}: ${type.name}`);
    simctl('bootstatus', udid, '-b');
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
    simctl('install', udid, app);

    const pid = launch(udid, BUNDLE);
    await sleep(STAYS_MS);
    assertRunning(pid, `${STAYS_MS / 1000} s after its launch`);
    shot('launched');
    say('launched and stayed running');

    const warm = 'a'.repeat(32);
    simctl('openurl', udid, pairingLink(warm));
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

    // Installed anew it has no saved PC, so only the link can bring it to a relay page.
    simctl('uninstall', udid, BUNDLE);
    simctl('install', udid, app);
    const cold = 'b'.repeat(32);
    simctl('openurl', udid, pairingLink(cold));
    const started = await arrives(cold, 'loaded');
    if (started.launchUrl !== pairingLink(cold))
      throw new Error(`getLaunchUrl gave ${started.launchUrl} on a cold start`);
    shot('cold-link');
    say('a link that started the app reached the page');
  } catch (error) {
    try {
      shot('failed');
    } catch (failure) {
      say(`no screenshot: ${failure.message}`);
    }
    throw new Error(`${runtime.name}: ${error.message}`, { cause: error });
  } finally {
    simctl('shutdown', udid);
    simctl('delete', udid);
  }
}

try {
  const runtimes = JSON.parse(simctl('list', 'runtimes', 'available', '-j'))
    .runtimes.filter((entry) => entry.platform === 'iOS')
    .sort((a, b) => b.version.localeCompare(a.version, 'en', { numeric: true }));
  if (!runtimes.length) throw new Error('no iOS simulator runtime is installed');
  if (values['require-ios'] && Number(runtimes[0].version.split('.')[0]) < Number(values['require-ios']))
    throw new Error(`iOS ${values['require-ios']} simulator is required, the newest installed is ${runtimes[0].name}`);
  for (const runtime of new Set([runtimes[0], runtimes.at(-1)])) await check(runtime);
  say('ok');
} finally {
  server.close();
  server.closeAllConnections();
}
