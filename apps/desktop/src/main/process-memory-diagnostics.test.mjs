import assert from 'node:assert/strict';
import { EventEmitter } from 'node:events';
import { test } from 'node:test';
import { WindowRouteRegistry } from './connections/window-routes.ts';
import {
  sampleProcessMemory,
  sampleStartupProcessMemory,
  shellRendererMemory,
  tagRendererSurface,
} from './process-memory-diagnostics.ts';

function contents(id, pid, { destroyed = false, crashed = false } = {}) {
  const readContent = () => assert.fail('diagnostics attempted to read renderer content');
  return Object.defineProperties(
    Object.assign(new EventEmitter(), {
      id,
      isDestroyed: () => destroyed,
      isCrashed: () => crashed,
      getOSProcessId: () => pid,
      getTitle: readContent,
      getURL: readContent,
      getLastWebPreferences: readContent,
      executeJavaScript: readContent,
    }),
    { session: { get: readContent }, mainFrame: { get: readContent } }
  );
}

test('the idle-reclaim figure sums only shell renderer processes and counts them', () => {
  const routes = new WindowRouteRegistry();
  const local = contents(1, 710);
  const server = contents(2, 720);
  const page = contents(3, 730);
  routes.register(local, 'local');
  routes.register(server, 'remote');
  const sample = sampleProcessMemory({
    getAppMetrics: () =>
      [
        [710, 100],
        [720, 50],
        [730, 900],
        [999, 7],
      ].map(([pid, kb]) => ({
        pid,
        type: 'Tab',
        memory: { workingSetSize: kb, peakWorkingSetSize: kb, privateBytes: kb / 2 },
      })),
    getAllWebContents: () => [local, server, page],
    browserPageWindow: (entry) => (entry === page ? { id: 3 } : null),
    ownerWindow: () => ({ id: 1 }),
    connectionIdFor: (id) => routes.connectionIdFor(id),
    localConnectionId: 'local',
  });
  assert.deepEqual(shellRendererMemory(sample), { workingSetKb: 150, privateKb: 75, processes: 2 });
  for (const metric of sample.processes) metric.privateKb = undefined;
  assert.equal(shellRendererMemory(sample).privateKb, null, 'an OS that reports no private memory');
});

test('memory diagnostics identify live surfaces without inferring roles from content or collapsing shared PIDs', () => {
  const local = contents(1, 710);
  const server = contents(2, 720);
  const page = contents(3, 730);
  const cardShell = contents(4, 740);
  const cardView = contents(5, 730);
  const unowned = contents(6, 750);
  const unknownWindow = contents(7, 760);
  const routes = new WindowRouteRegistry();
  routes.register(local, 'local');
  routes.register(server, 'not-for-diagnostics/private-host');
  const cardWindow = { id: 104, webContents: cardShell };
  tagRendererSurface(cardWindow, 'remote-host');
  tagRendererSurface(cardWindow, 'capture', cardView);
  const ownerWindowIds = new Map([
    [local, 101],
    [server, 102],
    [page, 101], // Electron currently sees the adopted view in the shell.
    [unknownWindow, 107],
  ]);
  const sources = {
    getAppMetrics: () =>
      [710, 720, 730, 740, 750, 760, 770].map((pid) => ({
        pid,
        type: 'Tab',
        memory: { workingSetSize: 1024, peakWorkingSetSize: 1200, privateBytes: 800 },
      })),
    getAllWebContents: () => [
      local,
      server,
      page,
      cardShell,
      cardView,
      unowned,
      unknownWindow,
      contents(8, 770, { destroyed: true }),
      contents(9, 770, { crashed: true }),
      contents(10, 0),
    ],
    browserPageWindow: (entry) => (entry === page ? { id: 103 } : null),
    ownerWindow: (entry) => (ownerWindowIds.has(entry) ? { id: ownerWindowIds.get(entry) } : null),
    connectionIdFor: (id) => routes.connectionIdFor(id),
    localConnectionId: 'local',
  };
  const sample = JSON.parse(JSON.stringify(sampleProcessMemory(sources)));
  assert.deepEqual(Object.keys(sample).sort(), ['processes', 'rendererAttribution']);
  assert.deepEqual(sample.rendererAttribution, [
    { rendererOsPid: 710, webContentsId: 1, windowId: 101, role: 'local-shell' },
    { rendererOsPid: 720, webContentsId: 2, windowId: 102, role: 'server-shell' },
    { rendererOsPid: 730, webContentsId: 3, windowId: 103, role: 'browser-page' },
    { rendererOsPid: 740, webContentsId: 4, windowId: 104, role: 'remote-host' },
    { rendererOsPid: 730, webContentsId: 5, windowId: 104, role: 'capture' },
    { rendererOsPid: 750, webContentsId: 6, windowId: null, role: 'unclassified' },
    { rendererOsPid: 760, webContentsId: 7, windowId: 107, role: 'unclassified' },
  ]);
  assert.deepEqual(
    sample.processes.find(({ pid }) => pid === 730),
    {
      pid: 730,
      type: 'Tab',
      workingSetKb: 1024,
      peakWorkingSetKb: 1200,
      privateKb: 800,
    }
  );
  assert.equal(sample.processes.at(-1).pid, 770, 'processes without live contents still have their own metrics');
});

