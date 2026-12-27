import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import { createRoot } from 'react-dom/client';
import { JSDOM } from 'jsdom';

const VIEWPORT = 400;
const SESSION = 'compaction-divider';

const prompt = { kind: 'user', id: 'desktop-submit-1', text: '투명도나 채도 이런거 좀 조정좀해야할거같은데 흠' };
const divider = { kind: 'statusdone', id: 'it_352', status: 'compacted', label: 'Conversation compacted' };
const previousTurns = Array.from({ length: 4 }, (_, turn) => [
  { kind: 'user', id: `u${turn}`, text: `question ${turn}` },
  { kind: 'assistant', id: `a${turn}`, text: `answer ${turn}` },
  { kind: 'turndone', id: `t${turn}`, status: 'done', verb: 'Completed', elapsedMs: 1000, checkpointId: `cp${turn}` },
]).flat();
const archived = previousTurns.map((item) => ({ ...item, archived: true }));
const pendingTwin = { ...prompt, pending: true, accepted: true, submittedAt: 1 };

async function projection() {
  const { projectSettledTranscriptRows, appendLiveTranscriptRows } = await import('./transcript-rows.ts');
  const { transcriptTurnKeys } = await import('./renderer-logic.mjs');
  return (items, { pendingItems = [], steerItems = [] } = {}) =>
    appendLiveTranscriptRows({
      sessionKey: SESSION,
      settled: projectSettledTranscriptRows({
        sessionKey: SESSION,
        items,
        turnKeys: transcriptTurnKeys(items),
        failedTurns: new Set(),
      }),
      pendingItems,
      steerItems,
      thinking: true,
    });
}

const promptKey = `${SESSION}:${prompt.id}`;

function rowHeight(row) {
  if (row._tag === 'TurnGap') return 24;
  if (row._tag === 'UserMessage') return 55;
  if (row._tag === 'Thinking') return 40;
  if (row.item?.kind === 'statusdone') return 36;
  return 90;
}

// A layout stand-in (transcript-list-prepend.slow.test.mjs): the viewport scrolls
// over the spacer the list sizes directly, and a ResizeObserver reports each
// row's box from the heights the projection assigned.
async function mountTranscript(heights) {
  const dom = new JSDOM("<div id='viewport'></div>", { url: 'http://localhost/', pretendToBeVisual: true });
  const keys = ['window', 'document', 'IS_REACT_ACT_ENVIRONMENT', 'ResizeObserver', 'HTMLElement', 'Element'];
  const previous = new Map(keys.map((key) => [key, Object.getOwnPropertyDescriptor(globalThis, key)]));
  const viewport = dom.window.document.getElementById('viewport');
  const spacerHeight = () =>
    Number.parseFloat(viewport.querySelector('.transcript-virtual-space')?.style.height || '0') || 0;
  let top = 0;
  Object.defineProperties(viewport, {
    clientHeight: { configurable: true, get: () => VIEWPORT },
    offsetHeight: { configurable: true, get: () => VIEWPORT },
    offsetWidth: { configurable: true, get: () => 600 },
    scrollHeight: { configurable: true, get: () => Math.max(VIEWPORT, spacerHeight()) },
    scrollTop: {
      configurable: true,
      get: () => top,
      set: (value) => {
        top = Math.max(0, Math.min(Number(value) || 0, Math.max(0, spacerHeight() - VIEWPORT)));
      },
    },
  });
  viewport.scrollTo = ({ top: next }) => {
    viewport.scrollTop = next;
  };
  const heightOf = (target) => (target === viewport ? VIEWPORT : (heights.get(target.dataset?.timelineKey) ?? 0));
  dom.window.HTMLElement.prototype.getBoundingClientRect = function getBoundingClientRect() {
    const height = heightOf(this);
    return { top: 0, bottom: height, height, left: 0, right: 600, width: 600, x: 0, y: 0 };
  };
  const observers = new Set();
  class FakeResizeObserver {
    constructor(callback) {
      this.callback = callback;
      this.targets = new Set();
      observers.add(this);
    }
    observe(target) {
      this.targets.add(target);
    }
    unobserve(target) {
      this.targets.delete(target);
    }
    disconnect() {
      this.targets.clear();
      observers.delete(this);
    }
  }
  const deliver = () => {
    for (const observer of [...observers]) {
      const entries = [...observer.targets]
        .filter((target) => target.isConnected)
        .map((target) => {
          const height = heightOf(target);
          return {
            target,
            borderBoxSize: [{ blockSize: height, inlineSize: 600 }],
            contentRect: { height, width: 600 },
          };
        });
      if (entries.length) observer.callback(entries, observer);
    }
  };
  dom.window.ResizeObserver = FakeResizeObserver;
  for (const [key, value] of [
    ['window', dom.window],
    ['document', dom.window.document],
    ['ResizeObserver', FakeResizeObserver],
    ['HTMLElement', dom.window.HTMLElement],
    ['Element', dom.window.Element],
  ]) {
    Object.defineProperty(globalThis, key, { configurable: true, writable: true, value });
  }
  globalThis.IS_REACT_ACT_ENVIRONMENT = true;
  const { TranscriptList } = await import('./TranscriptList.tsx');
  const root = createRoot(viewport);
  const render = (rows) =>
    act(async () => {
      root.render(
        React.createElement(TranscriptList, {
          sessionKey: SESSION,
          rows,
          viewport: { current: viewport },
          content: { current: null },
          shouldAnchorBottom: true,
          scrollToEndRef: { current: () => {} },
          renderRow: (row) => React.createElement('div', null, row.key),
          markProgrammaticScroll: () => {},
          hasScrollGesture: () => false,
          hasTouchScroll: () => false,
          onSelectionAutoScroll: () => {},
        })
      );
    });
  const settle = async () => {
    for (let pass = 0; pass < 4; pass += 1) {
      await act(async () => {
        deliver();
        viewport.dispatchEvent(new dom.window.Event('scroll'));
        await new Promise((resolve) => dom.window.requestAnimationFrame(resolve));
      });
    }
  };
  /** Every mounted row element, in document order, where the flow puts it: after the top spacer and the rows before it. */
  const mounted = () => {
    let cursor = Number.parseFloat(viewport.querySelector('.transcript-virtual-spacer-top')?.style.height || '0') || 0;
    return [...viewport.querySelectorAll('.transcript-virtual-row')].map((element) => {
      const key = element.dataset.timelineKey;
      if (element.dataset.pinnedOutside === 'true') return { key, top: Number.parseFloat(element.style.top) };
      const top = cursor;
      cursor += heights.get(key) ?? 0;
      return { key, top };
    });
  };
  const cleanup = async () => {
    await act(async () => root.unmount());
    dom.window.close();
    for (const [key, descriptor] of previous) {
      if (descriptor) Object.defineProperty(globalThis, key, descriptor);
      else delete globalThis[key];
    }
  };
  return { render, settle, mounted, cleanup };
}

