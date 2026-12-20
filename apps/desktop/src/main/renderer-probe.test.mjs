import assert from 'node:assert/strict';
import { mkdtempSync, readFileSync, rmSync, utimesSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import test from 'node:test';

import { installRendererPerfProbe } from '../renderer/renderer-perf-probe.ts';
import {
  RENDERER_PROBE_FLAG_CLOCK_SKEW_MS,
  RENDERER_PROBE_FLAG_FILE,
  RENDERER_PROBE_FLAG_MAX_AGE_MS,
} from '../shared/renderer-probe.ts';
import {
  PROBE_MAX_CHANNELS,
  PROBE_MAX_PENDING_LINES,
  PROBE_MAX_SCRIPTS,
  PROBE_MESSAGE_MAX_CHARS,
  PROBE_REDACTED,
  createRendererProbeLog,
  probeLocation,
  rendererProbeLine,
} from './renderer-probe.ts';

const at = new Date('2026-01-01T00:00:00Z');
const script = (overrides = {}) => ({
  invoker: 'DIV#root.onclick',
  invokerType: 'event-listener',
  sourceURL:
    'file:///C:/Users/someone/AppData/Local/Programs/Mixdog/resources/app.asar/out/renderer/assets/index-abc.js',
  sourceFunctionName: 'publishAgentPool',
  sourceCharPosition: 120,
  duration: 61.25,
  forcedStyleAndLayoutDuration: 0,
  ...overrides,
});
const frame = (overrides = {}) =>
  JSON.stringify({
    kind: 'frame',
    entryType: 'long-animation-frame',
    duration: 80,
    blockingDuration: 30,
    styleAndLayoutDuration: 5,
    scripts: [script()],
    ...overrides,
  });

test('a location keeps only a file name and position, or a code name; anything else is redacted', () => {
  assert.equal(probeLocation('file:///C:/Users/someone/project/out/index-abc.js'), 'index-abc.js');
  assert.equal(probeLocation('https://localhost:5173/src/renderer/App.tsx?t=123&token=secret#frag'), 'App.tsx');
  assert.equal(probeLocation('https://host/a/b/chunk.js:12:7'), 'chunk.js:12:7');
  assert.equal(probeLocation('index-abc.js:40:2'), 'index-abc.js:40:2');
  assert.equal(probeLocation('Window.requestAnimationFrame'), 'Window.requestAnimationFrame');
  assert.equal(probeLocation('please fix the login bug in my repo'), PROBE_REDACTED);
  assert.equal(probeLocation('C:\\Users\\someone\\secret.txt'), PROBE_REDACTED);
  assert.equal(probeLocation('/home/someone/notes.md'), PROBE_REDACTED);
  assert.equal(probeLocation('https://host/path/'), PROBE_REDACTED);
});

test('a frame line carries the reduced locations and refuses non-finite numbers', () => {
  const line = JSON.parse(rendererProbeLine(frame({ prompt: 'secret' }), at));
  assert.deepEqual(line.scripts, [
    {
      invoker: 'DIV#root.onclick',
      invokerType: 'event-listener',
      sourceURL: 'index-abc.js',
      sourceFunctionName: 'publishAgentPool',
      sourceCharPosition: 120,
      duration: 61.3,
      forcedStyleAndLayoutDuration: 0,
    },
  ]);
  assert.equal('prompt' in line, false);
  assert.equal(
    JSON.parse(rendererProbeLine(frame({ scripts: [script({ invokerType: 'typed text' })] }), at)).scripts[0]
      .invokerType,
    PROBE_REDACTED
  );
  assert.equal(rendererProbeLine(frame({ duration: '80' }), at), null);
  assert.equal(rendererProbeLine(frame({ scripts: [script({ duration: null })] }), at), null);
  // JSON text can say what no finite number holds; serializing Infinity would only send `null`.
  const overflowing = frame({ blockingDuration: 'OVERFLOW' }).replace('"OVERFLOW"', '1e400');
  assert.equal(JSON.parse(overflowing).blockingDuration, Number.POSITIVE_INFINITY);
  assert.equal(rendererProbeLine(overflowing, at), null, 'a non-finite duration');
});

test('a message over the size limit is refused without being parsed', () => {
  const parse = JSON.parse;
  let parsed = 0;
  JSON.parse = (...args) => {
    parsed += 1;
    return parse(...args);
  };
  try {
    assert.equal(rendererProbeLine('x'.repeat(PROBE_MESSAGE_MAX_CHARS + 1), at), null);
    assert.equal(rendererProbeLine({ kind: 'frame' }, at), null, 'only text is accepted');
    assert.equal(parsed, 0);
  } finally {
    JSON.parse = parse;
  }
});

test('at most N scripts and N channels of one message are read', () => {
  const scripts = Array.from({ length: PROBE_MAX_SCRIPTS + 30 }, () => ({
    invoker: 'a',
    invokerType: 'user-callback',
    sourceURL: 'b.js',
    sourceFunctionName: 'c',
    sourceCharPosition: 1,
    duration: 1,
    forcedStyleAndLayoutDuration: 0,
  }));
  assert.equal(JSON.parse(rendererProbeLine(frame({ scripts }), at)).scripts.length, PROBE_MAX_SCRIPTS);
  const ipc = Object.fromEntries(Array.from({ length: PROBE_MAX_CHANNELS + 50 }, (_, index) => [`c${index}`, index]));
  const summary = JSON.stringify({ kind: 'summary', windowMs: 10_000, frames: 600, longFrames: 2, blockedMs: 40, ipc });
  assert.equal(Object.keys(JSON.parse(rendererProbeLine(summary, at)).ipc).length, PROBE_MAX_CHANNELS);
});

test('a slow disk drops lines beyond the queue bound and the next summary counts them', async (t) => {
  const dataDir = mkdtempSync(join(tmpdir(), 'mixdog-renderer-probe-'));
  t.after(() => rmSync(dataDir, { recursive: true, force: true }));
  const log = createRendererProbeLog(() => dataDir);
  void log.write(frame());
  assert.equal(readFileExists(dataDir), false, 'nothing is written while the flag is absent');
  writeFileSync(join(dataDir, 'renderer-profile.on'), '');
  assert.equal(await log.enabled(), true);
  // All queued before the first append can finish.
  let queued;
  for (let index = 0; index < PROBE_MAX_PENDING_LINES + 25; index += 1) queued = log.write(frame());
  assert.equal(log.dropped(), 25);
  await queued;
  await log.write(JSON.stringify({ kind: 'summary', windowMs: 1, frames: 1, longFrames: 0, blockedMs: 0, ipc: {} }));
  const lines = readFileSync(join(dataDir, 'renderer-perf.jsonl'), 'utf8')
    .trim()
    .split('\n')
    .map((line) => JSON.parse(line));
  assert.equal(lines.length, PROBE_MAX_PENDING_LINES + 1);
  assert.equal(lines.at(-1).droppedLines, 25);
  assert.equal(log.dropped(), 0);
});

test('renderer-profile.on expires 24 h after its mtime and touching it starts a fresh window', async (t) => {
  const dataDir = mkdtempSync(join(tmpdir(), 'mixdog-renderer-probe-ttl-'));
  t.after(() => rmSync(dataDir, { recursive: true, force: true }));
  const flagPath = join(dataDir, RENDERER_PROBE_FLAG_FILE);
  const baseMs = Date.parse('2026-06-01T12:00:00Z');
  let nowMs = baseMs;
  const log = createRendererProbeLog(
    () => dataDir,
    () => nowMs
  );

  writeFileSync(flagPath, '');
  utimesSync(flagPath, new Date(baseMs), new Date(baseMs));
  assert.equal(await log.enabled(), true, 'fresh flag enables the probe');

  nowMs = baseMs + RENDERER_PROBE_FLAG_MAX_AGE_MS - 1;
  assert.equal(await log.enabled(), true, 'still active just before 24 h');

  nowMs = baseMs + RENDERER_PROBE_FLAG_MAX_AGE_MS;
  assert.equal(await log.enabled(), false, 'expired at 24 h from mtime');
  await log.write(frame());
  assert.equal(readFileExists(dataDir), false, 'expired flag prevents writes');

  // Touching the flag resets its 24 h window.
  utimesSync(flagPath, new Date(nowMs), new Date(nowMs));
  assert.equal(await log.enabled(), true, 'touched flag re-enables the probe');

  // A just-written flag whose mtime leads the clock by the file system's skew counts as written now.
  utimesSync(flagPath, new Date(nowMs + 1), new Date(nowMs + 1));
  assert.equal(await log.enabled(), true, 'mtime 1 ms ahead of now is a fresh flag');
  utimesSync(
    flagPath,
    new Date(nowMs + RENDERER_PROBE_FLAG_CLOCK_SKEW_MS),
    new Date(nowMs + RENDERER_PROBE_FLAG_CLOCK_SKEW_MS)
  );
  assert.equal(await log.enabled(), true, 'mtime at the skew bound is a fresh flag');

  // A future mtime cannot activate or extend the 24 h window.
  utimesSync(
    flagPath,
    new Date(nowMs + RENDERER_PROBE_FLAG_CLOCK_SKEW_MS + 1),
    new Date(nowMs + RENDERER_PROBE_FLAG_CLOCK_SKEW_MS + 1)
  );
  assert.equal(await log.enabled(), false, 'mtime past the skew bound disables the probe');
  utimesSync(flagPath, new Date(nowMs + 60_000), new Date(nowMs + 60_000));
  assert.equal(await log.enabled(), false, 'future mtime disables the probe');
  await log.write(frame());
  assert.equal(readFileExists(dataDir), false, 'future-dated flag prevents writes');

  utimesSync(
    flagPath,
    new Date(nowMs + 10 * RENDERER_PROBE_FLAG_MAX_AGE_MS),
    new Date(nowMs + 10 * RENDERER_PROBE_FLAG_MAX_AGE_MS)
  );
  assert.equal(await log.enabled(), false, 'far-future mtime cannot extend the window');
});

test('renderer perf probe counts app-scheduled frames passively without requesting frames itself', async (t) => {
  const scheduled = new Map();
  let nextId = 1;
  let baseRafCalls = 0;
  const baseRaf = (cb) => {
    baseRafCalls += 1;
    const id = nextId++;
    scheduled.set(id, cb);
    return id;
  };
  const baseCancelRaf = (id) => {
    scheduled.delete(id);
  };
  const intervals = new Map();
  let nextInterval = 1;
  const mockWindow = {
    requestAnimationFrame: baseRaf,
    cancelAnimationFrame: baseCancelRaf,
    setInterval(fn, ms) {
      const id = nextInterval++;
      intervals.set(id, { fn, ms });
      return id;
    },
    clearInterval(id) {
      intervals.delete(id);
    },
  };
  let observedType = null;
  let disconnected = false;
  class MockPerformanceObserver {
    static supportedEntryTypes = ['long-animation-frame'];
    observe(opts) {
      observedType = opts.type;
    }
    disconnect() {
      disconnected = true;
    }
  }
  const prevWindow = globalThis.window;
  const prevObserver = globalThis.PerformanceObserver;
  globalThis.window = mockWindow;
  globalThis.PerformanceObserver = MockPerformanceObserver;
  t.after(() => {
    if (prevWindow === undefined) delete globalThis.window;
    else globalThis.window = prevWindow;
    if (prevObserver === undefined) delete globalThis.PerformanceObserver;
    else globalThis.PerformanceObserver = prevObserver;
  });

  const written = [];
  let ipcCounting = false;
  const probe = {
    enabled: async () => true,
    countIpc(on) {
      ipcCounting = on;
    },
    takeIpcCounts: () => ({ 'test:chan': 3 }),
    write(record) {
      written.push(record);
    },
  };

  const stop = installRendererPerfProbe({ rendererProbe: probe });
  // Wait for the async enabled() check to start recording.
  await Promise.resolve();
  await Promise.resolve();
  assert.equal(observedType, 'long-animation-frame');
  assert.equal(ipcCounting, true);
  assert.equal(baseRafCalls, 0, 'probe must never call requestAnimationFrame on its own');

  // Fire a summary while idle: 0 frames, no rAF scheduled.
  const summaryEntry = [...intervals.values()].find((entry) => entry.ms === 10_000);
  assert.ok(summaryEntry, 'summary interval registered');
  summaryEntry.fn();
  assert.equal(written.length, 1);
  assert.equal(written[0].kind, 'summary');
  assert.equal(written[0].frames, 0);
  assert.equal(baseRafCalls, 0);

  // Two app callbacks in the same frame count as 1 frame; a cancelled callback does not count;
  // a callback on a later timestamp counts as frame 2.
  const seen = [];
  const id1 = mockWindow.requestAnimationFrame((ts) => seen.push(['a', ts]));
  const id2 = mockWindow.requestAnimationFrame((ts) => seen.push(['b', ts]));
  const idCancelled = mockWindow.requestAnimationFrame((ts) => seen.push(['c', ts]));
  mockWindow.cancelAnimationFrame(idCancelled);
  scheduled.get(id1)(100);
  scheduled.get(id2)(100);
  const id3 = mockWindow.requestAnimationFrame((ts) => seen.push(['d', ts]));
  scheduled.get(id3)(116);
  assert.deepEqual(seen, [
    ['a', 100],
    ['b', 100],
    ['d', 116],
  ]);

  summaryEntry.fn();
  assert.equal(written.length, 2);
  assert.equal(written[1].frames, 2, 'counts distinct app-scheduled frames only');

  stop();
  assert.equal(disconnected, true);
  assert.equal(ipcCounting, false);
  assert.equal(mockWindow.requestAnimationFrame, baseRaf, 'teardown restores original requestAnimationFrame');
});

function readFileExists(dataDir) {
  try {
    readFileSync(join(dataDir, 'renderer-perf.jsonl'));
    return true;
  } catch {
    return false;
  }
}