test('startup summary covers all unique Electron PIDs past the 32-row list cap, keeps roles disjoint, and never sums peaks', () => {
  const routes = new WindowRouteRegistry();
  const localShell = contents(1, 2001);
  const sharedPageA = contents(2, 2010);
  const sharedPageB = contents(3, 2010);
  const mixedPage = contents(4, 2011);
  const mixedCapture = contents(5, 2011);
  routes.register(localShell, 'local');
  tagRendererSurface({ id: 40, webContents: mixedCapture }, 'capture');

  const rawMetrics = [];
  for (let i = 1; i <= 36; i += 1) {
    const pid = 2000 + i;
    const type = i === 1 || i === 10 || i === 11 || i === 35 ? 'Tab' : i === 2 ? 'Browser' : i === 3 ? 'GPU' : 'Utility';
    rawMetrics.push({
      pid,
      type,
      memory: { workingSetSize: 100 * i, peakWorkingSetSize: 150 * i, privateBytes: 60 * i },
    });
  }
  rawMetrics.push({
    pid: 2002,
    type: 'Browser',
    memory: { workingSetSize: 999_999, peakWorkingSetSize: 999_999, privateBytes: 999_999 },
  });

  const sample = sampleStartupProcessMemory({
    getAppMetrics: () => rawMetrics,
    getAllWebContents: () => [localShell, sharedPageA, sharedPageB, mixedPage, mixedCapture],
    browserPageWindow: (entry) => (entry === sharedPageA || entry === sharedPageB || entry === mixedPage ? { id: 30 } : null),
    ownerWindow: (entry) => ({ id: entry.id }),
    connectionIdFor: (id) => routes.connectionIdFor(id),
    localConnectionId: 'local',
  });

  const sum1To36 = (36 * 37) / 2;
  assert.equal(sample.scope, 'electron-only');
  assert.equal(sample.processes.length, 32);
  assert.equal(sample.processes[0].peakWorkingSetKb, 150);
  assert.deepEqual(sample.processList, { total: 36, listed: 32, truncated: true });
  assert.equal(sample.collection.duplicatePidRows, 1);
  assert.equal('peakWorkingSet' in sample.electronTotals, false);
  assert.deepEqual(sample.electronTotals, {
    processCount: 36,
    webContentsCount: 5,
    workingSet: { totalKb: 100 * sum1To36, reportedProcesses: 36, missingProcesses: 0, complete: true },
    privateMemory: { totalKb: 60 * sum1To36, reportedProcesses: 36, missingProcesses: 0, complete: true },
  });
  assert.deepEqual(sample.byRole['browser-page'], {
    processCount: 1,
    webContentsCount: 2,
    workingSet: { totalKb: 1000, reportedProcesses: 1, missingProcesses: 0, complete: true },
    privateMemory: { totalKb: 600, reportedProcesses: 1, missingProcesses: 0, complete: true },
  });
  assert.deepEqual(sample.sharedRendererPids, [{ pid: 2011, roles: ['browser-page', 'capture'], webContentsCount: 2 }]);
  assert.equal(sample.byRole['shared-renderer'].processCount, 1);
  assert.equal(sample.byRole['unattributed-renderer'].processCount, 1);
  const buckets = Object.values(sample.byRole);
  assert.equal(
    buckets.reduce((acc, b) => acc + b.processCount, 0),
    sample.electronTotals.processCount
  );
  assert.equal(
    buckets.reduce((acc, b) => acc + (b.workingSet.totalKb ?? 0), 0),
    sample.electronTotals.workingSet.totalKb
  );
  assert.equal(
    buckets.reduce((acc, b) => acc + (b.privateMemory.totalKb ?? 0), 0),
    sample.electronTotals.privateMemory.totalKb
  );
});

