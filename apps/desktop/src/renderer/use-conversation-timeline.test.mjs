import test from 'node:test';
import assert from 'node:assert/strict';
import React, { act } from 'react';
import { installTestDom } from './test-support/test-dom.mjs';
import { TRANSCRIPT_ENTRY_REPORT_MS, useConversationTimeline } from './use-conversation-timeline';
import { TRANSCRIPT_READ_TIMEOUT_MS } from '../shared/transcript-read-policy';
import { PaneHandOverContext } from './session-rail-layout.ts';
import { EntryOnScreenContext } from './use-session-entry-trace.ts';
import { NOTIFICATION_JUMP_LATEST_EVENT } from './use-push-notification-navigation';
import { forgetTranscriptVirtualSnapshot, rememberTranscriptVirtualMeasurements } from './transcript-virtual-cache';
import { PaneKeyContext } from './pane-key-context';
import {
  openReaderPlace,
  readerPlace,
  useFlowReaderPlace,
  useSessionEntry,
  voidReaderPlace,
} from './transcript-list-reader-place';
import { transcriptTurnKeys } from './renderer-logic.mjs';
import { turnPromptText } from './transcript-rows';
import { useConversationRowRenderer } from './use-conversation-row-renderer';
import { useConversationTranscriptSource } from './use-conversation-transcript-source';
import { registerTranscriptScrollGeometry } from './use-transcript-follow';
import { paintsNothing } from './transcript-list-row-nodes';
import { saveReplyStyle } from './reply-style-store';
import { forgetChosenWork } from './working-line';
import { setHistoryPositions } from '../../../../packages/protocol-client/src/rows.ts';
import {
  desktopSessionState,
  sessionReducer,
  WINDOW_VIEW_MAX_ROWS,
  windowWant,
} from '../../../../packages/protocol-client/src/index.ts';

const ITEMS = [
  { id: 'u1', kind: 'user', text: 'hello' },
  { id: 'a1', kind: 'assistant', text: 'hi' },
];

/** `submit`: the rows are also rendered, as Conversation.tsx renders them, and a row's retry submits through it.
 *  `scrollHeight`: the extent of the content in the viewport, which is 100 px tall. */
function mount(
  t,
  {
    showTimeline = true,
    items = ITEMS,
    pane = '',
    live = items,
    snapshot = {},
    submit,
    source = {},
    scrollHeight = 100,
  } = {}
) {
  let now = 0;
  let frameId = 0;
  const frames = new Map();
  const { root, document } = installTestDom(t, {
    html: '<!doctype html><div id="root"></div><section id="scope"><span hidden data-entry-pending></span><div id="viewport"><div id="content" style="height:100px"><div class="transcript-virtual-row" data-index="0" style="top:0px"></div></div></div></section>',
    rootId: 'root',
    globals: {
      requestAnimationFrame(callback) {
        frames.set(++frameId, callback);
        return frameId;
      },
      cancelAnimationFrame(id) {
        frames.delete(id);
      },
    },
  });
  t.mock.method(performance, 'now', () => now);
  // What a case's lists left of their sessions is the renderer's, not the next case's.
  t.after(() => ['session-a', 'session-b'].forEach(forgetTranscriptVirtualSnapshot));
  const viewport = { current: document.getElementById('viewport') };
  Object.defineProperties(viewport.current, {
    clientHeight: { value: 100 },
    scrollHeight: { value: scrollHeight },
  });
  const view = {
    viewport,
    content: { current: document.getElementById('content') },
    conversation: { current: document.getElementById('scope') },
    scrollToEndRef: { current: () => {} },
    follow: {
      following: true,
      hasScrollGesture: () => false,
      resume() {
        calls.resumed += 1;
      },
      arm() {
        calls.armed += 1;
      },
      pause() {
        calls.paused += 1;
      },
    },
  };
  const calls = { revealed: [], stalled: [], hidden: [], resumed: 0, armed: 0, paused: 0, anchored: [] };
  const identity = { current: 'entry' };
  const props = {
    view,
    source: {
      transcriptIdentity: identity,
      settledItems: items,
      liveSettledItems: live,
      settledRowItems: items,
      activeStreamingTail: null,
      showTranscriptTimeline: showTimeline,
      requestEarlierTranscript() {},
      resetTranscriptToLive() {},
      ...source,
    },
    sessionKey: 'session-a',
    draftMode: false,
    snapshot,
    pendingItems: [],
    optimisticActivityStartedAt: 0,
    onEntryRevealed: (key) => calls.revealed.push(key),
    onEntryStalled: (key) => calls.stalled.push(key),
    onTranscriptHiddenChange: (hidden) => calls.hidden.push(hidden),
  };
  // In the order Conversation.tsx calls them: the entry, then the timeline.
  function Timeline() {
    useSessionEntry(props.sessionKey);
    calls.timeline = useConversationTimeline(props);
    calls.anchored.push(calls.timeline.shouldAnchorTranscriptBottom);
    return submit ? React.createElement(Rows, { timeline: calls.timeline }) : null;
  }
  function Rows({ timeline }) {
    const { renderTranscriptRow } = useConversationRowRenderer({
      snapshot: props.snapshot,
      disclosureScope: props.sessionKey,
      readOnly: false,
      transitioning: false,
      onOpenSettings() {},
      ...timeline.rowItems,
      optimisticActivityStartedAt: 0,
      submit,
      questionCard: null,
    });
    const rows = timeline.transcriptRows;
    return rows.map((row, index) =>
      React.createElement('div', { key: row.key }, renderTranscriptRow(row, index, rows))
    );
  }
  const Harness = ({ handOver = null, shown = true }) =>
    React.createElement(
      EntryOnScreenContext.Provider,
      { value: shown },
      React.createElement(
        PaneHandOverContext.Provider,
        { value: handOver },
        React.createElement(PaneKeyContext.Provider, { value: pane }, React.createElement(Timeline))
      )
    );
  act(() => root.render(React.createElement(Harness)));
  const tick = (time) => {
    now = time;
    act(() => {
      const scheduled = [...frames.values()];
      frames.clear();
      scheduled.forEach((callback) => {
        callback(time);
      });
    });
  };
  return {
    calls,
    tick,
    window: document.defaultView,
    hidden: () => calls.hidden.at(-1),
    ready: () => document.querySelector('[data-entry-pending]').remove(),
    leave: () => act(() => root.render(React.createElement(Harness, { handOver: 'outgoing' }))),
    show: (shown) => act(() => root.render(React.createElement(Harness, { shown }))),
    visit: (key) => {
      identity.current = key;
      act(() => root.render(React.createElement(Harness)));
    },
  };
}

test('a disabled reveal (timeline unavailable) is not an entry and hides nothing', (t) => {
  const entry = mount(t, { showTimeline: false });
  entry.tick(16);
  entry.tick(32);
  assert.deepEqual(entry.calls.revealed, []);
  assert.equal(entry.hidden(), false);
});

test('no rows and no read out is entered as empty in its first commit, hiding nothing', (t) => {
  const entry = mount(t, { items: [] });
  assert.deepEqual(entry.calls.revealed, ['session-a']);
  assert.equal(entry.hidden(), false);
});

test('no rows while a read of older rows is out is not entered until the read ends', (t) => {
  t.mock.timers.enable({ apis: ['setTimeout'] });
  const entry = mount(t, { items: [], source: { transcriptOlderReading: true } });
  const records = [];
  entry.window.mixdogDesktop = { rendererDiagnostic: (record) => records.push(record) };
  entry.tick(16);
  act(() => t.mock.timers.tick(TRANSCRIPT_ENTRY_REPORT_MS));
  assert.deepEqual(entry.calls.revealed, []);
  assert.deepEqual(
    records.map(({ stage, itemCount, waits }) => [stage, itemCount, waits]),
    [['entry-waiting', 0, ['read-older']]]
  );
});

