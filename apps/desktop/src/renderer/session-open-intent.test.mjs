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
const { confirmSessionOpen, prepareSessionOpen, finalizeSessionOpen, currentOpenToken } = await import(
  './session-open-intent.ts'
);
const { defaultSessionLaneStore } = await import('./session-lane-store.ts');
const { useVisibleSessions } = await import('./use-visible-sessions.ts');
const { resetTurnChangesCache } = await import('./turn-changes-model.ts');
globalThis.IS_REACT_ACT_ENVIRONMENT = true;

const turns = (count) =>
  Array.from({ length: count }, (_, n) => [
    { id: `u${n}`, kind: 'user', text: `ask ${n}`, checkpointId: `cp${n}` },
    { id: `a${n}`, kind: 'assistant', text: `- reply ${n}\n- more` },
    { id: `t${n}`, kind: 'turndone', checkpointId: `cp${n}` },
  ]).flat();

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
      return { value: { status: 'none', checkpointId: args[0].checkpointId, revision: 1, root: '', files: [] } };
    },
  };
  return reads;
}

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
