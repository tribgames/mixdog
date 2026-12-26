import assert from 'node:assert/strict';
import { registerHooks } from 'node:module';
import test from 'node:test';
import { DEFAULT_IDLE_TIMEOUT_MS, MarkdownWorkerHost } from './markdown-worker-host.ts';

class FakeWorker {
  handlers = new Map();
  sent = [];
  terminated = 0;
  addEventListener(type, listener) {
    this.handlers.set(type, listener);
  }
  postMessage(value) {
    this.sent.push(value);
  }
  terminate() {
    this.terminated += 1;
  }
  emit(type, event) {
    this.handlers.get(type)?.(event);
  }
  reply(index = 0) {
    const { id, text } = this.sent[index];
    this.emit('message', {
      data: {
        id,
        root: { type: 'root', children: [{ type: 'text', value: text }] },
      },
    });
  }
}

test('the parser starts lazily on demand, terminates after idle inactivity, and respawns cleanly on the next parse', async (t) => {
  t.mock.timers.enable({ apis: ['setTimeout'] });
  const workers = [];
  const host = new MarkdownWorkerHost(() => {
    const worker = new FakeWorker();
    workers.push(worker);
    return worker;
  }, 5_000);
  t.mock.timers.tick(120_000);
  assert.equal(workers.length, 0);
  assert.equal(host.active, false);

  const first = host.parse('one');
  assert.equal(workers.length, 1);
  assert.equal(host.active, true);
  // Idle termination refuses to kill a worker with an in-flight parse.
  assert.equal(host.terminateIdle(), false);
  t.mock.timers.tick(60_000);
  assert.equal(workers[0].terminated, 0, 'in-flight parse never times out the worker');

  workers[0].reply(0);
  assert.equal((await first).children[0].value, 'one');

  // After idleTimeoutMs with no in-flight work, the worker terminates without marking itself failed.
  t.mock.timers.tick(5_000);
  assert.equal(workers[0].terminated, 1);
  assert.equal(host.active, false);
  assert.equal(host.available, true);

  // Next parse lazily respawns a fresh worker.
  const second = host.parse('two');
  assert.equal(workers.length, 2);
  assert.equal(host.active, true);
  workers[1].reply(0);
  assert.equal((await second).children[0].value, 'two');
  assert.equal(host.terminateIdle(), true);
  assert.equal(workers[1].terminated, 1);
  assert.equal(host.active, false);
  assert.equal(host.available, true);

  // Default host terminates after DEFAULT_IDLE_TIMEOUT_MS of idle inactivity and respawns lazily on the next parse.
  assert.equal(DEFAULT_IDLE_TIMEOUT_MS, 60_000);
  const defaultWorkers = [];
  const defaultHost = new MarkdownWorkerHost(() => {
    const worker = new FakeWorker();
    defaultWorkers.push(worker);
    return worker;
  });
  const firstDefault = defaultHost.parse('default-1');
  defaultWorkers[0].reply(0);
  assert.equal((await firstDefault).children[0].value, 'default-1');
  t.mock.timers.tick(DEFAULT_IDLE_TIMEOUT_MS - 1);
  assert.equal(defaultWorkers[0].terminated, 0, 'default worker stays alive until idle timeout elapses');
  assert.equal(defaultHost.active, true);
  t.mock.timers.tick(1);
  assert.equal(defaultWorkers[0].terminated, 1, 'default worker terminates cleanly when idle timeout elapses');
  assert.equal(defaultHost.active, false);
  assert.equal(defaultHost.available, true);

  const respawnedDefault = defaultHost.parse('default-2');
  assert.equal(defaultWorkers.length, 2, 'next parse lazily respawns a fresh worker after default idle shutdown');
  assert.equal(defaultHost.active, true);
  defaultWorkers[1].reply(0);
  assert.equal((await respawnedDefault).children[0].value, 'default-2');
  assert.equal(defaultHost.terminateIdle(), true, 'explicit memory pressure still reclaims the idle worker early');
  assert.equal(defaultHost.active, false);
});

