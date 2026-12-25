import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act, useLayoutEffect } from 'react';
import { installTestDom } from './test-support/test-dom.mjs';
import { createSessionLaneStore } from './session-lane-store.ts';
import { useReturnHold } from './conversation-return-hold.ts';
import { remoteCatchUpChanged, setRemoteCatchUpSource } from './remote-catch-up.ts';
import { restoreParsesAhead } from './restore-parse-ahead.ts';
import { canSyncParseMarkdown, readCachedStreamingMarkdownAst } from './markdown-worker-client.ts';
import { MarkdownResponse } from './MarkdownResponse.tsx';

// The page's return from the background (a minimised window, a backgrounded phone app) shows the conversation one state:
// the lane it kept until the latest one is ready, never the steps between. Only the conversation's view waits: the lane
// store goes on publishing to everyone else while the page is hidden.

const user = { id: 'u1', kind: 'user', text: 'Question' };
const reply = (text, streaming = false) => ({ id: 'a1', kind: 'assistant', text, ...(streaming ? { streaming } : {}) });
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

test('a return keeps the lane shown before the page was hidden until the latest lane is parsed, then shows it in one commit', async (t) => {
  const p = holdRig(t);
  await p.render(lane('kept'));
  await p.set('hidden');
  await p.render(lane('away'));
  assert.deepEqual(p.shows(), { lane: 'kept', held: true, restore: 0 }, 'what arrives while hidden is not shown');
  assert.equal(p.parses.length, 0, 'nothing is parsed for the view while the page is hidden');

  await p.set('visible');
  assert.deepEqual(
    p.parses.map(({ next, shown }) => [next, shown]),
    [['away', 'kept']]
  );
  assert.deepEqual(p.shows(), { lane: 'kept', held: true, restore: 0 }, 'the kept lane stays while the parse runs');
  assert.equal(p.timers.size, 1, 'the wait is bounded');

  await p.render(lane('newer'));
  assert.deepEqual(p.shows().lane, 'kept', 'a newer lane only replaces what is waited for');
  assert.deepEqual(p.parses.at(-1).next, 'newer');
  await p.parses[0].settle();
  assert.deepEqual(p.shows().lane, 'kept', 'the parse of a replaced lane releases nothing');

  const before = p.commits.length;
  await p.parses.at(-1).settle();
  assert.deepEqual(
    p.commits.slice(before),
    [{ lane: 'newer', held: false, restore: 1 }],
    'kept → latest in one commit'
  );
  assert.equal(p.timers.size, 0, 'the bound is cleared with the hold');

  await p.render(lane('live'));
  assert.deepEqual(p.shows(), { lane: 'live', held: false, restore: 1 }, 'later lanes show at once');
});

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