test('a prompt and its twin in the divider frame project ONE row under the prompt key', async () => {
  const project = await projection();
  for (const [name, items, options] of [
    ['pending twin', [...archived, divider, prompt], { pendingItems: [pendingTwin] }],
    ['steering twin', [...archived, divider, prompt], { steerItems: [{ ...pendingTwin, queuedBehindTurn: true }] }],
    ['repeated item', [...archived, divider, prompt, { ...prompt }], {}],
  ]) {
    const rows = project(items, options);
    const keys = rows.map((row) => row.key);
    assert.equal(new Set(keys).size, keys.length, `${name}: every row key is unique (${keys.join(', ')})`);
    assert.equal(
      rows.filter((row) => row._tag === 'UserMessage' && row.item.id === prompt.id).length,
      1,
      `${name}: one bubble`
    );
    // The settled copy keeps its place right under the divider, then the band.
    assert.deepEqual(
      rows.slice(-4).map((row) => row.key),
      [`${SESSION}:${divider.id}`, `${SESSION}:gap:${prompt.id}`, promptKey, `${SESSION}:thinking:${prompt.id}`],
      name
    );
  }
});

test('a steering message delivered while its queue entry lingers is drawn once, with no row overlapping another', async () => {
  const project = await projection();
  const turn = { kind: 'user', id: 'desktop-submit-go', text: 'go' };
  const first = { kind: 'user', id: 'desktop-submit-a', text: 'BB쪽 개선할만하거 더 있을까. '.repeat(6) };
  const second = { kind: 'user', id: 'desktop-submit-b', text: 'BB쪽 개선할만한거 더 있을까.' };
  const steering = (item) => ({
    ...item,
    pending: true,
    accepted: true,
    submittedAt: 1,
    queuedBehindTurn: true,
    steer: 'pending',
  });
  const heights = new Map();
  const rowsOf = (rows) => {
    for (const row of rows) heights.set(row.key, row.item?.id === first.id ? 220 : rowHeight(row));
    return rows;
  };
  const mount = await mountTranscript(heights);
  const checkFrame = (rows, label) => {
    const keys = rows.map((row) => row.key);
    assert.equal(new Set(keys).size, keys.length, `${label}: every row key is unique (${keys.join(', ')})`);
    const elements = mount.mounted();
    assert.equal(
      new Set(elements.map((element) => element.key)).size,
      elements.length,
      `${label}: one element per row`
    );
    let offset = 0;
    for (const row of rows) {
      const element = elements.find((candidate) => candidate.key === row.key);
      if (element) assert.equal(element.top, offset, `${label}: ${row.key} sits at its own offset`);
      offset += heights.get(row.key);
    }
  };
  try {
    const base = [...previousTurns, turn];
    for (const [label, rows] of [
      ['first sent', project(base, { steerItems: [steering(first)] })],
      ['second sent', project(base, { steerItems: [steering(first), steering(second)] })],
      [
        'first delivered, its entry lingers',
        project([...base, first], { steerItems: [steering(first), steering(second)] }),
      ],
      ['entry gone', project([...base, first], { steerItems: [steering(second)] })],
      ['both delivered', project([...base, first, second])],
    ]) {
      await mount.render(rowsOf(rows));
      await mount.settle();
      checkFrame(rows, label);
    }
  } finally {
    await mount.cleanup();
  }
});

