import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import { installTestDom } from './test-support/test-dom.mjs';

const { restore } = installTestDom(null, {
  html: '<!doctype html><html><body><main></main></body></html>',
  expose: ['HTMLElement', 'Element', 'Node', 'Event'],
  actEnvironment: false,
});
test.after(restore);
const { createRoot } = await import('react-dom/client');
const { confirmSessionOpen, prepareSessionOpen, finalizeSessionOpen, currentOpenToken, rowsMountedAtEnd } =
  await import('./session-open-intent.ts');
const { defaultSessionLaneStore } = await import('./session-lane-store.ts');
const { useVisibleSessions } = await import('./use-visible-sessions.ts');
const { useTurnChanges, resetTurnChangesCache, bumpTurnChangesEpoch } = await import('./turn-changes-model.ts');
const { leadReviewSnapshotKindCache } = await import('./turn-review-cache.ts');
const { transcriptRowHeightStore } = await import('./transcript-row-estimates.ts');
globalThis.IS_REACT_ACT_ENVIRONMENT = true;

const turns = (count) =>
  Array.from({ length: count }, (_, n) => [
    { id: `u${n}`, kind: 'user', text: `ask ${n}`, checkpointId: `cp${n}` },
    { id: `a${n}`, kind: 'assistant', text: `- reply ${n}\n- more` },
    { id: `t${n}`, kind: 'turndone', checkpointId: `cp${n}` },
  ]).flat();

let hold = null;

function install(items) {
  const reads = [];
  window.mixdogDesktop = {
    prefetchSession: async (sessionId) => {
      defaultSessionLaneStore.apply({ sessionId, snapshot: { sessionId, items } });
      return true;
    },
    invokeCapability: async ({ capability, args }) => {
      reads.push([capability, args[0].checkpointId]);
      if (capability === 'getTurnReviewDiff') {
        return { value: { authoritative: true, snapshotKind: 'turn', checkpointId: '', files: [{ path: 'a.txt' }] } };
      }
      if (hold) await hold;
      return { value: { status: 'none', checkpointId: args[0].checkpointId, revision: 1, root: '', files: [] } };
    },
  };
  return reads;
}

// What the card's row paints in its FIRST commit: `unread` marks the row
// pending (data-transcript-pending), which holds the transcript's reveal.
async function firstCommit(sessionId, checkpointId, boundary) {
  const seen = [];
  function Card() {
    const { unread } = useTurnChanges({ sessionId, checkpointId, boundary, enabled: true });
    seen.push(unread);
    return null;
  }
  const root = createRoot(document.querySelector('main'));
  await act(async () => root.render(React.createElement(Card)));
  await act(async () => root.unmount());
  return seen[0];
}