test('leaving during the handover cancels the old wait diagnostic even before the pane is parked', (t) => {
  t.mock.timers.enable({ apis: ['setTimeout'] });
  const entry = mount(t, { items: [], live: ITEMS, source: { transcriptAroundReading: true } });
  const records = [];
  entry.window.mixdogDesktop = { rendererDiagnostic: (record) => records.push(record) };
  act(() => t.mock.timers.tick(TRANSCRIPT_ENTRY_REPORT_MS - 1));
  entry.leave();
  act(() => t.mock.timers.tick(1));
  assert.deepEqual(records, []);
});

test('populated rows report hidden until revealed, and are recorded only then', (t) => {
  const entry = mount(t);
  entry.ready();
  assert.equal(entry.hidden(), true, 'hidden while the reveal settles');
  assert.deepEqual(entry.calls.revealed, []);
  entry.tick(16);
  entry.tick(32);
  assert.equal(entry.hidden(), false);
  assert.deepEqual(entry.calls.revealed, ['session-a']);
});

// A place whose record is not held waits on the read around it: the timeline's own inputs stand for that read.
test('a visit whose place is read around writes what it waits on at its deadline, once', (t) => {
  t.mock.timers.enable({ apis: ['setTimeout'] });
  const records = [];
  const entry = mount(t, {
    items: [],
    live: ITEMS,
    pane: 'pane-1',
    source: { transcriptAroundReading: true },
  });
  t.after(() => voidReaderPlace('pane-1', 'session-a'));
  entry.window.mixdogDesktop = { rendererDiagnostic: (record) => records.push(record) };
  act(() => openReaderPlace('pane-1', 'session-a', { position: 'p:r40', top: 0 }));
  act(() => t.mock.timers.tick(TRANSCRIPT_ENTRY_REPORT_MS - 1));
  assert.deepEqual(records, [], 'nothing before the deadline');
  act(() => t.mock.timers.tick(1));
  assert.equal(records.length, 1, 'one line at the deadline');
  assert.equal(records[0].stage, 'entry-waiting');
  assert.equal(records[0].sessionId, 'session-a');
  assert.equal(records[0].itemCount, 2, 'the records in hand are counted');
  assert.deepEqual(records[0].waits, ['reader-place', 'read-around']);
  act(() => t.mock.timers.tick(TRANSCRIPT_ENTRY_REPORT_MS * 2));
  assert.equal(records.length, 1, 'and no second');
  entry.show(false);
  entry.show(true);
  act(() => t.mock.timers.tick(TRANSCRIPT_ENTRY_REPORT_MS));
  assert.equal(records.length, 2, 'showing the same carousel pane again starts a new wait');
  assert.deepEqual(entry.calls.revealed, [], 'nothing is entered by it');
});

// A tail of only waits draws no row and projects no item: the window's held records are what is in hand.
test('a visit whose tail holds only records that draw no row, its page above out, writes what it waits on with them counted', (t) => {
  t.mock.timers.enable({ apis: ['setTimeout'] });
  const records = [];
  const entry = mount(t, {
    items: [],
    snapshot: { transcriptHeldRecords: 48 },
    source: { transcriptOlderReading: true },
  });
  entry.window.mixdogDesktop = { rendererDiagnostic: (record) => records.push(record) };
  act(() => t.mock.timers.tick(TRANSCRIPT_ENTRY_REPORT_MS));
  assert.equal(records.length, 1, 'one line at the deadline');
  assert.equal(records[0].itemCount, 48, 'the held records are counted');
  assert.ok(records[0].waits.includes('read-older'), `it names the page above (${records[0].waits})`);
  assert.deepEqual(entry.calls.revealed, [], 'nothing is entered by it');
});

// The reader is never put where the entry puts it (its end pin does not land): nothing the timeline holds ends that wait.
test("an entry no read can end reports its failure once, at a read's bound, and shows nothing by it", (t) => {
  t.mock.timers.enable({ apis: ['setTimeout'] });
  const entry = mount(t, { scrollHeight: 400 });
  entry.ready();
  entry.tick(16);
  act(() => t.mock.timers.tick(TRANSCRIPT_READ_TIMEOUT_MS - 1));
  assert.deepEqual(entry.calls.stalled, [], 'nothing before the bound');
  act(() => t.mock.timers.tick(1));
  assert.deepEqual(entry.calls.stalled, ['session-a'], 'the failure at the bound');
  act(() => t.mock.timers.tick(TRANSCRIPT_READ_TIMEOUT_MS * 2));
  assert.deepEqual(entry.calls.stalled, ['session-a'], 'once');
  assert.deepEqual(entry.calls.revealed, [], 'and the entry is not shown by it');
  assert.equal(entry.hidden(), true);
});

test('an entry waiting on a read of older rows is not failed while the read is out: the read has its own bound', (t) => {
  t.mock.timers.enable({ apis: ['setTimeout'] });
  const entry = mount(t, { scrollHeight: 400, source: { transcriptOlderReading: true } });
  entry.ready();
  entry.tick(16);
  act(() => t.mock.timers.tick(TRANSCRIPT_READ_TIMEOUT_MS * 3));
  assert.deepEqual(entry.calls.stalled, []);
});

test('a revisit hides the transcript again and reports it until it reveals', (t) => {
  const entry = mount(t);
  entry.ready();
  entry.tick(16);
  entry.tick(32);
  assert.equal(entry.hidden(), false);
  entry.visit('revisit');
  assert.equal(entry.hidden(), true);
  entry.tick(48);
  entry.tick(64);
  assert.equal(entry.hidden(), false);
});

test('a warm revisit reports hidden only until its first frame, with its dock segments still undecided', async (t) => {
  const entry = mount(t);
  entry.ready();
  entry.tick(16);
  entry.tick(32);
  entry.visit('other');
  entry.tick(48);
  entry.tick(64);
  assert.equal(entry.hidden(), false);
  // The session left with its measured rows (TranscriptList's hand-over).
  rememberTranscriptVirtualMeasurements('session-a', [{ index: 0, key: 'u1', start: 0, size: 60, end: 60, lane: 0 }]);
  const segment = entry.window.document.createElement('span');
  segment.setAttribute('data-entry-pending', '');
  entry.window.document.getElementById('scope').append(segment);
  entry.visit('entry');
  assert.equal(entry.hidden(), true, 'hidden in the switch commit');
  await Promise.resolve();
  entry.tick(80);
  assert.equal(entry.hidden(), false, 'released in the first frame, inside the cover grace');
});

test('entering a session follows its end: the place its reader left in the pane is let go, not put back', (t) => {
  // What a list of the session tells as it leaves with its reader off the end: a place for the next list to put back.
  openReaderPlace('pane-1', 'session-a', { position: 'p:r10', top: -40 });
  const entry = mount(t, { pane: 'pane-1' });
  assert.equal(entry.calls.anchored[0], true, 'the entry commit anchors the list to the end');
  assert.ok(entry.calls.armed > 0, 'the entry arms follow');
  assert.equal(entry.calls.paused, 0, 'and never lets go of it');
  assert.equal(readerPlace('pane-1', 'session-a'), null, 'the old place is gone');
});

test('a history window and the live rows are each read with their own turn keys', (t) => {
  const history = [
    { id: 'u0', kind: 'user', text: 'an older prompt' },
    { id: 'a0', kind: 'assistant', text: 'an older reply' },
  ];
  // The state's keys are the live rows', here as many as the window's rows.
  const entry = mount(t, { items: history, live: ITEMS, snapshot: { transcriptTurnKeys: transcriptTurnKeys(ITEMS) } });
  const { settledTurnKeys, liveTurnKeys } = entry.calls.timeline;
  assert.deepEqual(settledTurnKeys, transcriptTurnKeys(history));
  assert.deepEqual(liveTurnKeys, transcriptTurnKeys(ITEMS));
  assert.equal(turnPromptText(history, settledTurnKeys, settledTurnKeys[0]), 'an older prompt');
  assert.equal(turnPromptText(ITEMS, liveTurnKeys, liveTurnKeys.at(-1)), 'hello');
});