test('a positioned transcript draws a turn whole above a compaction that followed it, and no end inside a turn still arriving', async () => {
  const { sessionReducer, desktopSessionState } = await import(
    '../../../../packages/protocol-client/src/session-state.ts'
  );
  const { projectSettledTranscriptRows } = await import('./transcript-rows.ts');
  const { transcriptTurnKeys } = await import('./renderer-logic.mjs');
  const pos = (id) => `h1:0:${id}`;
  const ext = (id, more = {}) => ({ historyPosition: pos(id), ...more });
  const user = (id) => ({
    type: 'userMessage',
    id,
    content: [{ type: 'text', text: id }],
    meta: { at: 1_000, ext: ext(id) },
  });
  const call = (id) => ({
    type: 'toolCall',
    id,
    name: 'read',
    input: { path: 'a.rs' },
    run: { callId: id, result: 'ok' },
    meta: { status: 'completed', ext: ext(id) },
  });
  const reply = (id, more = {}) => ({ type: 'agentMessage', id, text: id, meta: { at: 2_000, ext: ext(id, more) } });
  const divider = { type: 'contextCompaction', id: 'divider:k1', meta: { at: 9_000, label: 'Conversation compacted' } };
  // A turn's end is told with its terminal record, as that record's unit: none is shown for a turn still arriving.
  const storedEnd = (of, more = {}) => ({
    type: 'turnEnd',
    id: `${of}:2`,
    status: 'done',
    elapsedMs: 1_000,
    finalAssistantId: of,
    meta: { at: 2_000, ext: ext(of, { attemptId: `att-${of}`, ...more }) },
  });
  const unit = (...items) => ({ position: pos(items[0].id), items });
  const fold = (units) =>
    sessionReducer.initial({
      thread: { id: SESSION },
      state: {},
      items: [],
      hasOlder: false,
      window: {
        windowVersion: 1,
        lineage: 1,
        ranges: [{ id: 'tail', older: { kind: 'end' }, newer: { kind: 'end' } }],
        added: [{ range: 'tail', units }],
        followTail: true,
      },
    });
  const at = (s, method, params) => sessionReducer.apply(s, { method, params: { threadId: SESSION, ...params } });
  const changed = (s, change) => at(s, 'thread/transcript/changed', { lineage: 1, change });
  const drawn = (s) => {
    const items = desktopSessionState(s, []).items;
    const label = (row) => {
      if (row._tag === 'ToolActivity') return 'tools';
      if (row._tag === 'TurnGap') return 'gap';
      return `${row.item.kind}:${row.item.id}${row.completion ? ` closed by ${row.completion.id} at ${row.completion.at}` : ''}`;
    };
    return projectSettledTranscriptRows({
      sessionKey: SESSION,
      items,
      turnKeys: transcriptTurnKeys(items),
      failedTurns: new Set(),
    }).rows.map(label);
  };

  // Between turns: the turn closes, then a compaction reads its reply's record again with the divider on it.
  let s = fold([unit(user('u1')), unit(reply('r1'), storedEnd('r1'))]);
  s = changed(s, {
    op: 'replace',
    unit: unit(reply('r1', { archived: true }), storedEnd('r1', { archived: true, dividersAfter: [divider] })),
  });
  s = changed(s, { op: 'insert', after: pos('r1'), unit: unit(user('u2')) });
  assert.deepEqual(drawn(s), [
    'user:u1',
    'assistant:r1 closed by r1:2 at 2000',
    'gap',
    'statusdone:divider:k1',
    'gap',
    'user:u2',
  ]);

  // In a turn: the turn closes while the records stored after a compaction are still being read.
  s = fold([unit(user('u3')), unit(call('c1'))]);
  s = changed(s, {
    op: 'insert',
    after: pos('c1'),
    unit: unit({ ...call('c2'), meta: { status: 'completed', ext: ext('c2', { dividersAfter: [divider] }) } }),
  });
  assert.deepEqual(drawn(s), ['user:u3', 'tools', 'statusdone:divider:k1'], 'no end before its reply');
  s = changed(s, { op: 'insert', after: pos('c2'), unit: unit(reply('r3'), storedEnd('r3')) });
  assert.deepEqual(drawn(s), ['user:u3', 'tools', 'statusdone:divider:k1', 'assistant:r3 closed by r3:2 at 2000']);
});
