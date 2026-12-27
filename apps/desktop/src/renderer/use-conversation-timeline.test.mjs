import test from 'node:test';
import assert from 'node:assert/strict';
import React, { act } from 'react';
import { installTestDom } from './test-support/test-dom.mjs';
import { useConversationTimeline } from './use-conversation-timeline';
import { TRANSCRIPT_READ_TIMEOUT_MS } from '../shared/transcript-read-policy';
import { PaneHandOverContext } from './session-rail-layout.ts';
import { EntryOnScreenContext } from './use-session-entry-trace.ts';
import { forgetTranscriptVirtualSnapshot } from './transcript-virtual-cache';
import { PaneKeyContext } from './pane-key-context';
import { useFlowReaderPlace, useSessionEntry } from './transcript-list-reader-place';
import { useConversationRowRenderer } from './use-conversation-row-renderer';
import { useConversationTranscriptSource } from './use-conversation-transcript-source';
import { registerTranscriptScrollGeometry } from './use-transcript-follow';
import { paintsNothing } from './transcript-list-row-nodes';
import { desktopSessionState, sessionReducer, windowWant } from '../../../../packages/protocol-client/src/index.ts';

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