for (const type of ['error', 'messageerror']) {
  test(`${type} rejects all pending work and does not recreate a broken bootstrap`, async () => {
    const worker = new FakeWorker();
    let creations = 0;
    let prevented = 0;
    const host = new MarkdownWorkerHost(() => {
      creations += 1;
      return worker;
    });
    const first = host.parse('one');
    const second = host.parse('two');
    const settled = Promise.allSettled([first, second]);
    worker.emit(type, {
      message: 'failed',
      preventDefault() {
        prevented += 1;
      },
    });
    assert.deepEqual(
      (await settled).map((result) => result.status),
      ['rejected', 'rejected']
    );
    await assert.rejects(host.parse('later'));
    assert.equal(prevented, 1);
    assert.equal(creations, 1);
    assert.equal(worker.terminated, 1);
  });
}

test('a failed post rejects only its own parse and keeps the parser', async () => {
  const worker = new FakeWorker();
  const post = worker.postMessage.bind(worker);
  let failPost = true;
  worker.postMessage = (value) => {
    if (failPost) throw new Error('clone failed');
    post(value);
  };
  const host = new MarkdownWorkerHost(() => worker);
  await assert.rejects(host.parse('bad'), /clone failed/);
  failPost = false;
  const next = host.parse('good');
  worker.reply(0);
  assert.equal((await next).children[0].value, 'good');
  assert.equal(worker.terminated, 0);
});