test('a call after a question the reader is taken to has the line it stands behind opened, not that of the calls before', async (t) => {
  const call = (id, name = 'read', args = { file_path: `${id}.ts` }) => ({
    kind: 'tool',
    id,
    name,
    args,
    result: 'ok',
  });
  const items = [
    ITEMS[0],
    call('before'),
    call('asks', 'ask_user', { question: 'Which?', options: ['A', 'B'] }),
    call('after'),
    ITEMS[1],
    { kind: 'turndone', id: 'd1', status: 'completed', elapsedMs: 1_000 },
  ].map((item) => setHistoryPositions({ ...item }, item.id, item.id));
  const entry = mount(t, { items, pane: 'pane-1' });
  entry.window.mixdogDesktop = { writeReplyStyle: async (style) => style };
  await act(() => saveReplyStyle('concise'));
  const lines = () =>
    entry.calls.timeline.transcriptRows.filter((row) => row._tag === 'TurnWork').map((row) => row.open);
  try {
    assert.deepEqual(lines(), [false, false], 'a line on either side of the question');
    act(() => openReaderPlace('pane-1', 'session-a', { position: 'after', top: 'center' }));
    assert.deepEqual(lines(), [false, true]);
  } finally {
    act(() => voidReaderPlace('pane-1', 'session-a'));
    act(() => forgetChosenWork('session-a'));
    await act(() => saveReplyStyle('full'));
  }
});

test('an error only a history window holds offers Retry, which resubmits its own prompt', (t) => {
  const history = [
    { id: 'u0', kind: 'user', text: 'an older prompt' },
    { id: 'd0', kind: 'turndone', status: 'failed', message: 'The model stopped.' },
  ];
  const submitted = [];
  const entry = mount(t, {
    items: history,
    live: ITEMS,
    snapshot: { failedTurnKeys: [transcriptTurnKeys(history)[0]] },
    submit: async (prompt, options) => {
      submitted.push([prompt, options]);
      return true;
    },
  });
  const retry = [...entry.window.document.querySelectorAll('#root button')].find(
    (button) => button.textContent === 'Retry'
  );
  assert.ok(retry, 'the failed turn offers Retry');
  act(() => retry.click());
  assert.deepEqual(submitted, [['an older prompt', { retryFailedTurn: true }]]);
});

test('a tapped notification for this session returns the pane to its latest row; others do not', (t) => {
  const entry = mount(t);
  const jump = (sessionId) =>
    act(() => {
      entry.window.dispatchEvent(new entry.window.CustomEvent(NOTIFICATION_JUMP_LATEST_EVENT, { detail: sessionId }));
    });
  jump('session-b');
  assert.equal(entry.calls.resumed, 0);
  jump('session-a');
  assert.equal(entry.calls.resumed, 1);
});

test('a dock chrome still undecided holds nothing: the entry is revealed in its first frame', (t) => {
  const entry = mount(t);
  entry.tick(16);
  assert.ok(entry.window.document.querySelector('[data-entry-pending]'), 'the chrome is still undecided');
  assert.equal(entry.hidden(), false);
  assert.deepEqual(entry.calls.revealed, ['session-a']);
});

test('a bot room entered mid-turn pages past 32+ hidden tool rows until earlier visible rows fill the pane, while normal sessions keep row-count paging', async () => {
  const pos = (id) => `pos:${id}`;
  const cont = (position) => ({ kind: 'continuation', position });
  const end = { kind: 'end' };
  const makeRecords = (visibleCount, hiddenCount) => {
    const out = [];
    for (let i = 0; i < visibleCount; i += 1) {
      const id = `m${i}`;
      out.push({
        id,
        unit: {
          position: pos(id),
          items: [
            i % 2 === 0
              ? {
                  type: 'userMessage',
                  id,
                  content: [{ type: 'text', text: `prompt ${i}` }],
                  meta: { ext: { historyPosition: pos(id) } },
                }
              : { type: 'agentMessage', id, text: `reply ${i}`, meta: { ext: { historyPosition: pos(id) } } },
          ],
        },
      });
    }
    for (let i = 0; i < hiddenCount; i += 1) {
      const id = `t${i}`;
      out.push({
        id,
        unit: {
          position: pos(id),
          items: [
            {
              type: 'subAgentActivity',
              id,
              agent: `worker-${i}`,
              meta: { status: 'completed', ext: { historyPosition: pos(id) } },
            },
          ],
        },
      });
    }
    return out;
  };

  async function runScenario({ agentMode, visibleCount, hiddenCount, viewportHeight = 600, rowHeight = 100 }) {
    const records = makeRecords(visibleCount, hiddenCount);
    const tailStart = Math.max(0, records.length - 32);
    const ranges = new Map([['tail', { older: tailStart > 0 ? pos(records[tailStart].id) : null, newer: null }]]);
    let version = 1;
    let pageSeq = 0;
    let fold = sessionReducer.initial({
      thread: { id: 'bot-room' },
      state: { busy: true },
      items: [],
      hasOlder: tailStart > 0,
      window: {
        windowVersion: version,
        lineage: 1,
        ranges: [{ id: 'tail', older: tailStart > 0 ? cont(pos(records[tailStart].id)) : end, newer: end }],
        added: [{ range: 'tail', units: records.slice(tailStart).map((r) => r.unit) }],
        followTail: true,
      },
    });
    const moves = [];
    let frameId = 0;
    const frames = new Map();
    const { root, document, restore } = installTestDom(null, {
      html: '<!doctype html><div id="root"></div><section id="scope"><div id="viewport"><div id="content" class="transcript-virtual-space" style="height:48px"><div class="transcript-virtual-row" data-index="0" style="top:0px"></div></div></div></section>',
      rootId: 'root',
      globals: {
        requestAnimationFrame(callback) {
          frames.set(++frameId, callback);
          return frameId;
        },
        cancelAnimationFrame(id) {
          frames.delete(id);
        },
      },
    });
    const viewportEl = document.getElementById('viewport');
    const contentEl = document.getElementById('content');
    let measuredContentHeight = 48;
    const unregister = registerTranscriptScrollGeometry(viewportEl, {
      viewportHeight: () => viewportHeight,
      contentHeight: () => measuredContentHeight,
      scrollTop: () => Math.max(0, measuredContentHeight - viewportHeight),
    });
    const view = {
      viewport: { current: viewportEl },
      content: { current: contentEl },
      conversation: { current: document.getElementById('scope') },
      scrollToEndRef: { current: () => {} },
      timelineMounted: { current: false },
      follow: {
        following: true,
        hasScrollGesture: () => false,
        resume() {},
        arm() {},
        pause() {},
      },
    };
    const suppressDraftSubmitPaintHandoff = { current: false };
    let latestTimeline = null;
    const snapshotOf = () => ({
      sessionId: 'bot-room',
      ...desktopSessionState(fold, []),
      busy: true,
    });
    let currentSnapshot = snapshotOf();
    const pendingMoves = [];
    const renderApp = () =>
      act(async () => {
        root.render(React.createElement(Harness, { snapshot: currentSnapshot }));
      });
    window.mixdogDesktop = {
      moveTranscriptWindow: (_sessionId, move) => {
        const deferred = Promise.withResolvers();
        pendingMoves.push({ move, resolve: deferred.resolve });
        return deferred.promise;
      },
    };
    const flushMoves = async () => {
      while (pendingMoves.length > 0) {
        const { move, resolve } = pendingMoves.shift();
        moves.push(move);
        const want = windowWant(fold.held, move);
        if (want) {
          const kept = new Map();
          const added = [];
          for (const range of want.ranges) {
            if (range.at === 'retain') {
              const known = ranges.get(range.id);
              if (known) kept.set(range.id, known);
              continue;
            }
            if (range.at === 'before') {
              const at = records.findIndex((r) => pos(r.id) === range.position);
              const from = Math.max(0, at - range.rows);
              const slice = records.slice(from, at + 1);
              const id = `q:${++pageSeq}`;
              kept.set(id, { older: from > 0 ? pos(slice[0].id) : null, newer: pos(slice.at(-1).id) });
              added.push({ range: id, units: slice.map((r) => r.unit) });
            }
          }
          ranges.clear();
          for (const [id, r] of kept) ranges.set(id, r);
          version += 1;
          fold = sessionReducer.apply(fold, {
            method: 'thread/window/changed',
            params: {
              threadId: 'bot-room',
              subscriptionId: 'sub',
              requestId: `w:${version}`,
              windowVersion: version,
              lineage: 1,
              atFeedPosition: { epoch: 'e', seq: version },
              ranges: [...kept].map(([id, r]) => ({
                id,
                older: r.older ? cont(r.older) : end,
                newer: r.newer ? cont(r.newer) : end,
              })),
              removed: [],
              added,
              followTail: true,
            },
          });
          currentSnapshot = snapshotOf();
        }
        await act(async () => {
          root.render(React.createElement(Harness, { snapshot: currentSnapshot }));
          resolve(true);
        });
      }
    };
    function Harness({ snapshot }) {
      const source = useConversationTranscriptSource({
        snapshot,
        historySessionId: 'bot-room',
        transcriptSessionKey: 'bot-room',
        transcriptPending: false,
        timelineMounted: view.timelineMounted,
        suppressDraftSubmitPaintHandoff,
        following: true,
        agentMode,
      });
      const timeline = useConversationTimeline({
        view,
        source,
        sessionKey: 'bot-room',
        draftMode: false,
        snapshot,
        pendingItems: [],
        optimisticActivityStartedAt: 0,
        agentMode,
      });
      const { renderTranscriptRow } = useConversationRowRenderer({
        snapshot,
        disclosureScope: 'bot-room',
        readOnly: false,
        transitioning: false,
        onOpenSettings() {},
        ...timeline.rowItems,
        optimisticActivityStartedAt: 0,
        submit: async () => true,
        questionCard: null,
        agentMode,
      });
      // Measure actual visible row heights from what the renderer paints (blank rows contribute 0px).
      let total = 0;
      for (let i = 0; i < timeline.transcriptRows.length; i += 1) {
        const row = timeline.transcriptRows[i];
        const node = renderTranscriptRow(row, i, timeline.transcriptRows);
        if (!paintsNothing(node)) total += row._tag === 'Thinking' ? 48 : rowHeight;
      }
      measuredContentHeight = total;
      contentEl.style.height = `${total}px`;
      latestTimeline = timeline;
      return null;
    }
    try {
      await renderApp();
      await flushMoves();
      return {
        moves,
        pagesLoaded: pageSeq,
        rowIds: latestTimeline.rowItems.settledItems.map((item) => item.id),
        visibleHeight: measuredContentHeight,
        hasOlder: currentSnapshot.transcriptHasOlder === true,
      };
    } finally {
      unregister();
      await act(async () => root.unmount());
      restore();
    }
  }

  // Case 1: Bot room with 160 hidden tool rows above 120 earlier visible messages.
  // Must keep paging past the 96-row threshold until the pane fills, then stop while older history remains.
  const botFilled = await runScenario({ agentMode: true, visibleCount: 120, hiddenCount: 160 });
  assert.equal(botFilled.pagesLoaded, 2, `expected 2 older pages past 160 hidden rows, got ${botFilled.pagesLoaded}`);
  assert.ok(botFilled.visibleHeight >= 600, `pane filled with visible rows (${botFilled.visibleHeight}px >= 600px)`);
  assert.equal(botFilled.hasOlder, true, 'stopped once pane filled without fetching the entire thread');
  assert.ok(
    botFilled.rowIds.some((id) => id.startsWith('m')),
    'earlier visible conversation is loaded above the hidden tool rows'
  );

  // Case 2: Short bot room with 140 hidden tool rows above a 2-message exchange at the start of the thread (200px < 600px).
  // Must page until the thread start is reached (hasOlder becomes false) and then stop.
  const botStart = await runScenario({ agentMode: true, visibleCount: 2, hiddenCount: 140 });
  assert.equal(botStart.hasOlder, false, 'reached the start of the thread');
  assert.ok(botStart.rowIds.includes('m0') && botStart.rowIds.includes('m1'), 'loaded the thread-start exchange');

  // Case 3: Normal (non-bot) session with the exact same 160 tool rows: tool rows are visible, and paging keeps the
  // existing single initial backfill (32 -> 128 rows) without visible-only fill or older: true overrides.
  const coding = await runScenario({ agentMode: false, visibleCount: 120, hiddenCount: 160 });
  assert.equal(coding.pagesLoaded, 1, 'normal session does only its single initial backfill');
  assert.equal(coding.hasOlder, true, 'normal session stops once 96+ rows are held');
  assert.equal(
    coding.moves.some((move) => move.older === true),
    false,
    'normal session never sends older: true overrides'
  );
});

