import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act, useLayoutEffect } from 'react';
import { installTestDom } from './test-support/test-dom.mjs';
import { useReturnHold } from './conversation-return-hold.ts';
import { remoteCatchUpChanged, setRemoteCatchUpSource } from './remote-catch-up.ts';
// The page's return from the background (a minimised window, a backgrounded phone app) shows the conversation one state:
// the lane it kept until the latest one is ready, never the steps between. Only the conversation's view waits: the lane
// store goes on publishing to everyone else while the page is hidden.

const user = { id: 'u1', kind: 'user', text: 'Question' };
const lane = (name, items = [user]) => ({ sessionId: 's', name, items });

/** A conversation's hold under test: its commits, the parses it asked for (each settled by hand) and its bound timers
 *  (fired by hand). */
function holdRig(t) {
  const { root, document, window } = installTestDom(t, { rootId: 'root' });
  let visibility = 'visible';
  Object.defineProperty(document, 'visibilityState', { configurable: true, get: () => visibility });
  const timers = new Map();
  let nextTimer = 0;
  window.setTimeout = (callback, ms) => {
    nextTimer += 1;
    timers.set(nextTimer, { callback, ms });
    return nextTimer;
  };
  window.clearTimeout = (handle) => timers.delete(handle);
  const parses = [];
  const parsesAhead = (next, shown) => {
    if (next?.name === shown?.name) return null;
    let settle = () => {};
    const promise = new Promise((resolve) => {
      settle = resolve;
    });
    parses.push({ next: next?.name, shown: shown?.name, settle: () => act(async () => settle()) });
    return promise;
  };
  const commits = [];
  function Probe({ sessionId, lane: given }) {
    const hold = useReturnHold(sessionId, given, parsesAhead);
    useLayoutEffect(() => {
      commits.push({ lane: hold.lane?.name ?? null, held: hold.held, restore: hold.restoreRevision });
    });
    return null;
  }
  return {
    commits,
    parses,
    timers,
    shows: () => commits.at(-1),
    render: (given, sessionId = 's') =>
      act(async () => root.render(React.createElement(Probe, { sessionId, lane: given }))),
    set: (next) =>
      act(async () => {
        visibility = next;
        document.dispatchEvent(new window.Event('visibilitychange'));
      }),
    fire: (handle) =>
      act(async () => {
        const timer = timers.get(handle);
        timers.delete(handle);
        timer.callback();
      }),
  };
}

test('a phone wake: visible first, the kept lane stays until the catch-up is published, then it is parsed and shown once', async (t) => {
  const p = holdRig(t);
  let holding = new Set();
  t.after(setRemoteCatchUpSource((id) => holding.has(id)));
  const feed = (ids) =>
    act(async () => {
      holding = new Set(ids);
      remoteCatchUpChanged();
    });
  await p.render(lane('kept'));
  await p.set('hidden');
  await feed(['s']);
  await p.set('visible');
  assert.deepEqual(p.shows(), { lane: 'kept', held: true, restore: 0 }, 'the wake is not confirmed: nothing newer yet');
  assert.equal(p.parses.length, 0);
  assert.equal(p.timers.size, 0, "the bound is the parse wait's, not the wake's");

  // The confirmed wake publishes what it held, then says the hold ended (remote-session-states.ts).
  await p.render(lane('caught-up'));
  assert.equal(p.shows().lane, 'kept');
  await feed([]);
  assert.deepEqual(
    p.parses.map(({ next, shown }) => [next, shown]),
    [['caught-up', 'kept']]
  );
  assert.equal(p.timers.size, 1, 'the parse wait is bounded');
  assert.equal(p.shows().lane, 'kept');
  const before = p.commits.length;
  await p.parses[0].settle();
  assert.deepEqual(
    p.commits.slice(before),
    [{ lane: 'caught-up', held: false, restore: 1 }],
    'kept → caught up in one commit'
  );
});

test('a return whose parse does not settle shows the latest lane at the bound', async (t) => {
  const p = holdRig(t);
  await p.render(lane('kept'));
  await p.set('hidden');
  await p.render(lane('away'));
  await p.set('visible');
  assert.equal(p.shows().lane, 'kept');
  const [handle] = p.timers.keys();
  const before = p.commits.length;
  await p.fire(handle);
  assert.deepEqual(p.commits.slice(before), [{ lane: 'away', held: false, restore: 1 }]);
  await p.parses[0].settle();
  assert.deepEqual(p.shows(), { lane: 'away', held: false, restore: 1 }, 'the late parse changes nothing');
});