test('client parses off-main-thread via lazy worker, deduplicates concurrent requests, terminates worker on idle reclaim, checks idle prefetch deadline, and falls back on worker failure', async (t) => {
  const originalWorker = Object.getOwnPropertyDescriptor(globalThis, 'Worker');
  const originalIdle = Object.getOwnPropertyDescriptor(globalThis, 'requestIdleCallback');
  const workers = [];
  const idleQueue = [];
  Object.defineProperty(globalThis, 'Worker', {
    configurable: true,
    value: class extends FakeWorker {
      constructor() {
        super();
        workers.push(this);
      }
    },
  });
  Object.defineProperty(globalThis, 'requestIdleCallback', {
    configurable: true,
    value: (callback) => {
      idleQueue.push(callback);
      return idleQueue.length;
    },
  });
  const {
    _failMarkdownParsersForTest,
    HIDDEN_WORKER_RECLAIM_MS,
    isMarkdownWorkerActive,
    parseStreamingMarkdownAst,
    openMarkdownPrefetch,
    preloadSyncMarkdownParser,
    readCachedStreamingMarkdownAst,
    syncMarkdownParserLoad,
  } = await import('./markdown-worker-client.ts');
  const { _runIdleReclaimForTest } = await import('./idle-reclaim.ts');
  const { enforceRendererCacheBudget } = await import('./renderer-cache-budget.ts');
  try {
    // 1. Preload does not spawn a worker; a speculative preload failure is recorded and recoverable.
    const hooks = registerHooks({
      resolve(specifier, context, nextResolve) {
        if (specifier === './markdown-ast' && context.parentURL?.includes('markdown-worker-client')) {
          throw new Error('simulated preload failure');
        }
        return nextResolve(specifier, context);
      },
    });
    try {
      await preloadSyncMarkdownParser();
      assert.match(syncMarkdownParserLoad().error.message, /simulated preload failure/);
    } finally {
      hooks.deregister();
    }
    assert.equal(workers.length, 0, 'preloading sync parser never spawns a worker');

    // 2. Async parses route through the lazy worker and deduplicate identical concurrent requests.
    const requests = Array.from({ length: 50 }, () => parseStreamingMarkdownAst('shared'));
    assert.equal(workers.length, 1, 'first async parse lazily spawns the worker');
    assert.equal(isMarkdownWorkerActive(), true);
    assert.equal(workers[0].sent.length, 1, 'concurrent identical requests share one worker message');
    workers[0].reply(0);
    const roots = await Promise.all(requests);
    assert.ok(roots.every((root) => root === roots[0]));
    assert.equal(readCachedStreamingMarkdownAst('shared'), roots[0]);

    // 3. Idle reclaim drops the AST cache and terminates the idle worker; next parse respawns it.
    _runIdleReclaimForTest();
    assert.equal(readCachedStreamingMarkdownAst('shared'), null, 'idle reclaim drops the AST cache');
    assert.equal(workers[0].terminated, 1, 'idle reclaim terminates the idle worker');
    assert.equal(isMarkdownWorkerActive(), false);

    const flushMicrotasks = async () => {
      for (let i = 0; i < 8; i += 1) await Promise.resolve();
    };
    const { ask } = openMarkdownPrefetch();
    // 4. Prefetch respects deadline.timeRemaining(): zero budget defers instead of starting a parse.
    ask(['prefetched-block']);
    assert.equal(idleQueue.length, 1);
    idleQueue.shift()({ didTimeout: false, timeRemaining: () => 0 });
    assert.equal(workers.length, 1, 'zero-budget idle turn must not spawn/dispatch a prefetch parse');
    assert.equal(idleQueue.length, 1, 'zero-budget turn reschedules prefetch');
    idleQueue.shift()({ didTimeout: false, timeRemaining: () => 5 });
    assert.equal(workers.length, 2, 'idle turn with remaining time respawns the worker for prefetch');
    workers[1].reply(0);
    await flushMicrotasks();
    assert.ok(readCachedStreamingMarkdownAst('prefetched-block'));

    // 4b. Repeated asks + idle ticks never exceed bounded in-flight concurrency (1).
    const sentBefore = workers[1].sent.length;
    ask(['scroll-a', 'scroll-b']);
    assert.equal(idleQueue.length, 1);
    idleQueue.shift()({ didTimeout: false, timeRemaining: () => 5 });
    assert.equal(workers[1].sent.length, sentBefore + 1, 'dispatches one in-flight prefetch parse');
    assert.equal(workers[1].sent.at(-1).text, 'scroll-a');
    // Scrolling replaces the queue while scroll-a is still in flight; no new idle turn or postMessage fires yet.
    ask(['scroll-c', 'scroll-d']);
    ask(['scroll-e', 'scroll-f']);
    assert.equal(idleQueue.length, 0, 'does not schedule another idle turn while a prefetch parse is in flight');
    assert.equal(workers[1].sent.length, sentBefore + 1, 'never dispatches concurrent speculative prefetches');
    // Settling scroll-a pumps only the latest queued range, one item at a time.
    workers[1].reply(sentBefore);
    await flushMicrotasks();
    assert.equal(idleQueue.length, 1, 'schedules the next prefetch turn once the in-flight prefetch settles');
    idleQueue.shift()({ didTimeout: false, timeRemaining: () => 5 });
    assert.equal(workers[1].sent.length, sentBefore + 2);
    assert.equal(workers[1].sent.at(-1).text, 'scroll-e', 'pumps the newest queued text, skipping replaced entries');
    workers[1].reply(sentBefore + 1);
    await flushMicrotasks();
    idleQueue.shift()({ didTimeout: false, timeRemaining: () => 5 });
    assert.equal(workers[1].sent.at(-1).text, 'scroll-f');
    workers[1].reply(sentBefore + 2);
    await flushMicrotasks();
    idleQueue.shift()({ didTimeout: false, timeRemaining: () => 5 });
    assert.equal(workers[1].sent.length, sentBefore + 3);
    assert.equal(idleQueue.length, 0, 'with every text parsed no further turn is asked for');
    assert.equal(readCachedStreamingMarkdownAst('scroll-c'), null, 'superseded queue item was never parsed');
    assert.ok(readCachedStreamingMarkdownAst('scroll-e'));
    assert.ok(readCachedStreamingMarkdownAst('scroll-f'));

    // 4c. A text whose parse fails or is not kept is tried once in an opening: the ones after it have their turn.
    const turn = async () => {
      idleQueue.shift()({ didTimeout: false, timeRemaining: () => 5 });
      await flushMicrotasks();
    };
    const sentTexts = (from) => workers[1].sent.slice(from).map(({ text }) => text);
    const triedFrom = workers[1].sent.length;
    const readAhead = ['fails', 'is-let-go', 'after-both'];
    ask(readAhead);
    _failMarkdownParsersForTest(true);
    await turn();
    _failMarkdownParsersForTest(false);
    await turn();
    assert.deepEqual(sentTexts(triedFrom), ['is-let-go'], 'the failed one is not tried again');
    workers[1].reply(triedFrom);
    await flushMicrotasks();
    enforceRendererCacheBudget(0);
    assert.equal(readCachedStreamingMarkdownAst('is-let-go'), null);
    await turn();
    assert.deepEqual(sentTexts(triedFrom), ['is-let-go', 'after-both'], 'nor the one not kept');
    workers[1].reply(triedFrom + 1);
    await flushMicrotasks();
    ask(readAhead);
    await turn();
    assert.equal(sentTexts(triedFrom).length, 2, 'asked again as the reader moves, it tries neither');
    assert.equal(idleQueue.length, 0);
    const reopened = openMarkdownPrefetch();
    reopened.ask(readAhead);
    await turn();
    assert.equal(sentTexts(triedFrom).at(-1), 'fails', 'opened again, it does');
    reopened.close();
    workers[1].reply(triedFrom + 2);
    await flushMicrotasks();
    assert.equal(idleQueue.length, 0, 'left, it reads no further');

    // 4d. A parse completing while document.visibilityState === 'hidden' re-arms the hidden reclaim timer.
    const originalDocument = Object.getOwnPropertyDescriptor(globalThis, 'document');
    const docListeners = new Map();
    const fakeDocument = {
      visibilityState: 'hidden',
      addEventListener(type, listener) {
        const list = docListeners.get(type) ?? [];
        list.push(listener);
        docListeners.set(type, list);
      },
    };
    const emitVisibility = (state) => {
      fakeDocument.visibilityState = state;
      for (const listener of docListeners.get('visibilitychange') ?? []) listener();
    };
    Object.defineProperty(globalThis, 'document', { configurable: true, value: fakeDocument });
    try {
      await t.test('hidden worker reclaim re-arms after parses settle while hidden', async (sub) => {
        sub.mock.timers.enable({ apis: ['setTimeout'] });
        // Active worker completes a parse while already hidden -> timer arms and terminates after HIDDEN_WORKER_RECLAIM_MS.
        const hiddenFirst = parseStreamingMarkdownAst('hidden-parse-1');
        sub.mock.timers.tick(HIDDEN_WORKER_RECLAIM_MS);
        assert.equal(workers[1].terminated, 0, 'in-flight parse prevents hidden termination');
        workers[1].reply(workers[1].sent.length - 1);
        await hiddenFirst;
        sub.mock.timers.tick(HIDDEN_WORKER_RECLAIM_MS - 1);
        assert.equal(workers[1].terminated, 0, 'worker stays alive until full hidden reclaim delay elapses');
        // Starting another parse clears the old timer; completing it re-arms a fresh delay.
        const hiddenSecond = parseStreamingMarkdownAst('hidden-parse-2');
        sub.mock.timers.tick(HIDDEN_WORKER_RECLAIM_MS);
        assert.equal(workers[1].terminated, 0);
        workers[1].reply(workers[1].sent.length - 1);
        await hiddenSecond;
        sub.mock.timers.tick(HIDDEN_WORKER_RECLAIM_MS - 1);
        assert.equal(workers[1].terminated, 0, 're-armed hidden reclaim delay counts from parse settlement');
        sub.mock.timers.tick(1);
        assert.equal(workers[1].terminated, 1, 'idle worker terminates once re-armed hidden timer elapses');
        assert.equal(isMarkdownWorkerActive(), false);

        // Spawning a fresh worker while already hidden arms the shorter hidden timeout; returning to visible switches cleanly to the visible idle timeout.
        const spawnedHidden = parseStreamingMarkdownAst('hidden-spawn-1');
        assert.equal(workers.length, 3);
        workers[2].reply(0);
        await spawnedHidden;
        sub.mock.timers.tick(HIDDEN_WORKER_RECLAIM_MS - 1);
        emitVisibility('visible');
        sub.mock.timers.tick(HIDDEN_WORKER_RECLAIM_MS);
        assert.equal(workers[2].terminated, 0, 'returning to visible cancels the shorter hidden reclaim timer');
        assert.equal(isMarkdownWorkerActive(), true);
        sub.mock.timers.tick(DEFAULT_IDLE_TIMEOUT_MS - HIDDEN_WORKER_RECLAIM_MS);
        assert.equal(workers[2].terminated, 1, 'visible idle worker terminates after DEFAULT_IDLE_TIMEOUT_MS');
        assert.equal(isMarkdownWorkerActive(), false);

        // Next uncached parse after idle shutdown lazily respawns a fresh worker while AST cache stays intact.
        assert.ok(readCachedStreamingMarkdownAst('hidden-spawn-1'));
        const respawnedVisible = parseStreamingMarkdownAst('visible-respawn-1');
        assert.equal(workers.length, 4);
        assert.equal(isMarkdownWorkerActive(), true);
        workers[3].reply(0);
        await respawnedVisible;
      });
    } finally {
      if (originalDocument) Object.defineProperty(globalThis, 'document', originalDocument);
      else delete globalThis.document;
    }

    // 5. Worker crash falls back cleanly to the main-thread parser (recovering the earlier preload failure).
    const fallbackPending = parseStreamingMarkdownAst('**recovered**');
    workers.at(-1).emit('error', { message: 'worker crashed', preventDefault() {} });
    const recovered = await fallbackPending;
    assert.equal(recovered.children[0].children[0].tagName, 'strong');
  } finally {
    _runIdleReclaimForTest();
    if (originalWorker) Object.defineProperty(globalThis, 'Worker', originalWorker);
    else delete globalThis.Worker;
    if (originalIdle) Object.defineProperty(globalThis, 'requestIdleCallback', originalIdle);
    else delete globalThis.requestIdleCallback;
  }
});