test('a bot room whose initial tail already exceeds 96 raw tool rows before a trailing reply still fills the unfilled viewport', async () => {
  const pos = (id) => `pos:${id}`;
  const cont = (position) => ({ kind: 'continuation', position });
  const end = { kind: 'end' };
  const records = [];
  for (let i = 0; i < 20; i += 1) {
    const id = `old${i}`;
    records.push({
      id,
      unit: {
        position: pos(id),
        items: [
          i % 2 === 0
            ? {
                type: 'userMessage',
                id,
                content: [{ type: 'text', text: `prompt ${i}` }],
                meta: { ext: { historyPosition: pos(id) } },
              }
            : { type: 'agentMessage', id, text: `reply ${i}`, meta: { ext: { historyPosition: pos(id) } } },
        ],
      },
    });
  }
  for (let i = 0; i < 120; i += 1) {
    const id = `tool${i}`;
    records.push({
      id,
      unit: {
        position: pos(id),
        items: [
          {
            type: 'toolCall',
            id,
            name: 'shell',
            input: { command: `echo ${i}` },
            meta: { status: 'completed', ext: { historyPosition: pos(id) } },
          },
        ],
      },
    });
  }
  for (const [id, type, extra] of [
    ['tail-u', 'userMessage', { content: [{ type: 'text', text: 'last prompt' }] }],
    ['tail-a', 'agentMessage', { text: 'last reply' }],
  ]) {
    records.push({
      id,
      unit: { position: pos(id), items: [{ type, id, ...extra, meta: { ext: { historyPosition: pos(id) } } }] },
    });
  }
  // Initial tail holds 122 raw records (120 collapsed tool calls + 2 messages): raw rowsBefore at tail-a is 121 >= 96,
  // while merged items.length is 3 < 96 and visible height is 200px < 600px viewport.
  const tailStart = 20;
  const ranges = new Map([['tail', { older: pos(records[tailStart].id), newer: null }]]);
  let version = 1;
  let pageSeq = 0;
  let fold = sessionReducer.initial({
    thread: { id: 'bot-tail' },
    state: { busy: false },
    items: [],
    hasOlder: true,
    window: {
      windowVersion: version,
      lineage: 1,
      ranges: [{ id: 'tail', older: cont(pos(records[tailStart].id)), newer: end }],
      added: [{ range: 'tail', units: records.slice(tailStart).map((r) => r.unit) }],
      followTail: true,
    },
  });
  const { root, document, restore } = installTestDom(null, {
    html: '<!doctype html><div id="root"></div><section id="scope"><div id="viewport"><div id="content" class="transcript-virtual-space" style="height:200px"><div class="transcript-virtual-row" data-index="0" style="top:0px"></div></div></div></section>',
    rootId: 'root',
  });
  const viewportEl = document.getElementById('viewport');
  const contentEl = document.getElementById('content');
  let measuredContentHeight = 200;
  const unregister = registerTranscriptScrollGeometry(viewportEl, {
    viewportHeight: () => 600,
    contentHeight: () => measuredContentHeight,
    scrollTop: () => Math.max(0, measuredContentHeight - 600),
  });
  const view = {
    viewport: { current: viewportEl },
    content: { current: contentEl },
    conversation: { current: document.getElementById('scope') },
    scrollToEndRef: { current: () => {} },
    timelineMounted: { current: false },
    follow: { following: true, hasScrollGesture: () => false, resume() {}, arm() {}, pause() {} },
  };
  const suppressDraftSubmitPaintHandoff = { current: false };
  const snapshotOf = () => ({ sessionId: 'bot-tail', ...desktopSessionState(fold, []), busy: false });
  let currentSnapshot = snapshotOf();
  const pendingMoves = [];
  window.mixdogDesktop = {
    moveTranscriptWindow: (_sessionId, move) => {
      const deferred = Promise.withResolvers();
      pendingMoves.push({ move, resolve: deferred.resolve });
      return deferred.promise;
    },
  };
  function Harness({ snapshot }) {
    const source = useConversationTranscriptSource({
      snapshot,
      historySessionId: 'bot-tail',
      transcriptSessionKey: 'bot-tail',
      transcriptPending: false,
      timelineMounted: view.timelineMounted,
      suppressDraftSubmitPaintHandoff,
      following: true,
      agentMode: true,
    });
    const timeline = useConversationTimeline({
      view,
      source,
      sessionKey: 'bot-tail',
      draftMode: false,
      snapshot,
      pendingItems: [],
      optimisticActivityStartedAt: 0,
      agentMode: true,
    });
    const { renderTranscriptRow } = useConversationRowRenderer({
      snapshot,
      disclosureScope: 'bot-tail',
      readOnly: false,
      transitioning: false,
      onOpenSettings() {},
      ...timeline.rowItems,
      optimisticActivityStartedAt: 0,
      submit: async () => true,
      questionCard: null,
      agentMode: true,
    });
    let total = 0;
    for (let i = 0; i < timeline.transcriptRows.length; i += 1) {
      const row = timeline.transcriptRows[i];
      const node = renderTranscriptRow(row, i, timeline.transcriptRows);
      if (!paintsNothing(node)) total += 100;
    }
    measuredContentHeight = total;
    contentEl.style.height = `${total}px`;
    return null;
  }
  try {
    await act(async () => root.render(React.createElement(Harness, { snapshot: currentSnapshot })));
    while (pendingMoves.length > 0) {
      const { move, resolve } = pendingMoves.shift();
      const want = windowWant(fold.held, move);
      if (want) {
        const kept = new Map();
        const added = [];
        for (const range of want.ranges) {
          if (range.at === 'retain') {
            const known = ranges.get(range.id);
            if (known) kept.set(range.id, known);
          } else if (range.at === 'before') {
            const at = records.findIndex((r) => pos(r.id) === range.position);
            const from = Math.max(0, at - range.rows);
            const slice = records.slice(from, at + 1);
            const id = `q:${++pageSeq}`;
            kept.set(id, { older: from > 0 ? pos(slice[0].id) : null, newer: pos(slice.at(-1).id) });
            added.push({ range: id, units: slice.map((r) => r.unit) });
          }
        }
        ranges.clear();
        for (const [id, r] of kept) ranges.set(id, r);
        version += 1;
        fold = sessionReducer.apply(fold, {
          method: 'thread/window/changed',
          params: {
            threadId: 'bot-tail',
            subscriptionId: 'sub',
            requestId: `w:${version}`,
            windowVersion: version,
            lineage: 1,
            atFeedPosition: { epoch: 'e', seq: version },
            ranges: [...kept].map(([id, r]) => ({
              id,
              older: r.older ? cont(r.older) : end,
              newer: r.newer ? cont(r.newer) : end,
            })),
            removed: [],
            added,
            followTail: true,
          },
        });
        currentSnapshot = snapshotOf();
      }
      await act(async () => {
        root.render(React.createElement(Harness, { snapshot: currentSnapshot }));
        resolve(true);
      });
    }
    assert.ok(pageSeq >= 1, `expected older page above 120 collapsed tool calls, got ${pageSeq}`);
    assert.ok(measuredContentHeight >= 600, `expected filled viewport (${measuredContentHeight}px >= 600px)`);
  } finally {
    unregister();
    await act(async () => root.unmount());
    restore();
  }
});

