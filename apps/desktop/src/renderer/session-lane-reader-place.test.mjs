import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import { installTestDom } from './test-support/test-dom.mjs';
import { PaneKeyContext } from './pane-key-context.ts';
import { SurfaceActiveContext } from './surface-activity.ts';
import { setHistoryPositions } from '../../../../packages/protocol-client/src/rows.ts';
import { createSessionLaneStore, HIDDEN_SESSION_ROW_BUDGET } from './session-lane-store.ts';
import {
  keepReaderPlaces,
  openReaderPlace,
  pendingReaderPlace,
  readerPlace,
  readerPlaceCount,
  readerRows,
  useFlowReaderPlace,
} from './transcript-list-reader-place.ts';

const tabs = (entries) => new Map(Object.entries(entries).map(([pane, sessions]) => [pane, new Set(sessions)]));
const rows = (count, from = 0) =>
  Array.from({ length: count }, (_, n) => {
    const id = `r${from + n}`;
    return setHistoryPositions({ id, kind: 'assistant', text: id }, `p:${id}`, `p:${id}`);
  });
const positioned = (sessionId, items, extra = {}) => ({
  sessionId,
  snapshot: { sessionId, items, transcriptPositioned: true, transcriptWindowVersion: 1, ...extra },
  frameSource: 'live',
});

test("a reader's place is its pane's: two panes on one session keep one each, and a place outlives any number of other sessions", () => {
  keepReaderPlaces(tabs({ one: ['s', ...Array.from({ length: 200 }, (_, n) => `x${n}`)], two: ['s'] }));
  openReaderPlace('one', 's', { position: 'p:r10', top: -40 });
  openReaderPlace('two', 's', { position: 'p:r90', top: 12 });
  for (let n = 0; n < 200; n += 1) openReaderPlace('one', `x${n}`, { position: `p:x${n}`, top: 0 });
  assert.deepEqual(readerPlace('one', 's'), { position: 'p:r10', top: -40 });
  assert.deepEqual(pendingReaderPlace('two', 's'), { position: 'p:r90', top: 12 });
  assert.equal(readerPlaceCount(), 202);
  keepReaderPlaces(tabs({}));
});

test('a list that follows its end is read at the end of its rows while the offset still stands where it was before older rows landed above them', (t) => {
  const { root, document } = installTestDom(t, {
    html: '<!doctype html><div id="root"></div><div id="viewport"></div>',
    rootId: 'root',
  });
  const viewport = { current: document.getElementById('viewport') };
  // 47 rows were pinned to their end at 1750; an older page of 153 rows has landed above them, not yet pinned.
  Object.defineProperty(viewport.current, 'scrollTop', { configurable: true, get: () => 1750 });
  const host = {
    isFollowing: () => true,
    getViewportHeight: () => 600,
    getScrollInset: () => 0,
    getTotalExtent: () => 200 * 50 + 24,
    getRowStart: (index) => index * 50,
    getRowSize: () => 50,
    findRowEndingAfter: (y) => Math.max(0, Math.min(199, Math.floor(y / 50))),
    landReaderPlace: () => null,
  };
  const items = rows(200);
  const rowsRef = { current: items.map((item, at) => ({ _tag: 'AssistantPart', key: `r${at}`, item })) };
  function Harness() {
    useFlowReaderPlace({
      sessionKey: 's',
      viewport,
      rowsRef,
      hostRef: { current: host },
      deviation: { amount: () => 0 },
      syncDockInset: () => false,
    });
    return null;
  }
  act(() => root.render(React.createElement(PaneKeyContext.Provider, { value: 'one' }, React.createElement(Harness))));
  const view = readerRows(viewport.current);
  assert.equal(view?.to, 199, 'the last row is in view');
  assert.ok(view.from > 150, `the view is the end's, not the rows at the old offset (from ${view.from})`);
});