test('the first state of the PC over what the phone stored takes its place in one commit, and once', async (t) => {
  const p = holdRig(t);
  const stored = { ...lane('stored'), transcriptPreview: true, transcriptStored: true };
  await p.render(stored);
  await p.render(lane('live'));
  assert.deepEqual(p.shows(), { lane: 'stored', held: true, restore: 0 }, 'the stored rows stay while the parse runs');
  assert.equal(p.timers.size, 1, 'the wait is bounded');
  const before = p.commits.length;
  await p.parses.at(-1).settle();
  assert.deepEqual(p.commits.slice(before), [{ lane: 'live', held: false, restore: 1 }], 'stored → live in one commit');
  await p.render(lane('later'));
  assert.deepEqual(p.shows(), { lane: 'later', held: false, restore: 1 });
  assert.equal(p.parses.length, 1);

  await p.render({ ...stored, name: 'other stored' }, 'other-session');
  await p.render(null, 'other-session');
  assert.deepEqual(p.shows(), { lane: null, held: false, restore: 1 }, 'one deleted meanwhile is not kept');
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

test('hiding again during the wait cancels it; the next return starts over', async (t) => {
  const p = holdRig(t);
  await p.render(lane('kept'));
  await p.set('hidden');
  await p.render(lane('away'));
  await p.set('visible');
  await p.set('hidden');
  assert.equal(p.timers.size, 0, 'the bound is cancelled');
  await p.parses[0].settle();
  assert.deepEqual(
    p.shows(),
    { lane: 'kept', held: true, restore: 0 },
    'a parse ending while hidden again shows nothing'
  );

  await p.render(lane('later'));
  await p.set('visible');
  assert.deepEqual(
    p.parses.map(({ next, shown }) => [next, shown]),
    [
      ['away', 'kept'],
      ['later', 'kept'],
    ],
    'the return parses anew against the lane kept'
  );
  assert.equal(p.timers.size, 1, 'with a bound of its own');
  await p.parses[1].settle();
  assert.deepEqual(p.shows(), { lane: 'later', held: false, restore: 1 });
});

test('a return with nothing new shows no restore; a hold is only for the session it kept', async (t) => {
  const p = holdRig(t);
  const kept = lane('kept');
  await p.render(kept);
  await p.set('hidden');
  await p.set('visible');
  assert.deepEqual(p.shows(), { lane: 'kept', held: false, restore: 0 });
  assert.equal(p.timers.size, 0);

  await p.set('hidden');
  await p.render({ ...kept, name: 'its agents ended', agentWorkers: [] });
  await p.set('visible');
  assert.equal(p.parses.length, 0);
  assert.deepEqual(
    p.shows(),
    { lane: 'its agents ended', held: false, restore: 0 },
    'nor does what the rows are not drawn from'
  );
  const tail = (text) => ({
    ...kept,
    name: text,
    streamingTail: { id: 'a1', kind: 'assistant', text, streaming: true },
  });
  await p.render(tail('Wo'));
  await p.set('hidden');
  await p.render(tail('Working'));
  await p.set('visible');
  await p.parses.at(-1).settle();
  assert.deepEqual(
    p.shows(),
    { lane: 'Working', held: false, restore: 1 },
    'words a running reply gained meanwhile are a restore'
  );

  await p.set('hidden');
  await p.render(lane('other'), 'other-session');
  assert.deepEqual(p.shows(), { lane: 'other', held: false, restore: 1 }, 'another session shows its own lane');
  await p.render(lane('back'), 's');
  assert.deepEqual(p.shows(), { lane: 'back', held: false, restore: 1 }, 'the dropped hold does not come back');
});

test('a store subscriber receives every frame while the page is hidden', (t) => {
  const { document, restore } = installTestDom(null);
  let visibility = 'visible';
  Object.defineProperty(document, 'visibilityState', { configurable: true, get: () => visibility });
  const store = createSessionLaneStore();
  let push = () => {};
  const stop = store.start((listener) => {
    push = listener;
    return () => {};
  });
  const seen = [];
  const unsubscribe = store.subscribe('s', () => seen.push(store.get('s')));
  t.after(() => {
    unsubscribe();
    stop();
    store.clear();
    restore();
  });
  const send = (snapshot) => push({ sessionId: 's', snapshot: { sessionId: 's', ...snapshot }, frameSource: 'live' });
  send({ items: [user], busy: true });
  seen.length = 0;

  visibility = 'hidden';
  document.dispatchEvent(new document.defaultView.Event('visibilitychange'));
  send({ items: [user, reply('Done.')], busy: true, toolApproval: { id: 'ap1' } });
  assert.equal(seen.at(-1)?.toolApproval?.id, 'ap1', 'an approval reaches its subscribers while hidden');
  send({ items: [user, reply('Done.')], busy: false });
  assert.equal(seen.at(-1)?.busy, false, 'a completion reaches its subscribers while hidden');
  assert.equal(store.get('s')?.busy, false);
});

const longReply = (title, extra = '') =>
  `## ${title}\n\n${Array.from({ length: 80 }, (_, index) => `Paragraph ${index}: ${'alpha '.repeat(8)}`).join('\n\n')}${extra}`;

test('parse-ahead parses only the settled replies the shown frame does not hold', async () => {
  const shownText = longReply('Shown');
  const newText = longReply('New');
  const live = longReply('Streaming');
  const ready = restoreParsesAhead(
    { items: [user, reply(shownText), { ...reply(newText), id: 'a2' }, { ...reply(live, true), id: 'a3' }] },
    { items: [user, reply(shownText)] }
  );
  assert.ok(ready, 'a new settled reply waits for its parse');
  await ready;
  assert.ok(readCachedStreamingMarkdownAst(newText), 'the new reply is parsed into the cache its row reads');
  assert.equal(readCachedStreamingMarkdownAst(shownText), null, 'the shown reply is not parsed again');
  assert.equal(readCachedStreamingMarkdownAst(live), null, 'a streaming reply is not waited for');
  assert.equal(
    restoreParsesAhead({ items: [{ ...reply(newText), id: 'a2' }] }, null),
    null,
    'a cached reply waits for nothing'
  );
});

test('a math reply the page cannot parse in a commit paints whole once its parse-ahead ends', async (t) => {
  const text = longReply('Math', '\n\n$$\\frac{a}{b}$$\n\nEnd with $x^2$.');
  assert.equal(canSyncParseMarkdown(text), false, 'the page cannot parse it in the commit');
  await restoreParsesAhead({ items: [reply(text)] }, { items: [] });
  const { root, document } = installTestDom(t, { rootId: 'root' });
  await act(async () => root.render(React.createElement(MarkdownResponse, { text, streaming: false })));
  assert.equal(document.querySelector('[data-transcript-pending]'), null, 'nothing of the reply waits for a parse');
  assert.equal(document.querySelector('h2')?.textContent, 'Math');
});