test('a coding session whose tool runs fold into rows that do not fill the pane is revealed once the pages above fill it, its last row on the pane foot', async () => {
  const pos = (id) => `pos:${id}`;
  const cont = (position) => ({ kind: 'continuation', position });
  const end = { kind: 'end' };
  const unit = (id, item) => ({
    id,
    unit: { position: pos(id), items: [{ id, ...item, meta: { ...item.meta, ext: { historyPosition: pos(id) } } }] },
  });
  const records = [];
  for (let i = 0; i < 20; i += 1)
    records.push(
      unit(
        `old${i}`,
        i % 2 === 0
          ? { type: 'userMessage', content: [{ type: 'text', text: `prompt ${i}` }] }
          : { type: 'agentMessage', text: `reply ${i}` }
      )
    );
  for (let i = 0; i < 400; i += 1)
    records.push(
      unit(`tool${i}`, {
        type: 'toolCall',
        name: 'shell',
        input: { command: `echo ${i}` },
        meta: { status: 'completed' },
      })
    );
  records.push(unit('tail-a', { type: 'agentMessage', text: 'last reply' }));
  // The tail holds the 31 newest records. Its short-tail backfill brings 96 more tool calls, after which the reader at
  // the last record has 126 records above it, while the rows they fold into stand short of filling the pane for
  // several pages more.
  const tailStart = records.length - 31;
  const ranges = new Map([['tail', { older: pos(records[tailStart].id), newer: null }]]);
  let version = 1;
  let pageSeq = 0;
  let fold = sessionReducer.initial({
    thread: { id: 'tool-tail' },
    state: { busy: false },
    items: [],
    hasOlder: true,
    window: {
      windowVersion: version,
      lineage: 1,
      ranges: [{ id: 'tail', older: cont(pos(records[tailStart].id)), newer: end }],
      added: [{ range: 'tail', units: records.slice(tailStart).map((r) => r.unit) }],
      followTail: true,
    },
  });
  let frameId = 0;
  const frames = new Map();
  const { root, document, restore } = installTestDom(null, {
    html: '<!doctype html><div id="root"></div><section id="scope"><div id="viewport"><div id="content" class="transcript-virtual-space"></div></div></section>',
    rootId: 'root',
    globals: {
      requestAnimationFrame(callback) {
        frames.set(++frameId, callback);
        return frameId;
      },
      cancelAnimationFrame(id) {
        frames.delete(id);
      },
    },
  });
  const viewportEl = document.getElementById('viewport');
  const contentEl = document.getElementById('content');
  let measuredContentHeight = 0;
  const unregister = registerTranscriptScrollGeometry(viewportEl, {
    viewportHeight: () => 600,
    contentHeight: () => measuredContentHeight,
    scrollTop: () => Math.max(0, measuredContentHeight - 600),
  });
  const view = {
    viewport: { current: viewportEl },
    content: { current: contentEl },
    conversation: { current: document.getElementById('scope') },
    scrollToEndRef: { current: () => {} },
    timelineMounted: { current: false },
    follow: { following: true, hasScrollGesture: () => false, resume() {}, arm() {}, pause() {} },
  };
  const suppressDraftSubmitPaintHandoff = { current: false };
  const snapshotOf = () => ({ sessionId: 'tool-tail', ...desktopSessionState(fold, []), busy: false });
  let currentSnapshot = snapshotOf();
  const pendingMoves = [];
  window.mixdogDesktop = {
    // As the window's lane takes them (protocol-client `moveTranscriptWindow`): the first is under way, and a move still
    // waiting gives way to a later one of the same reader, which keeps an older page the waiting one asked for by name.
    moveTranscriptWindow: (_sessionId, move) => {
      const deferred = Promise.withResolvers();
      const waiting = pendingMoves.slice(1).find((asked) => asked.move.reader === move.reader);
      if (waiting) {
        waiting.move = waiting.move.older === true && move.older !== true ? { ...move, older: true } : move;
        waiting.resolves.push(deferred.resolve);
      } else pendingMoves.push({ move, resolves: [deferred.resolve] });
      return deferred.promise;
    },
  };
  let latestTimeline = null;
  function Harness({ snapshot }) {
    const source = useConversationTranscriptSource({
      snapshot,
      historySessionId: 'tool-tail',
      transcriptSessionKey: 'tool-tail',
      transcriptPending: false,
      timelineMounted: view.timelineMounted,
      suppressDraftSubmitPaintHandoff,
      following: true,
    });
    const timeline = useConversationTimeline({
      view,
      source,
      sessionKey: 'tool-tail',
      draftMode: false,
      snapshot,
      pendingItems: [],
      optimisticActivityStartedAt: 0,
    });
    const { renderTranscriptRow } = useConversationRowRenderer({
      snapshot,
      disclosureScope: 'tool-tail',
      readOnly: false,
      transitioning: false,
      onOpenSettings() {},
      ...timeline.rowItems,
      optimisticActivityStartedAt: 0,
      submit: async () => true,
      questionCard: null,
    });
    const rows = timeline.transcriptRows;
    const rowsRef = React.useRef(rows);
    rowsRef.current = rows;
    // The list as it lays the rows out: 100px for each row that paints.
    const measurements = [];
    let total = 0;
    for (let i = 0; i < rows.length; i += 1) {
      const size = paintsNothing(renderTranscriptRow(rows[i], i, rows)) ? 0 : 100;
      measurements.push({ key: String(rows[i].key), index: i, start: total, end: total + size, size });
      total += size;
    }
    measuredContentHeight = total;
    contentEl.style.height = `${total}px`;
    contentEl.replaceChildren(
      ...measurements.map(({ key, index, start }) => {
        const el = document.createElement('div');
        el.className = 'transcript-virtual-row';
        el.dataset.index = String(index);
        el.dataset.timelineKey = key;
        el.style.top = `${start}px`;
        return el;
      })
    );
    const hostRef = React.useRef(null);
    hostRef.current = {
      isFollowing: () => true,
      getViewportHeight: () => 600,
      getScrollInset: () => 0,
      getTotalExtent: () => total,
      getRowStart: (index) => measurements[index]?.start ?? 0,
      getRowSize: (index) => measurements[index]?.size ?? 0,
      findRowEndingAfter: (y) => {
        const idx = measurements.findIndex((m) => m.end > y);
        return idx >= 0 ? idx : Math.max(0, measurements.length - 1);
      },
      landReaderPlace: (_index, _key, top) => (typeof top === 'number' ? top : 0),
    };
    const { landPendingPlace } = useFlowReaderPlace({
      sessionKey: 'tool-tail',
      viewport: view.viewport,
      rowsRef,
      hostRef,
      deviation: { amount: () => 0 },
      syncDockInset: () => false,
    });
    React.useLayoutEffect(() => {
      landPendingPlace();
    });
    latestTimeline = timeline;
    return null;
  }
  const render = () => act(async () => root.render(React.createElement(Harness, { snapshot: currentSnapshot })));
  // What the pane held in the commit that first showed it, and where its last row's bottom edge stood in each commit since
  // (the stylesheet's layout: rows at the pane's foot while they do not fill it, `.thread[data-rows-at-foot]`; else from
  // its top, the end pinned once they overflow).
  let shown = null;
  const bottoms = [];
  const look = () => {
    if (!shown && latestTimeline?.transcriptRevealed) shown = { height: measuredContentHeight };
    if (!shown) return;
    const atFoot = latestTimeline.rowsAtFoot === true && measuredContentHeight < 600;
    bottoms.push(atFoot || measuredContentHeight >= 600 ? 600 : measuredContentHeight);
  };
  const frame = async () => {
    const scheduled = [...frames.values()];
    frames.clear();
    await act(async () => {
      for (const callback of scheduled) callback(0);
    });
    look();
  };
  const answer = async () => {
    const { move, resolves } = pendingMoves.shift();
    const want = windowWant(fold.held, move);
    if (want) {
      const kept = new Map();
      const added = [];
      for (const range of want.ranges) {
        if (range.at === 'retain') {
          const known = ranges.get(range.id);
          if (known) kept.set(range.id, known);
        } else if (range.at === 'before') {
          const at = records.findIndex((r) => pos(r.id) === range.position);
          const from = Math.max(0, at - range.rows);
          const slice = records.slice(from, at + 1);
          const id = `q:${++pageSeq}`;
          kept.set(id, { older: from > 0 ? pos(slice[0].id) : null, newer: pos(slice.at(-1).id) });
          added.push({ range: id, units: slice.map((r) => r.unit) });
        }
      }
      ranges.clear();
      for (const [id, r] of kept) ranges.set(id, r);
      version += 1;
      fold = sessionReducer.apply(fold, {
        method: 'thread/window/changed',
        params: {
          threadId: 'tool-tail',
          subscriptionId: 'sub',
          requestId: `w:${version}`,
          windowVersion: version,
          lineage: 1,
          atFeedPosition: { epoch: 'e', seq: version },
          ranges: [...kept].map(([id, r]) => ({
            id,
            older: r.older ? cont(r.older) : end,
            newer: r.newer ? cont(r.newer) : end,
          })),
          removed: [],
          added,
          followTail: true,
        },
      });
      currentSnapshot = snapshotOf();
    }
    // The page is in the state the pane renders before the read that brought it is answered.
    await act(async () => root.render(React.createElement(Harness, { snapshot: currentSnapshot })));
    look();
    await act(async () => {
      for (const resolve of resolves) resolve(true);
    });
    look();
  };
  try {
    await render();
    assert.ok(measuredContentHeight < 600, `the tail's rows do not fill the pane (${measuredContentHeight}px)`);
    // Each read the pane asks is answered two frames after it goes out, until the pane asks nothing more.
    for (let round = 0; round < 24 && (pendingMoves.length > 0 || !shown); round += 1) {
      await frame();
      await frame();
      if (pendingMoves.length > 0) await answer();
    }
    assert.ok(shown, 'the pane is revealed');
    // The rows that fill the view are shown together: the pages above the tail are waited for, under the cover.
    assert.ok(shown.height >= 600, `revealed once the rows fill the pane (${shown.height}px)`);
    assert.deepEqual(
      [...new Set(bottoms)],
      [600],
      'the last row stands on the pane foot from the reveal on, as the pages land above it'
    );
  } finally {
    unregister();
    await act(async () => root.unmount());
    restore();
  }
});