test('core-direct open intent skips redundant preview reads and still prepares tail cards/reviews when confirmed', async (t) => {
  resetTurnChangesCache();
  const sessionId = 'direct-intent';
  const calls = [];
  const items = turns(2);
  window.mixdogDesktop = {
    previewSession: async (id) => {
      calls.push(['preview', id]);
      return { sessionId: id, items };
    },
    prefetchSession: async (id) => calls.push(['activate', id]) > 0,
    invokeCapability: async (request) => {
      calls.push(['capability', request.capability, request.args?.[0]?.checkpointId ?? '']);
      if (request.capability === 'getTurnReviewDiff') {
        return { value: { authoritative: true, snapshotKind: 'turn', checkpointId: '', files: [{ path: 'a.txt' }] } };
      }
      return {
        value: { status: 'none', checkpointId: request.args[0].checkpointId, revision: 1, root: '', files: [] },
      };
    },
  };
  t.after(() => {
    defaultSessionLaneStore.clear();
    defaultSessionLaneStore.setShownSessionIds([]);
    resetTurnChangesCache();
    delete window.mixdogDesktop;
  });
  // Abandoned intent sends no preview read and unsubscribes without running capability prefetches.
  const abandoned = prepareSessionOpen('abandoned-direct');
  assert.equal(prepareSessionOpen('abandoned-direct'), abandoned, 'press and focus join the same intent');
  finalizeSessionOpen(currentOpenToken('abandoned-direct'));
  assert.equal(await abandoned, true);
  defaultSessionLaneStore.apply({
    sessionId: 'abandoned-direct',
    frameSource: 'live',
    snapshot: { sessionId: 'abandoned-direct', items },
  });
  await new Promise((resolve) => setTimeout(resolve, 0));
  assert.deepEqual(calls, [], 'no redundant preview read or capability work for an abandoned intent');

  // Confirmed intent sends no preview read and runs prepareSessionRows as soon as positioned resume delivers the lane.
  const confirmed = prepareSessionOpen(sessionId);
  confirmSessionOpen(sessionId);
  finalizeSessionOpen(currentOpenToken(sessionId));
  assert.equal(await confirmed, true);
  assert.deepEqual(calls, [], 'no redundant thread/items/list preview read before positioned resume');
  defaultSessionLaneStore.setShownSessionIds([sessionId]);
  defaultSessionLaneStore.apply({
    sessionId,
    frameSource: 'live',
    snapshot: { sessionId, items, transcriptPositioned: true, transcriptWindowVersion: 1 },
  });
  await new Promise((resolve) => setTimeout(resolve, 0));
  assert.equal(
    calls.some(([kind]) => kind === 'preview' || kind === 'activate'),
    false,
    'never issues previewSession or prefetchSession on core-direct visible activation'
  );
  assert.deepEqual(
    calls
      .filter(([, cap]) => cap === 'getTurnChanges')
      .map(([, , cp]) => cp)
      .sort(),
    ['cp0', 'cp1'],
    'prefetches tail TurnChangesCard reads as soon as the positioned lane lands'
  );
  assert.equal(
    calls.filter(([, cap]) => cap === 'getTurnReviewDiff').length,
    1,
    'prefetches tail turn review as soon as the positioned lane lands'
  );
});

test('core-direct speculative hover without finalize never leaves a dangling store listener or prepares an unopened lane', async (t) => {
  resetTurnChangesCache();
  defaultSessionLaneStore.clear();
  const calls = [];
  const items = turns(2);
  let subscribed = 0;
  let released = 0;
  const subscribe = defaultSessionLaneStore.subscribe;
  defaultSessionLaneStore.subscribe = (sessionId, listener) => {
    subscribed += 1;
    const stop = subscribe.call(defaultSessionLaneStore, sessionId, listener);
    return () => {
      released += 1;
      stop();
    };
  };
  window.mixdogDesktop = {
    previewSession: async (id) => {
      calls.push(['preview', id]);
      return { sessionId: id, items };
    },
    invokeCapability: async (request) => {
      calls.push(['capability', request.capability, request.args?.[0]?.checkpointId ?? '']);
      if (request.capability === 'getTurnReviewDiff') {
        return { value: { authoritative: true, snapshotKind: 'turn', checkpointId: '', files: [{ path: 'a.txt' }] } };
      }
      return {
        value: { status: 'none', checkpointId: request.args[0].checkpointId, revision: 1, root: '', files: [] },
      };
    },
  };
  t.after(() => {
    defaultSessionLaneStore.subscribe = subscribe;
    finalizeSessionOpen(currentOpenToken('hovered-agent'));
    finalizeSessionOpen(currentOpenToken('clicked-agent'));
    defaultSessionLaneStore.clear();
    resetTurnChangesCache();
    delete window.mixdogDesktop;
  });

  // Hovering an uncached agent row (no confirm, no finalize) attaches zero store listeners.
  assert.equal(await prepareSessionOpen('hovered-agent'), true);
  assert.equal(subscribed, 0, 'speculative hover on uncached lane does not subscribe to the store');
  defaultSessionLaneStore.apply({
    sessionId: 'hovered-agent',
    frameSource: 'live',
    snapshot: { sessionId: 'hovered-agent', items },
  });
  await new Promise((resolve) => setTimeout(resolve, 0));
  assert.deepEqual(calls, [], 'late lane arrival for an unconfirmed hovered row triggers no row preparation');

  // Hovering an already-cached lane prepares its tail rows immediately without leaving a listener.
  assert.equal(await prepareSessionOpen('hovered-agent'), true);
  await new Promise((resolve) => setTimeout(resolve, 0));
  assert.equal(subscribed, 0, 'cached lane preparation attaches no store listener');
  assert.equal(
    calls.filter(([, cap]) => cap === 'getTurnChanges').length,
    2,
    'cached lane hover still warms tail TurnChangesCard reads'
  );
  calls.length = 0;

  // Clicking an uncached row confirms the intent, attaches the wait, prepares on delivery, and unsubscribes.
  assert.equal(await prepareSessionOpen('clicked-agent'), true);
  assert.equal(subscribed, 0, 'still no store listener before confirmation');
  confirmSessionOpen('clicked-agent');
  assert.equal(subscribed, 1, 'confirmSessionOpen attaches the lane wait');
  assert.equal(subscribed - released, 1);
  defaultSessionLaneStore.apply({
    sessionId: 'clicked-agent',
    frameSource: 'live',
    snapshot: { sessionId: 'clicked-agent', items, transcriptPositioned: true, transcriptWindowVersion: 1 },
  });
  await new Promise((resolve) => setTimeout(resolve, 0));
  assert.equal(subscribed - released, 0, 'lane delivery unsubscribes cleanly');
  assert.deepEqual(
    calls
      .filter(([, cap]) => cap === 'getTurnChanges')
      .map(([, , cp]) => cp)
      .sort(),
    ['cp0', 'cp1']
  );
});

