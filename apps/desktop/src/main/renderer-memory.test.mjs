import assert from 'node:assert/strict';
import { EventEmitter } from 'node:events';
import { test } from 'node:test';

import { installRendererMemory } from '../preload/renderer-memory.ts';
import { createIdleReclaim } from './idle-reclaim.ts';
import { createHeapSampler, readRendererHeap, reclaimRenderer, releaseRendererPages } from './renderer-memory.ts';

const KB = 1024;
const LIMIT_KB = 4_000_000;

/** A page with the preload installed, reached as main reaches it: `rows` are its streaming rows, `true` where shown. */
function openPage(t, { visibility = 'visible', rows = [], limit = LIMIT_KB * KB } = {}) {
  const saved = { document: globalThis.document, memory: Object.getOwnPropertyDescriptor(performance, 'memory') };
  const cleared = [];
  globalThis.document = {
    visibilityState: visibility,
    querySelectorAll: (selector) =>
      selector === '.message.streaming' ? rows.map((shown) => ({ checkVisibility: () => shown })) : [],
  };
  Object.defineProperty(performance, 'memory', {
    configurable: true,
    value: { usedJSHeapSize: 130 * KB, jsHeapSizeLimit: limit },
  });
  process.getHeapStatistics = () => ({
    usedHeapSize: 100,
    totalHeapSize: 200,
    totalPhysicalSize: 180,
    mallocedMemory: 5,
    heapSizeLimit: LIMIT_KB,
  });
  process.getBlinkMemoryInfo = () => ({ allocated: 40, total: 60 });
  t.after(() => {
    globalThis.document = saved.document;
    if (saved.memory) Object.defineProperty(performance, 'memory', saved.memory);
    else delete performance.memory;
    delete process.getHeapStatistics;
    delete process.getBlinkMemoryInfo;
  });
  const page = new EventEmitter();
  installRendererMemory(page, {
    clearCache: () => cleared.push(true),
    getResourceUsage: () => ({ images: { count: 2, size: 7 * KB, liveSize: 0 }, fonts: { count: 1, size: 0, liveSize: 0 } }),
  });
  const contents = {
    isDestroyed: () => false,
    postMessage: (channel, ask, ports) => page.emit(channel, { ports }, ask),
    executeJavaScript: async () => {},
  };
  return { contents, cleared };
}

/** Electron's port pair as main sees it: `port2.close` is what a page that goes away does to its end. `open` counts the
 *  ports main still holds. */
let open = 0;
const openChannel = async () => {
  open += 1;
  let held = true;
  const close = () => {
    if (!held) return;
    held = false;
    open -= 1;
    port1.emit('close');
  };
  const port1 = Object.assign(new EventEmitter(), { start() {}, close });
  const port2 = { postMessage: (data) => port1.emit('message', { data }), close: () => port1.emit('close') };
  return { port1, port2 };
};
const kept = new AbortController().signal;
const heapOf = (contents, signal = kept) => readRendererHeap(contents, signal, openChannel);
const release = (contents, signal = kept) => releaseRendererPages(contents, signal, openChannel);
const turn = () => new Promise(setImmediate);

test('the window heap is read as sizes: V8 with its external memory, Blink, and the resource cache', async (t) => {
  const { contents } = openPage(t);
  assert.deepEqual(await heapOf(contents), {
    v8UsedKb: 100,
    v8TotalKb: 200,
    v8PhysicalKb: 180,
    v8MallocedKb: 5,
    v8ExternalKb: 30,
    blinkAllocatedKb: 40,
    blinkTotalKb: 60,
    resourcesKb: { images: 7, fonts: 0 },
  });
});

test('external memory is left out where Chromium only gives rounded sizes', async (t) => {
  const { contents } = openPage(t, { limit: 4_000_000_000 });
  assert.equal('v8ExternalKb' in (await heapOf(contents)), false);
});

test('pages are released unless a reply streams where the user can see it', async (t) => {
  const quiet = openPage(t);
  assert.equal((await release(quiet.contents)).released, true);
  assert.equal(quiet.cleared.length, 1);

  const watched = openPage(t, { rows: [false, true] });
  assert.deepEqual(await release(watched.contents), { released: false, clearMs: 0 });
  assert.equal(watched.cleared.length, 0);

  const keptHidden = openPage(t, { rows: [false] });
  assert.equal((await release(keptHidden.contents)).released, true);

  const minimized = openPage(t, { visibility: 'hidden', rows: [true] });
  assert.equal((await release(minimized.contents)).released, true);
});