test('a bot room with an all-hidden turn longer than WINDOW_VIEW_MAX_ROWS stays within the retention bound and signals olderHistoryCapped', async () => {
  const pos = (id) => `pos:${id}`;
  const cont = (position) => ({ kind: 'continuation', position });
  const end = { kind: 'end' };
  const hiddenCount = WINDOW_VIEW_MAX_ROWS + 300;
  const records = [];
  for (let i = 0; i < 4; i += 1) {
    const id = `m${i}`;
    records.push({
      id,
      unit: {
        position: pos(id),
        items: [
          i % 2 === 0
            ? {
                type: 'userMessage',
                id,
                content: [{ type: 'text', text: `prompt ${i}` }],
                meta: { ext: { historyPosition: pos(id) } },
              }
            : { type: 'agentMessage', id, text: `reply ${i}`, meta: { ext: { historyPosition: pos(id) } } },
        ],
      },
    });
  }
  for (let i = 0; i < hiddenCount; i += 1) {
    const id = `t${i}`;
    records.push({
      id,
      unit: {
        position: pos(id),
        items: [
          {
            type: 'subAgentActivity',
            id,
            agent: `worker-${i}`,
            meta: { status: 'completed', ext: { historyPosition: pos(id) } },
          },
        ],
      },
    });
  }
  const tailStart = records.length - 32;
  const ranges = new Map([['tail', { older: pos(records[tailStart].id), newer: null }]]);
  let version = 1;
  let pageSeq = 0;
  let fold = sessionReducer.initial({
    thread: { id: 'bot-long' },
    state: { busy: false },
    items: [],
    hasOlder: true,
    window: {
      windowVersion: version,
      lineage: 1,
      ranges: [{ id: 'tail', older: cont(pos(records[tailStart].id)), newer: end }],
      added: [{ range: 'tail', units: records.slice(tailStart).map((r) => r.unit) }],
      followTail: true,
    },
  });
  const { root, document, restore } = installTestDom(null, {
    html: '<!doctype html><div id="root"></div><section id="scope"><div id="viewport"><div id="content" class="transcript-virtual-space" style="height:0px"></div></div></section>',
    rootId: 'root',
  });
  const viewportEl = document.getElementById('viewport');
  const contentEl = document.getElementById('content');
  let measuredContentHeight = 0;
  const unregister = registerTranscriptScrollGeometry(viewportEl, {
    viewportHeight: () => 600,
    contentHeight: () => measuredContentHeight,
    scrollTop: () => Math.max(0, measuredContentHeight - 600),
  });
  const view = {
    viewport: { current: viewportEl },
    content: { current: contentEl },
    conversation: { current: document.getElementById('scope') },
    scrollToEndRef: { current: () => {} },
    timelineMounted: { current: false },
    follow: { following: true, hasScrollGesture: () => false, resume() {}, arm() {}, pause() {} },
  };
  const suppressDraftSubmitPaintHandoff = { current: false };
  const snapshotOf = () => ({ sessionId: 'bot-long', ...desktopSessionState(fold, []), busy: false });
  let currentSnapshot = snapshotOf();
  let latestTimeline = null;
  const moves = [];
  const pendingMoves = [];
  window.mixdogDesktop = {
    moveTranscriptWindow: (_sessionId, move) => {
      const deferred = Promise.withResolvers();
      pendingMoves.push({ move, resolve: deferred.resolve });
      return deferred.promise;
    },
  };
  function Harness({ snapshot }) {
    const source = useConversationTranscriptSource({
      snapshot,
      historySessionId: 'bot-long',
      transcriptSessionKey: 'bot-long',
      transcriptPending: false,
      timelineMounted: view.timelineMounted,
      suppressDraftSubmitPaintHandoff,
      following: true,
      agentMode: true,
    });
    const timeline = useConversationTimeline({
      view,
      source,
      sessionKey: 'bot-long',
      draftMode: false,
      snapshot,
      pendingItems: [],
      optimisticActivityStartedAt: 0,
      agentMode: true,
    });
    const { renderTranscriptRow } = useConversationRowRenderer({
      snapshot,
      disclosureScope: 'bot-long',
      readOnly: false,
      transitioning: false,
      onOpenSettings() {},
      ...timeline.rowItems,
      optimisticActivityStartedAt: 0,
      submit: async () => true,
      questionCard: null,
      agentMode: true,
    });
    let total = 0;
    for (let i = 0; i < timeline.transcriptRows.length; i += 1) {
      const row = timeline.transcriptRows[i];
      const node = renderTranscriptRow(row, i, timeline.transcriptRows);
      if (!paintsNothing(node)) total += 100;
    }
    measuredContentHeight = total;
    contentEl.style.height = `${total}px`;
    latestTimeline = timeline;
    return null;
  }
  try {
    await act(async () => root.render(React.createElement(Harness, { snapshot: currentSnapshot })));
    let maxNonTailRows = 0;
    let steps = 0;
    while (pendingMoves.length > 0 && steps < 64) {
      steps += 1;
      const { move, resolve } = pendingMoves.shift();
      moves.push(move);
      const want = windowWant(fold.held, move);
      if (want) {
        const kept = new Map();
        const added = [];
        for (const range of want.ranges) {
          if (range.at === 'retain') {
            const known = ranges.get(range.id);
            if (known) kept.set(range.id, known);
          } else if (range.at === 'before') {
            const at = records.findIndex((r) => pos(r.id) === range.position);
            const from = Math.max(0, at - range.rows);
            const slice = records.slice(from, at + 1);
            const id = `q:${++pageSeq}`;
            kept.set(id, { older: from > 0 ? pos(slice[0].id) : null, newer: pos(slice.at(-1).id) });
            added.push({ range: id, units: slice.map((r) => r.unit) });
          }
        }
        ranges.clear();
        for (const [id, r] of kept) ranges.set(id, r);
        version += 1;
        fold = sessionReducer.apply(fold, {
          method: 'thread/window/changed',
          params: {
            threadId: 'bot-long',
            subscriptionId: 'sub',
            requestId: `w:${version}`,
            windowVersion: version,
            lineage: 1,
            atFeedPosition: { epoch: 'e', seq: version },
            ranges: [...kept].map(([id, r]) => ({
              id,
              older: r.older ? cont(r.older) : end,
              newer: r.newer ? cont(r.newer) : end,
            })),
            removed: [],
            added,
            followTail: true,
          },
        });
        const nonTailPositions = new Set(fold.held.ranges.filter((r) => r.id !== 'tail').flatMap((r) => r.positions));
        maxNonTailRows = Math.max(maxNonTailRows, nonTailPositions.size);
        currentSnapshot = snapshotOf();
      }
      await act(async () => {
        root.render(React.createElement(Harness, { snapshot: currentSnapshot }));
        resolve(true);
      });
    }
    assert.equal(pendingMoves.length, 0, 'paging settles cleanly without looping');
    assert.ok(
      maxNonTailRows <= WINDOW_VIEW_MAX_ROWS,
      `held non-tail rows (${maxNonTailRows}) stay within WINDOW_VIEW_MAX_ROWS (${WINDOW_VIEW_MAX_ROWS})`
    );
    assert.equal(
      moves.every((m) => m.first === m.last),
      true,
      'older-page requests never report first..last of the whole held stretch as viewport'
    );
    assert.equal(latestTimeline.olderHistoryCapped, true, 'signals cap notice instead of a silent empty pane');
  } finally {
    unregister();
    await act(async () => root.unmount());
    restore();
  }
});