test('closing a confirmed uncached session before first delivery releases its store subscription without a new intent', async (t) => {
  resetTurnChangesCache();
  defaultSessionLaneStore.clear();
  const calls = [];
  const items = turns(2);
  let subscribed = 0;
  let released = 0;
  const subscribe = defaultSessionLaneStore.subscribe;
  defaultSessionLaneStore.subscribe = (sessionId, listener) => {
    subscribed += 1;
    const stop = subscribe.call(defaultSessionLaneStore, sessionId, listener);
    return () => {
      released += 1;
      stop();
    };
  };
  window.mixdogDesktop = {
    previewSession: async () => null,
    setVisibleSessions: async () => true,
    invokeCapability: async (request) => {
      calls.push(['capability', request.capability, request.args?.[0]?.checkpointId ?? '']);
      if (request.capability === 'getTurnReviewDiff') {
        return { value: { authoritative: true, snapshotKind: 'turn', checkpointId: '', files: [{ path: 'a.txt' }] } };
      }
      return {
        value: { status: 'none', checkpointId: request.args[0].checkpointId, revision: 1, root: '', files: [] },
      };
    },
  };
  function Visible({ ids }) {
    useVisibleSessions(ids);
    return null;
  }
  const root = createRoot(document.querySelector('main'));
  t.after(async () => {
    await act(async () => root.unmount());
    defaultSessionLaneStore.subscribe = subscribe;
    finalizeSessionOpen(currentOpenToken('closed-cold'));
    defaultSessionLaneStore.clear();
    resetTurnChangesCache();
    delete window.mixdogDesktop;
  });

  await act(async () => root.render(React.createElement(Visible, { ids: ['prev'] })));
  assert.equal(await prepareSessionOpen('closed-cold'), true);
  confirmSessionOpen('closed-cold');
  finalizeSessionOpen(currentOpenToken('closed-cold'));
  assert.equal(subscribed - released, 1, 'confirmed uncached open attaches one lane wait');
  await act(async () => root.render(React.createElement(Visible, { ids: ['closed-cold'] })));
  assert.equal(subscribed - released, 1, 'becoming visible keeps the wait active');

  await act(async () => root.render(React.createElement(Visible, { ids: [] })));
  assert.equal(subscribed - released, 0, 'closing without first delivery releases the store subscription');
  assert.deepEqual(defaultSessionLaneStore.subscribedSessionIds(), []);

  defaultSessionLaneStore.apply({
    sessionId: 'closed-cold',
    frameSource: 'live',
    snapshot: { sessionId: 'closed-cold', items, transcriptPositioned: true, transcriptWindowVersion: 1 },
  });
  await new Promise((resolve) => setTimeout(resolve, 0));
  assert.deepEqual(calls, [], 'late delivery after close triggers no row preparation');
});