test('worker priority queue dispatches visible high parses ahead of offscreen normal and prefetch low parses, and supports promote', async () => {
  const worker = new FakeWorker();
  const host = new MarkdownWorkerHost(() => worker);

  // Offscreen ('normal') enqueued first in the same commit flush yields to a visible ('high') parse.
  const offscreenFirst = host.parse('offscreen-1', 'normal');
  const visibleFirst = host.parse('visible-1', 'high');
  assert.equal(worker.sent.length, 1, 'keeps one parse in flight on the worker');
  assert.equal(
    worker.sent[0].text,
    'visible-1',
    'visible high parse dispatches before earlier same-flush normal parse'
  );

  // Enqueue low, normal, and another low while visible-1 is in flight, then promote the second low to high.
  const lowA = host.parse('low-a', 'low');
  const offscreenSecond = host.parse('offscreen-2', 'normal');
  const promotedLow = host.parse('low-promoted', 'low');
  host.promote('low-promoted', 'high');

  worker.reply(0);
  assert.equal((await visibleFirst).children[0].value, 'visible-1');
  assert.equal(worker.sent[1].text, 'low-promoted', 'promoted high request preempts queued normal and low requests');

  worker.reply(1);
  assert.equal((await promotedLow).children[0].value, 'low-promoted');
  assert.equal(worker.sent[2].text, 'offscreen-1', 'normal FIFO order runs ahead of low');

  worker.reply(2);
  assert.equal((await offscreenFirst).children[0].value, 'offscreen-1');
  assert.equal(worker.sent[3].text, 'offscreen-2');

  worker.reply(3);
  assert.equal((await offscreenSecond).children[0].value, 'offscreen-2');
  assert.equal(worker.sent[4].text, 'low-a', 'low priority prefetch runs last');

  worker.reply(4);
  assert.equal((await lowA).children[0].value, 'low-a');
});

test('worker error rejects both in-flight and queued non-high parses and marks host unavailable', async () => {
  const worker = new FakeWorker();
  const host = new MarkdownWorkerHost(() => worker);
  const first = host.parse('queued-1', 'normal');
  const second = host.parse('queued-2', 'normal');
  assert.equal(worker.sent.length, 0, 'normal parses wait one microtask so same-flush high parses can preempt');
  await Promise.resolve();
  assert.equal(worker.sent.length, 1, 'dispatches first normal parse after microtask');
  assert.equal(worker.sent[0].text, 'queued-1');

  const settled = Promise.allSettled([first, second]);
  worker.emit('error', { message: 'boom', preventDefault() {} });
  assert.deepEqual(
    (await settled).map((result) => result.status),
    ['rejected', 'rejected']
  );
  assert.equal(host.available, false);
  assert.equal(worker.terminated, 1);
  await assert.rejects(host.parse('after-error', 'high'));
});