test('reportReader in an unfilled bot pane always reports the real reader position in addition to requesting older history', async () => {
  const pos = (id) => `pos:${id}`;
  const cont = (position) => ({ kind: 'continuation', position });
  const end = { kind: 'end' };
  const makeMsg = (id, text) => ({
    position: pos(id),
    items: [
      { type: 'userMessage', id, content: [{ type: 'text', text }], meta: { ext: { historyPosition: pos(id) } } },
    ],
  });
  // Short detached view (m10, m11 = 200px < 600px viewport) with newer history available, and tail apart at t99.
  const makeFold = (viewHasOlder) =>
    sessionReducer.initial({
      thread: { id: 'bot-detached' },
      state: { busy: false },
      items: [],
      hasOlder: true,
      window: {
        windowVersion: viewHasOlder ? 2 : 1,
        lineage: 1,
        ranges: [
          { id: 'tail', older: cont(pos('t99')), newer: end },
          { id: 'v:1', older: viewHasOlder ? cont(pos('m10')) : end, newer: cont(pos('m11')) },
        ],
        added: [
          { range: 'tail', units: [makeMsg('t99', 'latest')] },
          { range: 'v:1', units: [makeMsg('m10', 'first'), makeMsg('m11', 'second')] },
        ],
        followTail: true,
      },
    });

  let frameId = 0;
  const { root, document, restore } = installTestDom(null, {
    html: '<!doctype html><div id="root"></div><section id="scope"><div id="viewport"><div id="content" class="transcript-virtual-space" style="height:200px"></div></div></section>',
    rootId: 'root',
    globals: {
      requestAnimationFrame: () => ++frameId,
      cancelAnimationFrame() {},
    },
  });
  window.requestAnimationFrame = () => ++frameId;
  window.cancelAnimationFrame = () => {};
  const viewportEl = document.getElementById('viewport');
  const contentEl = document.getElementById('content');
  const unregister = registerTranscriptScrollGeometry(viewportEl, {
    viewportHeight: () => 600,
    contentHeight: () => 200,
    scrollTop: () => 0,
  });
  const view = {
    viewport: { current: viewportEl },
    content: { current: contentEl },
    conversation: { current: document.getElementById('scope') },
    scrollToEndRef: { current: () => {} },
    timelineMounted: { current: false },
    follow: { following: false, hasScrollGesture: () => false, resume() {}, arm() {}, pause() {} },
  };
  const suppressDraftSubmitPaintHandoff = { current: false };
  const moves = [];
  window.mixdogDesktop = {
    moveTranscriptWindow: (_sessionId, move) => {
      moves.push(move);
      return Promise.resolve(true);
    },
  };
  const pane = 'pane-detached';
  openReaderPlace(pane, 'bot-detached', { position: pos('m10'), top: 0 });
  let latestTimeline = null;
  function Harness({ snapshot }) {
    const source = useConversationTranscriptSource({
      snapshot,
      historySessionId: 'bot-detached',
      transcriptSessionKey: 'bot-detached',
      transcriptPending: false,
      timelineMounted: view.timelineMounted,
      suppressDraftSubmitPaintHandoff,
      following: false,
      agentMode: true,
    });
    const timeline = useConversationTimeline({
      view,
      source,
      sessionKey: 'bot-detached',
      draftMode: false,
      snapshot,
      pendingItems: [],
      optimisticActivityStartedAt: 0,
      agentMode: true,
    });
    const rowsRef = React.useRef(timeline.transcriptRows);
    rowsRef.current = timeline.transcriptRows;
    // Populate row elements in the viewport before useReaderPlace's layout effect resolves the handed place.
    contentEl.replaceChildren(
      ...timeline.transcriptRows.map((row) => {
        const el = document.createElement('div');
        el.className = 'transcript-virtual-row';
        el.dataset.timelineKey = String(row.key);
        return el;
      })
    );
    const measurements = timeline.transcriptRows.map((row, index) => ({
      key: String(row.key),
      index,
      start: index * 50,
      end: (index + 1) * 50,
      size: 50,
    }));
    const hostRef = React.useRef(null);
    hostRef.current = {
      isFollowing: () => false,
      getViewportHeight: () => 600,
      getScrollInset: () => 0,
      getTotalExtent: () => 200,
      getRowStart: (index) => measurements[index]?.start ?? 0,
      getRowSize: (index) => measurements[index]?.size ?? 0,
      findRowEndingAfter: (y) => {
        const idx = measurements.findIndex((m) => m.end > y);
        return idx >= 0 ? idx : Math.max(0, measurements.length - 1);
      },
      landReaderPlace: (_index, _key, top) => (typeof top === 'number' ? top : 0),
    };
    const { landPendingPlace } = useFlowReaderPlace({
      sessionKey: 'bot-detached',
      viewport: view.viewport,
      rowsRef,
      hostRef,
      deviation: { amount: () => 0 },
      syncDockInset: () => false,
    });
    React.useLayoutEffect(() => {
      landPendingPlace();
    });
    latestTimeline = timeline;
    return null;
  }
  const renderSnap = (snapshot) =>
    act(async () =>
      root.render(
        React.createElement(PaneKeyContext.Provider, { value: pane }, React.createElement(Harness, { snapshot }))
      )
    );
  try {
    // Case A: unfilled detached stretch with older: false, newer: true -> reports real position so newer history can page.
    const foldNoOlder = makeFold(false);
    const snapNoOlder = { sessionId: 'bot-detached', ...desktopSessionState(foldNoOlder, []) };
    await renderSnap(snapNoOlder);
    await renderSnap({ ...snapNoOlder });
    moves.length = 0;
    await act(async () => latestTimeline.reportTranscriptReader());
    assert.deepEqual(moves, [{ kind: 'read', first: 'm10', last: 'm11', reader: pane }]);
    const wantNewer = windowWant(foldNoOlder.held, moves[0]);
    assert.deepEqual(wantNewer.ranges.at(-1), { at: 'after', position: pos('m11'), rows: 96 });

    // Case B: unfilled detached stretch with older: true, newer: true -> reports real position AND older: true together,
    // and a repeat reportReader on the same version still reports the real position without duplicating older: true.
    const foldWithOlder = makeFold(true);
    moves.length = 0;
    await renderSnap({ sessionId: 'bot-detached', ...desktopSessionState(foldWithOlder, []) });
    assert.ok(
      moves.some(
        (m) => m.kind === 'read' && m.first === 'm10' && m.last === 'm11' && m.older === true && m.reader === pane
      ),
      'reports real position with older: true together'
    );
    moves.length = 0;
    await act(async () => latestTimeline.reportTranscriptReader());
    assert.deepEqual(moves, [{ kind: 'read', first: 'm10', last: 'm11', reader: pane }]);
  } finally {
    unregister();
    await act(async () => root.unmount());
    voidReaderPlace(pane, 'bot-detached');
    restore();
  }
});