test('same-frame navigation after confirmSessionOpen preserves warmup when the target becomes visible before delivery', async (t) => {
  resetTurnChangesCache();
  defaultSessionLaneStore.clear();
  const calls = [];
  const items = turns(2);
  let subscribed = 0;
  let released = 0;
  const subscribe = defaultSessionLaneStore.subscribe;
  defaultSessionLaneStore.subscribe = (sessionId, listener) => {
    subscribed += 1;
    const stop = subscribe.call(defaultSessionLaneStore, sessionId, listener);
    return () => {
      released += 1;
      stop();
    };
  };
  window.mixdogDesktop = {
    previewSession: async () => null,
    setVisibleSessions: async () => true,
    invokeCapability: async (request) => {
      calls.push(['capability', request.capability, request.args?.[0]?.checkpointId ?? '']);
      if (request.capability === 'getTurnReviewDiff') {
        return { value: { authoritative: true, snapshotKind: 'turn', checkpointId: '', files: [{ path: 'a.txt' }] } };
      }
      return {
        value: { status: 'none', checkpointId: request.args[0].checkpointId, revision: 1, root: '', files: [] },
      };
    },
  };
  function Visible({ ids }) {
    useVisibleSessions(ids);
    return null;
  }
  const root = createRoot(document.querySelector('main'));
  t.after(async () => {
    await act(async () => root.unmount());
    defaultSessionLaneStore.subscribe = subscribe;
    finalizeSessionOpen(currentOpenToken('same-frame'));
    defaultSessionLaneStore.clear();
    resetTurnChangesCache();
    delete window.mixdogDesktop;
  });

  await act(async () => root.render(React.createElement(Visible, { ids: ['prev'] })));
  assert.equal(await prepareSessionOpen('same-frame'), true);
  confirmSessionOpen('same-frame');
  finalizeSessionOpen(currentOpenToken('same-frame'));
  assert.equal(subscribed - released, 1, 'confirmed wait survives before React commits the new visible set');
  await act(async () => root.render(React.createElement(Visible, { ids: ['same-frame'] })));
  assert.equal(subscribed - released, 1, 'same-frame navigation keeps the confirmed wait active');

  defaultSessionLaneStore.apply({
    sessionId: 'same-frame',
    frameSource: 'live',
    snapshot: { sessionId: 'same-frame', items, transcriptPositioned: true, transcriptWindowVersion: 1 },
  });
  await new Promise((resolve) => setTimeout(resolve, 0));
  assert.equal(subscribed - released, 0, 'lane delivery unsubscribes cleanly');
  assert.deepEqual(
    calls
      .filter(([, cap]) => cap === 'getTurnChanges')
      .map(([, , cp]) => cp)
      .sort(),
    ['cp0', 'cp1']
  );
  assert.equal(calls.filter(([, cap]) => cap === 'getTurnReviewDiff').length, 1);
});

test('the intent to open a session reads its rows changed-files cards once, before the click commits', async (t) => {
  resetTurnChangesCache();
  const reads = install(turns(3));
  t.after(() => {
    delete window.mixdogDesktop;
    resetTurnChangesCache();
  });
  assert.equal(
    await firstCommit('s-cold', 'cp2', 't2'),
    true,
    'without the intent the card is unread in its first commit'
  );
  reads.length = 0;
  const cardReads = () => reads.filter((read) => read[0] === 'getTurnChanges').map((read) => read[1]);

  assert.equal(await prepareSessionOpen('s-intent'), true);
  await new Promise((resolve) => setTimeout(resolve, 0));
  // Press, then focus, then the open itself: one read per card, not per call.
  await prepareSessionOpen('s-intent');
  await new Promise((resolve) => setTimeout(resolve, 0));
  assert.deepEqual(cardReads().sort(), ['cp0', 'cp1', 'cp2']);

  for (const n of [0, 1, 2]) {
    assert.equal(await firstCommit('s-intent', `cp${n}`, `t${n}`), false, `card ${n} is read in the click commit`);
  }
  assert.equal(cardReads().length, 3, 'the mounted cards joined the prefetch: no second read');
});