test('a page that goes away, cannot be asked, fails, or hangs until the wait ends answers null and leaves no port', async (t) => {
  const page = { isDestroyed: () => false, postMessage: (_channel, _ask, [port]) => port.close() };
  assert.equal(await heapOf(page), null);
  assert.equal(await heapOf({ ...page, isDestroyed: () => true }), null);
  const refused = () => {
    throw new Error('Object has been destroyed');
  };
  assert.equal(await heapOf({ ...page, postMessage: refused }), null);

  const { contents } = openPage(t);
  process.getHeapStatistics = refused;
  assert.equal(await heapOf(contents), null);

  const ending = new AbortController();
  const hung = heapOf({ ...page, postMessage() {} }, ending.signal);
  await turn();
  assert.equal(open, 1);
  ending.abort();
  assert.equal(await hung, null);
  assert.equal(await heapOf({ ...page, postMessage: refused }, ending.signal), null);
  assert.equal(open, 0);
});

/** An idle controller whose window has just been left, reclaiming `contents`. */
function leaveWindow(t, contents) {
  t.mock.timers.enable({ apis: ['setTimeout'] });
  const state = { focused: false, records: [], answer: null };
  const idle = createIdleReclaim({
    delayMs: 1,
    isFocused: () => state.focused,
    reclaim: (run) => {
      state.answer = reclaimRenderer(
        contents,
        run,
        {
          memory: () => ({ workingSetKb: 2, privateKb: 1, processes: 1 }),
          releasesPages: true,
          record: (details) => state.records.push(details),
        },
        openChannel
      );
      return state.answer;
    },
  });
  idle.onBlur();
  t.mock.timers.tick(1);
  const settled = async () => {
    await state.answer;
    t.mock.timers.tick(60_000);
    await turn();
    return state.records;
  };
  const comeBack = () => {
    state.focused = true;
    idle.onFocus();
  };
  return { settled, comeBack };
}

test('an idle window releases its pages and records its memory before and after', async (t) => {
  const { contents, cleared } = openPage(t);
  const [record, ...more] = await leaveWindow(t, contents).settled();
  assert.equal(cleared.length, 1);
  assert.equal(more.length, 0);
  assert.equal(record.pagesReleased, true);
  assert.equal(record.beforePrivateKb, 1);
  assert.equal(record.heapBefore.v8UsedKb, 100);
  assert.equal(record.heapAfter.v8UsedKb, 100);
});

test('a user back while the caches are dropped keeps the pages', async (t) => {
  const { contents, cleared } = openPage(t);
  let left;
  contents.executeJavaScript = async () => left.comeBack();
  left = leaveWindow(t, contents);
  const [record] = await left.settled();
  assert.equal(cleared.length, 0);
  assert.equal(record.pagesReleased, false);
});

test('a page that cannot be asked once the memory settled still gets its record', async (t) => {
  const { contents } = openPage(t);
  const left = leaveWindow(t, contents);
  await turn();
  contents.postMessage = () => {
    throw new Error('Object has been destroyed');
  };
  const [record] = await left.settled();
  assert.equal(record.pagesReleased, true);
  assert.equal(record.heapAfter, null);
});

test('a hung page costs a memory sample its heap, never the sample', async () => {
  const written = [];
  const asks = [];
  const sample = createHeapSampler(
    (signal) =>
      new Promise((resolve) => {
        asks.push(resolve);
        signal.addEventListener('abort', () => resolve(null));
      }),
    (record) => written.push(record)
  );
  sample({ n: 1 });
  asks[0]({ v8UsedKb: 1 });
  await turn();
  assert.deepEqual(written, [{ n: 1, rendererHeap: { v8UsedKb: 1 } }]);
  sample({ n: 2 });
  await turn();
  assert.equal(written.length, 1, 'waits for the page');
  sample({ n: 3 });
  await turn();
  assert.deepEqual(written[1], { n: 2, rendererHeap: null });
  asks[1]({ v8UsedKb: 2 });
  asks[2]({ v8UsedKb: 3 });
  await turn();
  assert.deepEqual(
    written.map(({ n }) => n),
    [1, 2, 3],
    'a late answer writes nothing twice'
  );
});