test('startup summary keeps private memory separate from working set when absent or partial', () => {
  const routes = new WindowRouteRegistry();
  const local = contents(1, 3001);
  routes.register(local, 'local');
  const common = {
    getAllWebContents: () => [local],
    browserPageWindow: () => null,
    ownerWindow: () => ({ id: 1 }),
    connectionIdFor: (id) => routes.connectionIdFor(id),
    localConnectionId: 'local',
  };

  const noPrivate = sampleStartupProcessMemory({
    ...common,
    getAppMetrics: () => [
      { pid: 3000, type: 'Browser', memory: { workingSetSize: 500, peakWorkingSetSize: 600 } },
      { pid: 3001, type: 'Tab', memory: { workingSetSize: 900, peakWorkingSetSize: 950 } },
    ],
  });
  assert.equal(noPrivate.collection.appMetrics, 'ok');
  assert.deepEqual(noPrivate.electronTotals.workingSet, {
    totalKb: 1400,
    reportedProcesses: 2,
    missingProcesses: 0,
    complete: true,
  });
  assert.deepEqual(noPrivate.electronTotals.privateMemory, {
    totalKb: null,
    reportedProcesses: 0,
    missingProcesses: 2,
    complete: false,
  });

  const partialPrivate = sampleStartupProcessMemory({
    ...common,
    getAppMetrics: () => [
      { pid: 3000, type: 'Browser', memory: { workingSetSize: 500, peakWorkingSetSize: 600, privateBytes: 320 } },
      { pid: 3001, type: 'Tab', memory: { workingSetSize: 900, peakWorkingSetSize: 950 } },
    ],
  });
  assert.equal(partialPrivate.collection.appMetrics, 'partial');
  assert.deepEqual(partialPrivate.electronTotals.privateMemory, {
    totalKb: 320,
    reportedProcesses: 1,
    missingProcesses: 1,
    complete: false,
  });
  assert.equal(partialPrivate.byRole['local-shell'].privateMemory.totalKb, null);
});

test('startup summary preserves partial data on collection failures without leaking error messages', () => {
  const routes = new WindowRouteRegistry();
  const local = contents(1, 4001);
  routes.register(local, 'local');

  const metricsFailed = sampleStartupProcessMemory({
    getAppMetrics: () => {
      throw new TypeError('secret C:\\Users\\alice\\token');
    },
    getAllWebContents: () => [local],
    browserPageWindow: () => null,
    ownerWindow: () => ({ id: 1 }),
    connectionIdFor: (id) => routes.connectionIdFor(id),
    localConnectionId: 'local',
  });
  assert.equal(metricsFailed.collection.appMetrics, 'failed');
  assert.equal(metricsFailed.collection.appMetricsErrorName, 'TypeError');
  assert.equal(metricsFailed.rendererAttribution.length, 1);
  assert.equal(metricsFailed.collection.unmatchedWebContentsCount, 1);
  assert.equal(JSON.stringify(metricsFailed).includes('alice'), false);

  const flaky = Object.assign(new EventEmitter(), {
    id: 2,
    isDestroyed: () => {
      throw new Error('gone');
    },
    isCrashed: () => false,
    getOSProcessId: () => 4002,
  });
  const partialContents = sampleStartupProcessMemory({
    getAppMetrics: () => [{ pid: 4001, type: 'Tab', memory: { workingSetSize: 500, peakWorkingSetSize: 550, privateBytes: 300 } }],
    getAllWebContents: () => [local, flaky],
    browserPageWindow: () => null,
    ownerWindow: () => ({ id: 1 }),
    connectionIdFor: (id) => routes.connectionIdFor(id),
    localConnectionId: 'local',
  });
  assert.equal(partialContents.collection.webContents, 'partial');
  assert.equal(partialContents.collection.failedWebContentsCount, 1);
  assert.equal(partialContents.rendererAttribution.length, 1);

  const contentsFailed = sampleStartupProcessMemory({
    getAppMetrics: () => [{ pid: 4001, type: 'Tab', memory: { workingSetSize: 500, peakWorkingSetSize: 550, privateBytes: 300 } }],
    getAllWebContents: () => {
      throw new RangeError('internal secret');
    },
    browserPageWindow: () => null,
    ownerWindow: () => ({ id: 1 }),
    connectionIdFor: (id) => routes.connectionIdFor(id),
    localConnectionId: 'local',
  });
  assert.equal(contentsFailed.collection.webContents, 'failed');
  assert.equal(contentsFailed.collection.webContentsErrorName, 'RangeError');
  assert.equal(contentsFailed.byRole['unattributed-renderer'].processCount, 1);
  assert.equal(JSON.stringify(contentsFailed).includes('secret'), false);
});
