import assert from 'node:assert/strict';
import { EventEmitter } from 'node:events';
import { mkdtempSync, readFileSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import test from 'node:test';

import { createBootTimeline } from './boot-timeline.ts';
import { WindowRouteRegistry } from './connections/window-routes.ts';
import { createDesktopDiagnostics } from './desktop-diagnostics.ts';
import { sampleStartupProcessMemory } from './process-memory-diagnostics.ts';
import { createStartupMemoryDiagnostics, STARTUP_PROCESS_MEMORY_EVENT } from './startup-memory-diagnostics.ts';

function fakeWebContents(id, pid) {
  const fail = () => assert.fail('startup diagnostics must never inspect renderer content');
  return Object.defineProperties(
    Object.assign(new EventEmitter(), {
      id,
      isDestroyed: () => false,
      isCrashed: () => false,
      getOSProcessId: () => pid,
      getTitle: fail,
      getURL: fail,
      getLastWebPreferences: fail,
      executeJavaScript: fail,
    }),
    { session: { get: fail }, mainFrame: { get: fail } }
  );
}

function makeStartupSample(mainPid = 1000, rendererPid = 1001) {
  const routes = new WindowRouteRegistry();
  const localShell = fakeWebContents(1, rendererPid);
  routes.register(localShell, 'local');
  return sampleStartupProcessMemory({
    getAppMetrics: () => [
      { pid: mainPid, type: 'Browser', memory: { workingSetSize: 60_000, peakWorkingSetSize: 65_000, privateBytes: 42_000 } },
      { pid: mainPid + 2, type: 'GPU', memory: { workingSetSize: 35_000, peakWorkingSetSize: 38_000, privateBytes: 20_000 } },
      { pid: rendererPid, type: 'Tab', memory: { workingSetSize: 95_000, peakWorkingSetSize: 100_000, privateBytes: 70_000 } },
    ],
    getAllWebContents: () => [localShell],
    browserPageWindow: () => null,
    ownerWindow: () => ({ id: 10 }),
    connectionIdFor: (id) => routes.connectionIdFor(id),
    localConnectionId: 'local',
  });
}

function createManualScheduler() {
  const queue = [];
  return {
    schedule(fn) {
      const entry = { fn, cancelled: false };
      queue.push(entry);
      return () => {
        entry.cancelled = true;
      };
    },
    pending() {
      return queue.filter((entry) => !entry.cancelled).length;
    },
    flushAll() {
      while (queue.length > 0) {
        const entry = queue.shift();
        if (!entry.cancelled) entry.fn();
      }
    },
  };
}

function readJsonl(filePath) {
  return readFileSync(filePath, 'utf8')
    .split('\n')
    .filter(Boolean)
    .map((line) => JSON.parse(line));
}

test('records once per startup milestone off the critical path with Electron-only scope and noncoverage correlation', async (t) => {
  const dir = mkdtempSync(join(tmpdir(), 'mixdog-startup-mem-'));
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  const logPath = join(dir, 'desktop-diagnostics.jsonl');

  const processStartedAt = Date.parse('2026-12-15T02:00:00.000Z');
  let clockMs = processStartedAt + 754;
  let ownedCorePid = null;
  let sampleCalls = 0;
  const scheduler = createManualScheduler();

  const timeline = createBootTimeline();
  const log = createDesktopDiagnostics(
    logPath,
    { appVersion: '1.5.5', packaged: true, bootId: 'boot-1', pid: 1000, platform: 'win32', arch: 'x64' },
    { now: () => new Date(clockMs) }
  );
  timeline.open(log, () => log.write('desktop-start', { totalMs: 210 }));

  const startupMemory = createStartupMemoryDiagnostics({
    processStartedAt,
    isAppReady: () => true,
    whenAppReady: () => Promise.resolve(),
    sampleStartupMemory: () => {
      sampleCalls += 1;
      return makeStartupSample(1000, 1001);
    },
    readSystemMemory: () => ({ freeKb: 8_000_000, totalKb: 16_000_000, pressurePercent: 50 }),
    readOwnedCorePid: () => ownedCorePid,
    writeDiagnostic: timeline.write,
    now: () => clockMs,
    schedule: scheduler.schedule,
  });

  assert.equal(startupMemory.record('window-visible-frame', processStartedAt + 754), true);
  assert.equal(sampleCalls, 0);
  assert.equal(startupMemory.record('window-visible-frame', processStartedAt + 900), false);
  assert.equal(scheduler.pending(), 1);

  clockMs = processStartedAt + 756;
  scheduler.flushAll();

  ownedCorePid = 5510;
  clockMs = processStartedAt + 1898;
  assert.equal(startupMemory.record('daemon-service-ready', clockMs), true);
  assert.equal(startupMemory.record('daemon-service-ready', clockMs + 50), false);
  assert.equal(sampleCalls, 1);

  clockMs = processStartedAt + 1900;
  scheduler.flushAll();
  assert.equal(sampleCalls, 2);

  await log.flush();
  const events = readJsonl(logPath).filter((entry) => entry.event === STARTUP_PROCESS_MEMORY_EVENT);
  assert.equal(events.length, 2);

  const [visible, daemon] = events;
  assert.equal(visible.milestone, 'window-visible-frame');
  assert.equal(visible.milestoneTotalMs, 754);
  assert.equal(visible.milestoneOccurredAt, '2026-12-15T02:00:00.754Z');
  assert.equal(visible.sampledAt, '2026-12-15T02:00:00.756Z');
  assert.equal(visible.sampledAtUnixMs, processStartedAt + 756);
  assert.equal(visible.sampleDelayMs, 2);
  assert.equal(visible.deferredUntilAppReady, false);
  assert.equal(visible.scope, 'electron-only');
  assert.equal(visible.electronTotals.workingSet.totalKb, 190_000);
  assert.equal(visible.electronTotals.privateMemory.totalKb, 132_000);
  assert.equal('peakWorkingSet' in visible.electronTotals, false);
  assert.equal('mainNodeMemory' in visible, false);
  assert.deepEqual(visible.nonCoverage, {
    localCore: { covered: false, ownedPid: null },
    otherNonElectronProcesses: { covered: false },
  });

  assert.equal(daemon.milestone, 'daemon-service-ready');
  assert.equal(daemon.milestoneTotalMs, 1898);
  assert.equal(daemon.sampleDelayMs, 2);
  assert.deepEqual(daemon.nonCoverage, {
    localCore: { covered: false, ownedPid: 5510 },
    otherNonElectronProcesses: { covered: false },
  });
});

test('early daemon-service-ready before app.whenReady preserves early boot events and defers sampling until ready', async (t) => {
  const dir = mkdtempSync(join(tmpdir(), 'mixdog-startup-mem-early-'));
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  const logPath = join(dir, 'desktop-diagnostics.jsonl');

  const processStartedAt = Date.parse('2026-12-15T02:10:00.000Z');
  let clockMs = processStartedAt + 80;
  let appReady = false;
  let resolveAppReady;
  const appReadyPromise = new Promise((resolve) => {
    resolveAppReady = resolve;
  });
  let sampledBeforeReady = false;
  const scheduler = createManualScheduler();
  const timeline = createBootTimeline();

  const startupMemory = createStartupMemoryDiagnostics({
    processStartedAt,
    isAppReady: () => appReady,
    whenAppReady: () => appReadyPromise,
    sampleStartupMemory: () => {
      if (!appReady) sampledBeforeReady = true;
      return makeStartupSample(2000, 2001);
    },
    readSystemMemory: () => ({ freeKb: 4_000_000, totalKb: 16_000_000, pressurePercent: 75 }),
    readOwnedCorePid: () => null,
    writeDiagnostic: timeline.write,
    now: () => clockMs,
    schedule: scheduler.schedule,
  });

  timeline.write('daemon-service-ready', { totalMs: clockMs - processStartedAt });
  assert.equal(startupMemory.record('daemon-service-ready', clockMs), true);
  assert.equal(scheduler.pending(), 0);

  clockMs = processStartedAt + 200;
  appReady = true;
  const log = createDesktopDiagnostics(
    logPath,
    { appVersion: '1.5.5', packaged: true, bootId: 'boot-early-1', pid: 2000, platform: 'linux', arch: 'x64' },
    { now: () => new Date(clockMs) }
  );
  timeline.open(log, () => log.write('desktop-start', { totalMs: clockMs - processStartedAt }));
  resolveAppReady();
  await appReadyPromise;
  await Promise.resolve();

  clockMs = processStartedAt + 205;
  scheduler.flushAll();
  await log.flush();

  const events = readJsonl(logPath);
  assert.deepEqual(
    events.map((entry) => entry.event),
    ['daemon-service-ready', 'desktop-start', STARTUP_PROCESS_MEMORY_EVENT]
  );
  assert.equal(events[0].totalMs, 80);
  assert.equal(typeof events[0].occurredAt, 'string');
  assert.equal(events[2].milestoneTotalMs, 80);
  assert.equal(events[2].deferredUntilAppReady, true);
  assert.equal(events[2].sampleDelayMs, 125);
  assert.equal(sampledBeforeReady, false);
});

test('sampling and pre-ready failures emit honest failure records without leaking error messages', async () => {
  const processStartedAt = Date.parse('2026-12-15T02:20:00.000Z');
  const clockMs = processStartedAt + 120;
  const scheduler = createManualScheduler();
  const written = [];

  const failingSources = createStartupMemoryDiagnostics({
    processStartedAt,
    isAppReady: () => true,
    whenAppReady: () => Promise.resolve(),
    sampleStartupMemory: () => {
      throw new Error('sensitive C:\\Users\\bob\\secret.key');
    },
    readSystemMemory: () => {
      throw new TypeError('sysmem token=xyz');
    },
    readOwnedCorePid: () => null,
    writeDiagnostic: (event, details) => written.push({ event, ...details }),
    now: () => clockMs,
    schedule: scheduler.schedule,
  });

  failingSources.record('window-visible-frame', clockMs);
  scheduler.flushAll();

  assert.equal(written.length, 1);
  assert.equal(written[0].scope, 'electron-only');
  assert.equal(written[0].collection.appMetrics, 'failed');
  assert.equal(written[0].collection.appMetricsErrorName, 'Error');
  assert.deepEqual(written[0].systemMemory, { status: 'failed', errorName: 'TypeError' });
  assert.equal(JSON.stringify(written[0]).includes('bob'), false);
  assert.equal(JSON.stringify(written[0]).includes('token=xyz'), false);

  const preReadyWritten = [];
  let sampleCalled = false;
  const preReadyScheduler = createManualScheduler();
  const preReadyFail = createStartupMemoryDiagnostics({
    processStartedAt,
    isAppReady: () => false,
    whenAppReady: () => Promise.reject(new TypeError('app ready failed /secret')),
    sampleStartupMemory: () => {
      sampleCalled = true;
      return makeStartupSample(3001, 3002);
    },
    readSystemMemory: () => ({ freeKb: 1000, totalKb: 2000, pressurePercent: 50 }),
    readOwnedCorePid: () => null,
    writeDiagnostic: (event, details) => preReadyWritten.push({ event, ...details }),
    now: () => clockMs,
    schedule: preReadyScheduler.schedule,
  });

  preReadyFail.record('daemon-service-ready', clockMs);
  await new Promise((resolve) => setImmediate(resolve));
  preReadyScheduler.flushAll();

  assert.equal(sampleCalled, false);
  assert.equal(preReadyWritten.length, 1);
  assert.equal(preReadyWritten[0].deferredUntilAppReady, true);
  assert.equal(preReadyWritten[0].collection.appMetrics, 'failed');
  assert.equal(preReadyWritten[0].collection.appMetricsErrorName, 'TypeError');
  assert.equal(JSON.stringify(preReadyWritten[0]).includes('/secret'), false);
});