test('a card mounting while the intent read is in flight joins it under the card exact key: one read', async (t) => {
  resetTurnChangesCache();
  const reads = install(turns(1));
  let release;
  hold = new Promise((resolve) => {
    release = resolve;
  });
  t.after(() => {
    hold = null;
    delete window.mixdogDesktop;
    resetTurnChangesCache();
  });
  await prepareSessionOpen('s-flight');
  await new Promise((resolve) => setTimeout(resolve, 0));
  assert.equal(reads.filter((read) => read[0] === 'getTurnChanges').length, 1, 'the intent started the read');
  const seen = [];
  function Card() {
    seen.push(useTurnChanges({ sessionId: 's-flight', checkpointId: 'cp0', boundary: 't0', enabled: true }).unread);
    return null;
  }
  const root = createRoot(document.querySelector('main'));
  await act(async () => root.render(React.createElement(Card)));
  assert.equal(seen[0], true, 'the answer has not landed yet');
  await act(async () => {
    release();
    await new Promise((resolve) => setTimeout(resolve, 0));
  });
  await act(async () => root.unmount());
  assert.equal(seen.at(-1), false, 'the mounted card took the prefetched answer');
  assert.equal(reads.filter((read) => read[0] === 'getTurnChanges').length, 1);
});

test('deleting a session forgets both settled and outstanding changes card reads', async (t) => {
  const { prefetchTurnChanges, releaseTurnChangesEpoch } = await import('./turn-changes-model.ts');
  const gate = Promise.withResolvers();
  const reads = install(turns(1));
  hold = gate.promise;
  t.after(() => {
    hold = null;
    delete window.mixdogDesktop;
    resetTurnChangesCache();
  });
  const card = ['s-deleted', 'cp0', 't0'];
  await act(async () => {
    prefetchTurnChanges(...card);
    releaseTurnChangesEpoch(card[0]);
    gate.resolve();
  });
  assert.equal(await firstCommit(...card), true, 'the late prefetch did not seed the new card');
  assert.equal(await firstCommit(...card), false, 'the new read is reused while the session lives');
  releaseTurnChangesEpoch(card[0]);
  assert.equal(await firstCommit(...card), true, 'the settled reply left with the session');
  assert.equal(reads.length, 3);
});

test('the intent also reads the island entry review once, caching it so the island mounts undecided no more', async (t) => {
  const reads = install(turns(3));
  t.after(() => {
    delete window.mixdogDesktop;
  });
  const scopeKey = 's-review:u2';
  assert.equal(leadReviewSnapshotKindCache.has(scopeKey), false);
  await prepareSessionOpen('s-review');
  await prepareSessionOpen('s-review');
  await new Promise((resolve) => setTimeout(resolve, 0));
  assert.equal(reads.filter((read) => read[0] === 'getTurnReviewDiff').length, 1);
  assert.equal(leadReviewSnapshotKindCache.has(scopeKey), true, 'the entry hold (use-turn-review-reads) is released');
});

test('the rows prepared are the rows the list mounts at its end: the viewport plus overscan, last row first', () => {
  const items = turns(60);
  const store = transcriptRowHeightStore();
  const rows = items
    .filter((item) => item.kind === 'assistant')
    .map((item) => ({ _tag: 'AssistantPart', key: item.id, turnKey: item.id, item }));
  const mounted = rowsMountedAtEnd('s-rows', rows);
  assert.equal(mounted[0], rows.at(-1));
  let covered = 0;
  let expected = 0;
  let overscan = 0;
  for (let index = rows.length - 1; index >= 0 && overscan < 10; index -= 1) {
    expected += 1;
    if (covered >= window.innerHeight) overscan += 1;
    else covered += store.estimate(rows[index], window.innerWidth, 'coding');
  }
  assert.equal(mounted.length, expected);
  assert.ok(mounted.length < rows.length, 'not the whole transcript');
});