test('useConversationTimeline passes liveSettledItems so history jumps past an older divider keep Thinking', async (t) => {
  const { releaseTranscriptRowLifecycle } = await import('./use-conversation-rows.ts');
  const { root, document, window } = installTestDom(t, {
    html: '<!doctype html><div id="root"></div><section id="scope"><div id="viewport"><div id="content"></div></div></section>',
    rootId: 'root',
    globals: { requestAnimationFrame: () => 0, cancelAnimationFrame() {} },
  });
  window.requestAnimationFrame = globalThis.requestAnimationFrame;
  window.cancelAnimationFrame = globalThis.cancelAnimationFrame;
  const sessionKey = 'timeline-live-divider';
  t.after(() => {
    forgetTranscriptVirtualSnapshot(sessionKey);
    releaseTranscriptRowLifecycle(sessionKey);
  });
  const oldTurn = [{ id: 'u0', kind: 'user', text: 'earlier' }];
  const oldDiv = { id: 'old-div', kind: 'statusdone', status: 'compacted', label: 'Conversation compacted' };
  const newDiv = { id: 'new-div', kind: 'statusdone', status: 'compacted', label: 'Conversation compacted' };
  const liveWithOld = [
    { id: 'u1', kind: 'user', text: 'recent', at: 100 },
    { id: 'a1', kind: 'assistant', text: 'reply', at: 200 },
    oldDiv,
  ];
  const view = {
    viewport: { current: document.getElementById('viewport') },
    content: { current: document.getElementById('content') },
    conversation: { current: document.getElementById('scope') },
    scrollToEndRef: { current: () => {} },
    follow: { following: false, hasScrollGesture: () => false, resume() {}, arm() {}, pause() {}, setHasNewer() {} },
  };
  const identity = { current: sessionKey };
  const snapshot = {
    sessionId: sessionKey,
    busy: false,
    commandBusy: true,
    commandStatus: { active: true, mode: 'compacting', startedAt: 1_000 },
  };
  let rows = [];
  function Harness({ items, liveItems }) {
    useSessionEntry(sessionKey);
    const timeline = useConversationTimeline({
      view,
      source: {
        transcriptIdentity: identity,
        settledItems: items,
        liveSettledItems: liveItems,
        settledRowItems: items,
        activeStreamingTail: null,
        showTranscriptTimeline: true,
        transcriptHistoryActive: items !== liveItems,
        transcriptHasNewer: items !== liveItems,
        requestEarlierTranscript() {},
        resetTranscriptToLive() {},
      },
      sessionKey,
      draftMode: false,
      snapshot,
      pendingItems: [],
      optimisticActivityStartedAt: 0,
    });
    rows = timeline.transcriptRows;
    return null;
  }
  const render = (items, liveItems) =>
    act(async () =>
      root.render(
        React.createElement(
          EntryOnScreenContext.Provider,
          { value: true },
          React.createElement(
            PaneHandOverContext.Provider,
            { value: null },
            React.createElement(
              PaneKeyContext.Provider,
              { value: '' },
              React.createElement(Harness, { items, liveItems })
            )
          )
        )
      )
    );

  await render(oldTurn, liveWithOld);
  assert.equal(rows.at(-1)?._tag, 'Thinking');
  await render(liveWithOld, liveWithOld);
  assert.equal(rows.at(-1)?._tag, 'Thinking', 'liveSettledItems baseline prevents false settle on jump to live tail');
  const liveWithNew = [...liveWithOld, newDiv];
  await render(liveWithNew, liveWithNew);
  assert.equal(rows.at(-1)?.item?.id, 'new-div');
  assert.ok(!rows.some((row) => row._tag === 'Thinking'));
});