test('a place still owed as its pane goes out of the layout is landed at again on the return', (t) => {
  const { root, document } = installTestDom(t, {
    html: '<!doctype html><div id="root"></div><div id="viewport"></div>',
    rootId: 'root',
  });
  const element = document.getElementById('viewport');
  let height = 600;
  Object.defineProperty(element, 'clientHeight', { configurable: true, get: () => height });
  const landed = [];
  const host = {
    isFollowing: () => false,
    getViewportHeight: () => 600,
    getScrollInset: () => 0,
    findRowEndingAfter: () => -1,
    landReaderPlace: (_index, key, top) => landed.push([key, top]) && top,
    owesReaderPlace: () => true,
  };
  const rowsRef = { current: rows(20).map((item, at) => ({ _tag: 'AssistantPart', key: `r${at}`, item })) };
  const props = {
    sessionKey: 's',
    viewport: { current: element },
    rowsRef,
    hostRef: { current: host },
    placedRowRef: { current: undefined },
    deviation: { amount: () => 0 },
    syncDockInset: () => false,
  };
  function Harness() {
    const { landPendingPlace } = useFlowReaderPlace(props);
    React.useLayoutEffect(() => void landPendingPlace());
    return null;
  }
  const show = (active) =>
    act(() =>
      root.render(
        React.createElement(
          PaneKeyContext.Provider,
          { value: 'one' },
          React.createElement(SurfaceActiveContext.Provider, { value: active }, React.createElement(Harness))
        )
      )
    );
  keepReaderPlaces(tabs({ one: ['s'] }));
  openReaderPlace('one', 's', { position: 'p:r18', top: -40 });
  show(true);
  height = 0;
  show(false);
  height = 600;
  landed.length = 0;
  show(true);
  assert.deepEqual(landed, [['r18', -40]]);
  keepReaderPlaces(tabs({}));
});

test('a read of a shown session (its newest rows, no window) never takes the place of the window its subscription held', () => {
  const store = createSessionLaneStore();
  store.setShownSessionIds(['s']);
  const window_ = rows(40, 100);
  store.apply(positioned('s', window_));
  store.apply({ sessionId: 's', snapshot: { sessionId: 's', items: rows(10, 290) }, frameSource: 'replay' });
  assert.equal(store.get('s').items.length, 40, 'the window stands');
  assert.equal(store.get('s').transcriptPositioned, true);
  // No pane shows it: a read is the freshest there is.
  store.setShownSessionIds([]);
  store.apply({ sessionId: 's', snapshot: { sessionId: 's', items: rows(10, 290) }, frameSource: 'replay' });
  assert.equal(store.get('s').items.length, 10);
});

test('returning during tool work can resume the held window without reloading prior pages', (t) => {
  const store = createSessionLaneStore();
  t.after(() => store.clear());
  const tools = Array.from({ length: 120 }, (_, i) => ({ kind: 'tool', name: 'read', id: `read-${i}` }));
  store.setShownSessionIds(['work']);
  store.apply(positioned('work', tools, { busy: true }));
  store.setShownSessionIds(['other']);
  const held = store.replayOwner('work');
  assert.ok(held, 'the tool session can offer its window for replay');
  store.setShownSessionIds(['work']);
  assert.equal(store.replayOwner('work'), held, 'the same window survives the return');
  assert.equal(store.liveSessionIds().has('work'), false, 'the core must still confirm the window');
  store.apply(positioned('work', tools, { busy: true, streamingTail: { kind: 'assistant', text: 'partial' } }));
  assert.equal(store.replayOwner('work'), undefined, 'a partial reply still needs a fresh snapshot');
});

test('rows of sessions no pane shows are kept for an entry at their end: none without a tab, the tail within the budget, none beyond it, wherever a reader was', () => {
  const store = createSessionLaneStore();
  keepReaderPlaces(tabs({ one: ['end', 'read'] }));
  store.apply(positioned('closed', rows(50)));
  store.apply(positioned('end', rows(200)));
  store.apply(positioned('read', rows(800)));
  openReaderPlace('one', 'read', { position: 'p:r500', top: 0 });
  assert.equal(store.hiddenRows(), 1050);
  store.sweepHidden();
  assert.equal(store.get('closed'), null, 'no pane holds a tab of it');
  assert.equal(store.get('end').items.length, 200, 'the rows held fit the budget');
  assert.equal(
    store.get('read'),
    null,
    `a tail of more than ${HIDDEN_SESSION_ROW_BUDGET} rows is read again, a reader's place in it or not`
  );
  assert.equal(store.hiddenRows(), 200);
  // A session a pane shows is not swept.
  const off = store.subscribe('shown', () => {});
  store.apply(positioned('shown', rows(900)));
  store.sweepHidden();
  assert.equal(store.get('shown').items.length, 900);
  off();
  keepReaderPlaces(tabs({}));
});