test('the lane landing a moment after the read answers still gets its content prepared', async (t) => {
  resetTurnChangesCache();
  const reads = install(turns(2));
  const lateLane = window.mixdogDesktop.prefetchSession;
  window.mixdogDesktop.prefetchSession = async (sessionId) => {
    setTimeout(() => lateLane(sessionId), 5);
    return true;
  };
  t.after(() => {
    delete window.mixdogDesktop;
    resetTurnChangesCache();
  });
  assert.equal(await prepareSessionOpen('s-late'), true);
  assert.equal(defaultSessionLaneStore.get('s-late'), null, 'the read answered before the lane exists');
  await new Promise((resolve) => setTimeout(resolve, 30));
  assert.deepEqual(
    reads
      .filter((read) => read[0] === 'getTurnChanges')
      .map((read) => read[1])
      .sort(),
    ['cp0', 'cp1']
  );
});

// The lane wait: the read is acknowledged first, the lane delivered later.
function ackFirst(items) {
  defaultSessionLaneStore.clear();
  const reads = install(items);
  const calls = [];
  window.mixdogDesktop.prefetchSession = async (sessionId) => {
    calls.push(sessionId);
    return true;
  };
  const deliver = (sessionId, rows = items) =>
    defaultSessionLaneStore.apply({ sessionId, snapshot: { sessionId, items: rows } });
  let subscribed = 0;
  let released = 0;
  const subscribe = defaultSessionLaneStore.subscribe;
  defaultSessionLaneStore.subscribe = (sessionId, listener) => {
    subscribed += 1;
    const stop = subscribe.call(defaultSessionLaneStore, sessionId, listener);
    return () => {
      released += 1;
      stop();
    };
  };
  const waits = () => ({ subscribed, released, open: subscribed - released });
  const restore = () => {
    defaultSessionLaneStore.subscribe = subscribe;
    for (const id of ['w-1', 'w-2', 'w-3']) finalizeSessionOpen(currentOpenToken(id));
    delete window.mixdogDesktop;
    resetTurnChangesCache();
  };
  const cardReads = () => reads.filter((read) => read[0] === 'getTurnChanges').length;
  const tick = () => new Promise((resolve) => setTimeout(resolve, 10));
  return { calls, deliver, waits, restore, cardReads, tick };
}

test('repeated presses on one session share one lane wait, ended by the lane delivery', async (t) => {
  resetTurnChangesCache();
  const w = ackFirst(turns(2));
  t.after(w.restore);
  await Promise.all([prepareSessionOpen('w-1'), prepareSessionOpen('w-1'), prepareSessionOpen('w-1')]);
  await w.tick();
  assert.equal(w.calls.length, 1, 'one lane read');
  assert.deepEqual(w.waits(), { subscribed: 1, released: 0, open: 1 }, 'one wait, still open');
  assert.equal(w.cardReads(), 0, 'nothing to prepare before the lane exists');
  await prepareSessionOpen('w-1');
  await w.tick();
  assert.deepEqual(w.waits(), { subscribed: 1, released: 0, open: 1 }, 'a press during the wait joins it');
  w.deliver('w-1');
  await w.tick();
  assert.equal(w.waits().open, 0, 'the wait ended exactly on delivery');
  assert.equal(w.cardReads(), 2, 'the late lane still prepared its cards');
});

test('an empty completed lane ends the wait and prepares nothing', async (t) => {
  const w = ackFirst(turns(2));
  t.after(w.restore);
  await prepareSessionOpen('w-1');
  assert.equal(w.waits().open, 1);
  w.deliver('w-1', []);
  assert.equal(w.waits().open, 0);
  w.deliver('w-1');
  await w.tick();
  assert.equal(w.cardReads(), 0);
});

