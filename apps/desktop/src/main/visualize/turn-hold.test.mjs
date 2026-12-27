// Visualize during an agent turn (turn-hold.ts): opens and file changes are
// kept from the panel until the turn ends; check / inspect / capture still
// answer mid-turn, off screen.
import assert from 'node:assert/strict';
import { mkdirSync, mkdtempSync, realpathSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import test, { mock } from 'node:test';

import {
  applyVisualizeEvent,
  resyncVisualizeStates,
  visualizeHeldCalls,
  visualizeHeldSince,
  visualizeStateFor,
} from '../../renderer/visualize-store.ts';
import { visualizeCardsShown } from '../../renderer/visualize-card-model.ts';
import { remoteVisualizeState } from '../../shared/visualize.ts';
import { createVisualizeService } from './service.ts';

const SESSION = 's1';

function setup(overrides = {}) {
  const cwd = realpathSync(mkdtempSync(join(tmpdir(), 'mixdog-turn-hold-')));
  mkdirSync(join(cwd, 'site'), { recursive: true });
  writeFileSync(join(cwd, 'site', 'a.html'), '<h1>a</h1>');
  writeFileSync(join(cwd, 'site', 'b.html'), '<h1>b</h1>');
  writeFileSync(join(cwd, 'chart.png'), 'png');
  const events = [];
  const hostEvents = [];
  const watched = new Map();
  const calls = { capture: 0, inspect: 0, offscreen: [], exportBytes: [] };
  let prepared = 0;
  const deps = {
    windowAvailable: () => true,
    browserAvailable: () => true,
    async preparePane(target) {
      prepared += 1;
      return `http://127.0.0.1:1/${'t'.repeat(32)}/${target.label}?${prepared}`;
    },
    publish: (event) => events.push(event),
    publishHost: (event) => hostEvents.push(event),
    watch(path, onChange) {
      watched.set(path, onChange);
      return () => watched.delete(path);
    },
    annotate: async () => [],
    async inspect() {
      calls.inspect += 1;
      return [];
    },
    async inspectOffscreen(pane, allowNetwork, options) {
      calls.offscreen.push({ pane: pane.label, allowNetwork, options });
      return {
        result: { elements: [], findings: [], outline: [], viewport: {}, page: {} },
        problems: ['error: boom (line 3)'],
      };
    },
    async capture() {
      calls.capture += 1;
      return Buffer.from('SCREEN');
    },
    async exportBytes(_sessionId, tab, format, pane, files) {
      calls.exportBytes.push({ tab: tab.id, format, pane, files });
      return Buffer.from('OFFSCREEN');
    },
    async onScreen() {
      return 'visible';
    },
    delay: async () => {},
    reloadDebounceMs: 5,
    ...overrides,
  };
  const service = createVisualizeService(deps);
  const run = (action, input) => service.execute({ sessionId: SESSION, cwd, action, input });
  const reveals = () => events.filter((event) => event.reveal);
  const shown = () => events.filter((event) => !event.held);
  return {
    cwd,
    events,
    hostEvents,
    watched,
    calls,
    service,
    run,
    reveals,
    shown,
    cleanup() {
      service.dispose();
      rmSync(cwd, { recursive: true, force: true });
    },
  };
}

test('several opens during a turn publish nothing visible; the turn end reveals the last tab once', async () => {
  const t = setup();
  try {
    await t.service.setTurnActive(SESSION, true);
    const first = await t.run('open', { targets: ['site/a.html'] });
    await t.run('open', { targets: ['site/b.html'], label: 'B draft' });
    await t.run('open', { targets: ['site/a.html'], label: 'A final' });
    await t.run('open', { content: { kind: 'svg', source: '<svg/>', title: 'Flow' } });
    await t.run('open', { targets: ['site/b.html'], label: 'B final' });
    assert.match(first.text, /as tab v1\b/);
    assert.match(first.text, /when this turn ends/);
    assert.equal(t.reveals().length, 0, 'no reveal while the turn runs');
    assert.equal(t.shown().length, 0, 'every mid-turn publish is held');
    assert.ok(t.events.every((event) => event.held === true));
    assert.ok(t.hostEvents.every((event) => event.held === true && !event.reveal));

    await t.service.setTurnActive(SESSION, false);
    const visible = t.shown();
    assert.equal(visible.length, 1, 'one publish at the turn end');
    assert.equal(visible[0].reveal, true);
    const state = visible[0].state;
    // De-duplicated per target, in open order, with the last label.
    assert.deepEqual(
      state.tabs.map((tab) => [tab.id, tab.label]),
      [
        ['v1', 'A final'],
        ['v3', 'Flow'],
        ['v2', 'B final'],
      ]
    );
    assert.equal(visible[0].tab, 'v2');
    assert.equal(state.active, 'v2');
    assert.equal(t.hostEvents.filter((event) => event.reveal).length, 1);
  } finally {
    t.cleanup();
  }
});

test('a failed turn-end step still publishes the final state, then reports the failure', async () => {
  const { createTurnHolds } = await import('./turn-hold.ts');
  const tab = { id: 'v1', url: undefined, targets: [] };
  const sessions = new Map([[SESSION, { tabs: [tab], active: null, counter: 1, history: [] }]]);
  const published = [];
  const holds = new Map();
  const turns = createTurnHolds({
    holds,
    sessions,
    publish: (sessionId, reveal) => published.push([sessionId, reveal]),
    views: {
      stateOf: (sessionId) => ({ sessionId, tabs: [], active: null }),
      hostStateOf: (sessionId) => ({ sessionId, tabs: [], active: null }),
    },
    tabs: { closeVerify() {} },
    reloads: { reload: async () => {} },
    thumbnails: {
      async takeAtTurnEnd() {
        throw new Error('thumbnail failed');
      },
    },
    versions: null,
  });
  const warn = console.warn;
  const warned = [];
  console.warn = (...args) => warned.push(args.join(' '));
  try {
    await turns.setTurnActive(SESSION, true);
    holds.get(SESSION).reveal.push('v1');
    await turns.setTurnActive(SESSION, false);
  } finally {
    console.warn = warn;
  }
  assert.deepEqual(published, [[SESSION, 'v1']], 'the turn end reveals its tab (and its cards) anyway');
  assert.equal(sessions.get(SESSION).active, 'v1');
  assert.equal(holds.has(SESSION), false);
  assert.ok(
    warned.some((line) => line.includes('thumbnail failed')),
    'the failure is still reported'
  );
});

test('an open followed by a pending question is shown before the answer; work after the answer is held again', async () => {
  const published = [];
  const t = setup({ publish: (event) => published.push(structuredClone(event)) });
  mock.timers.enable({ apis: ['Date'], now: 1_000 });
  resyncVisualizeStates([]);
  try {
    const ids = (state) => state.tabs.map((tab) => tab.id);
    const turnStart = Date.now();
    await t.service.observeTurnEdge({ id: SESSION, leadWorking: true });
    mock.timers.tick(50);
    const openAAt = Date.now();
    await t.service.execute({
      sessionId: SESSION,
      cwd: t.cwd,
      callId: 'call-a',
      action: 'open',
      input: { targets: ['site/a.html'], label: 'Option A' },
    });
    mock.timers.tick(50);
    const openBAt = Date.now();
    await t.service.execute({
      sessionId: SESSION,
      cwd: t.cwd,
      callId: 'call-b',
      action: 'open',
      input: { targets: ['site/b.html'], label: 'Option B' },
    });
    const cards = [
      { id: 'c1', callId: 'call-a', pending: false, targets: ['site/a.html'], label: 'Option A', tabId: 'v1', at: openAAt },
      { id: 'c2', callId: 'call-b', pending: false, targets: ['site/b.html'], label: 'Option B', tabId: 'v2', at: openBAt },
    ];
    for (const event of published.splice(0)) applyVisualizeEvent(event);

    // Still working: nothing shown in window, snapshots, paired phone, or chat cards.
    assert.deepEqual(ids(visualizeStateFor(SESSION)), []);
    assert.equal(visualizeHeldSince(SESSION), turnStart);
    assert.deepEqual(
      visualizeCardsShown(cards, visualizeHeldSince(SESSION), visualizeHeldCalls(SESSION)),
      [],
      'held open cards wait while the agent is still working'
    );
    assert.deepEqual(
      t.service.snapshot().map((s) => [s.held, ids(s)]),
      [[true, []]]
    );
    assert.deepEqual(
      t.service.hostSnapshot().map((s) => [s.held, ids(s)]),
      [[true, []]]
    );

    // Pending ask_user question in the same turn: tabs and cards release before the user answers.
    mock.timers.tick(50);
    await t.service.observeTurnEdge({
      id: SESSION,
      leadWorking: true,
      awaitingApproval: true,
      awaitingQuestion: true,
    });
    const waitEvent = published.at(-1);
    assert.equal(waitEvent.held, undefined);
    assert.equal(waitEvent.reveal, true);
    assert.equal(waitEvent.tab, 'v2');
    for (const event of published.splice(0)) applyVisualizeEvent(event);

    assert.deepEqual(ids(visualizeStateFor(SESSION)), ['v1', 'v2']);
    assert.equal(visualizeStateFor(SESSION).active, 'v2');
    assert.equal(visualizeHeldSince(SESSION), null);
    assert.equal(visualizeHeldCalls(SESSION), null);
    assert.deepEqual(
      visualizeCardsShown(cards, visualizeHeldSince(SESSION), visualizeHeldCalls(SESSION)).map((c) => c.id),
      ['c1', 'c2'],
      'chat cards follow the same release before the answer'
    );
    for (const snapshot of [t.service.snapshot(), t.service.hostSnapshot()]) {
      assert.deepEqual([snapshot[0].held, snapshot[0].heldSince, snapshot[0].active, ids(snapshot[0])], [
        undefined,
        undefined,
        'v2',
        ['v1', 'v2'],
      ]);
    }
    const phone = remoteVisualizeState(structuredClone(t.service.hostSnapshot())[0]);
    assert.deepEqual([phone.held, phone.active, ids(phone)], [undefined, 'v2', ['v1', 'v2']]);
    const hostWait = t.hostEvents.at(-1);
    assert.deepEqual([hostWait.held, hostWait.reveal, hostWait.tab, ids(hostWait.state)], [
      undefined,
      true,
      'v2',
      ['v1', 'v2'],
    ]);

    // User answers the question: the turn resumes and further opens/edits are held again.
    mock.timers.tick(50);
    const resumeStart = Date.now();
    await t.service.observeTurnEdge({ id: SESSION, leadWorking: true });
    mock.timers.tick(50);
    const openCAt = Date.now();
    await t.service.execute({
      sessionId: SESSION,
      cwd: t.cwd,
      callId: 'call-c',
      action: 'open',
      input: { targets: ['chart.png'], label: 'Final Chart' },
    });
    const pageA = join(t.cwd, 'site', 'a.html');
    const revABefore = visualizeStateFor(SESSION).tabs.find((tab) => tab.id === 'v1').revision;
    writeFileSync(pageA, '<h1>A revised</h1>');
    t.watched.get(pageA)();
    cards.push({
      id: 'c3',
      callId: 'call-c',
      pending: false,
      targets: ['chart.png'],
      label: 'Final Chart',
      tabId: 'v3',
      at: openCAt,
    });
    for (const event of published.splice(0)) applyVisualizeEvent(event);

    assert.deepEqual(ids(visualizeStateFor(SESSION)), ['v1', 'v2'], 'post-answer open stays held');
    assert.equal(
      visualizeStateFor(SESSION).tabs.find((tab) => tab.id === 'v1').revision,
      revABefore,
      'post-answer file edit does not reload mid-work'
    );
    assert.equal(visualizeHeldSince(SESSION), resumeStart);
    assert.deepEqual([...(visualizeHeldCalls(SESSION) ?? [])], ['call-c']);
    assert.deepEqual(
      visualizeCardsShown(cards, visualizeHeldSince(SESSION), visualizeHeldCalls(SESSION)).map((c) => c.id),
      ['c1', 'c2'],
      'pre-wait cards stay shown while post-answer card waits'
    );
    for (const snapshot of [t.service.snapshot(), t.service.hostSnapshot()]) {
      assert.deepEqual([snapshot[0].held, snapshot[0].heldSince, ids(snapshot[0])], [true, resumeStart, ['v1', 'v2']]);
    }

    // Turn ends: post-answer open and file edit are released.
    mock.timers.tick(50);
    await t.service.observeTurnEdge({ id: SESSION, leadWorking: false });
    for (const event of published.splice(0)) applyVisualizeEvent(event);
    assert.deepEqual(ids(visualizeStateFor(SESSION)), ['v1', 'v2', 'v3']);
    assert.equal(visualizeStateFor(SESSION).active, 'v3');
    assert.ok(visualizeStateFor(SESSION).tabs.find((tab) => tab.id === 'v1').revision > revABefore);
    assert.equal(visualizeHeldSince(SESSION), null);
    assert.deepEqual(
      visualizeCardsShown(cards, visualizeHeldSince(SESSION), visualizeHeldCalls(SESSION)).map((c) => c.id),
      ['c1', 'c2', 'c3']
    );
  } finally {
    resyncVisualizeStates([]);
    mock.timers.reset();
    t.cleanup();
  }
});