test('abandoning the intent, or starting another, ends the wait; the late lane prepares nothing', async (t) => {
  const w = ackFirst(turns(2));
  t.after(w.restore);
  await prepareSessionOpen('w-1');
  assert.equal(w.waits().open, 1);
  finalizeSessionOpen(currentOpenToken('w-2'));
  assert.equal(w.waits().open, 1, 'another session finalizing leaves this wait alone');
  finalizeSessionOpen(currentOpenToken('w-1'));
  assert.equal(w.waits().open, 0);
  w.deliver('w-1');
  await w.tick();
  assert.equal(w.cardReads(), 0, 'an abandoned intent prepares nothing');

  await prepareSessionOpen('w-2');
  assert.equal(w.waits().open, 1);
  await prepareSessionOpen('w-3');
  assert.equal(w.waits().open, 1, 'the newer intent replaced the older wait');
  assert.equal(w.waits().subscribed, 3);
  w.deliver('w-2');
  await w.tick();
  assert.equal(w.cardReads(), 0, 'the replaced intent prepares nothing');
});

test('a failed lane read ends the intent: no wait, and the next press reads again', async (t) => {
  const w = ackFirst(turns(2));
  t.after(w.restore);
  window.mixdogDesktop.prefetchSession = async (sessionId) => {
    w.calls.push(sessionId);
    return false;
  };
  assert.equal(await prepareSessionOpen('w-1'), false);
  await w.tick();
  assert.equal(w.waits().subscribed, 0, 'no wait for a lane that was refused');
  const reads = w.calls.length;
  await prepareSessionOpen('w-1');
  assert.ok(w.calls.length > reads, 'the intent was over: a new press reads again');
  w.deliver('w-1');
  await w.tick();
  assert.equal(w.cardReads(), 0);
});

test('a preparation that failed, or went out of date, is made again by the next intent', async (t) => {
  resetTurnChangesCache();
  const reads = install(turns(1));
  let failing = true;
  const answer = window.mixdogDesktop.invokeCapability;
  window.mixdogDesktop.invokeCapability = async (request) => {
    if (failing) {
      reads.push([request.capability, 'failed']);
      throw new Error('offline');
    }
    return answer(request);
  };
  t.after(() => {
    delete window.mixdogDesktop;
    resetTurnChangesCache();
  });
  const asked = (capability) => reads.filter((read) => read[0] === capability).length;
  await prepareSessionOpen('s-retry');
  await new Promise((resolve) => setTimeout(resolve, 10));
  assert.equal(asked('getTurnChanges'), 1);
  assert.equal(asked('getTurnReviewDiff'), 1);

  failing = false;
  await prepareSessionOpen('s-retry');
  await new Promise((resolve) => setTimeout(resolve, 10));
  assert.equal(asked('getTurnChanges'), 2, 'the failed card read was asked again');
  assert.equal(asked('getTurnReviewDiff'), 2, 'the failed entry review was asked again');
  assert.equal(await firstCommit('s-retry', 'cp0', 't0'), false, 'the retry reached the card');

  await prepareSessionOpen('s-retry');
  await new Promise((resolve) => setTimeout(resolve, 10));
  assert.equal(asked('getTurnChanges'), 2, 'answered and current: nothing is asked again');
  bumpTurnChangesEpoch('s-retry');
  await prepareSessionOpen('s-retry');
  await new Promise((resolve) => setTimeout(resolve, 10));
  assert.equal(asked('getTurnChanges'), 3, 'a newer epoch is prepared again');
});

test('a stale token cannot finalize a newer intent, not even one for the same session', async (t) => {
  const w = ackFirst(turns(2));
  t.after(w.restore);
  await prepareSessionOpen('w-1');
  const stale = currentOpenToken('w-1');
  assert.ok(stale > 0);
  finalizeSessionOpen(stale);
  assert.equal(w.waits().open, 0);
  await prepareSessionOpen('w-1');
  const fresh = currentOpenToken('w-1');
  assert.notEqual(fresh, stale);
  finalizeSessionOpen(stale);
  assert.equal(w.waits().open, 1, 'the old token left the new intent alone');
  finalizeSessionOpen(fresh);
  assert.equal(w.waits().open, 0);
});
