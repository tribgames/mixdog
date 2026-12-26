// What the reader has before him at the followed end as a turn's work folds behind its line: the list itself over a layout
// told row by row.
import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import { transcriptTurnKeys } from '../shared/core-src/runtime/shared/transcript-turn-keys.mjs';
import { SurfaceActiveContext } from './surface-activity.ts';
import { installTestDom } from './test-support/test-dom.mjs';
import { forgetTranscriptVirtualSnapshot } from './transcript-virtual-cache.ts';
import { appendLiveTranscriptRows, projectSettledTranscriptRows } from './transcript-rows.ts';
import { createTurnFolder } from './turn-fold.ts';

const VIEW = 700;
const LINE = 40;
/** What a row of nothing but its own takes, by its tag. */
const SIZES = { TurnGap: 20, TurnWork: LINE, Thinking: 40, BandRest: 16 };
const NONE = new Map();
const user = (id, at) => ({ kind: 'user', id, text: `ask ${id}`, at });
const said = (id, at) => ({ kind: 'assistant', id, text: `words ${id}`, at });
const read = (id, at) => ({
  kind: 'tool',
  id,
  name: 'read',
  args: { file_path: `${id}.ts` },
  result: 'ok',
  startedAt: at,
  completedAt: at + 1,
});
const done = (id, at) => ({ kind: 'turndone', id, status: 'completed', elapsedMs: 9_000, at });
const HISTORY = Array.from({ length: 6 }, (_, turn) => [
  user(`u${turn}`, 100 + turn * 10),
  said(`r${turn}`, 101 + turn * 10),
  done(`d${turn}`, 102 + turn * 10),
]).flat();
const PROMPT = user('q', 1_000);

/** The followed list in a view `VIEW` px tall. `heights`: how tall the row of an item stands, 100 px where it is not told.
 *  `pending`: the items whose body is still to parse. */
async function openedList(t, style) {
  const { dom, root } = installTestDom(t, {
    html: "<section class='conversation'><div class='transcript-shell'><div class='transcript'><div id='root' class='thread'></div></div></div></section>",
    jsdom: { pretendToBeVisual: true },
    expose: ['HTMLElement', 'Element', 'Node', 'CustomEvent', 'MutationObserver'],
    rootId: 'root',
  });
  const { TranscriptList } = await import('./TranscriptList.tsx');
  const sessionKey = `fold-${t.name}`;
  t.after(() => forgetTranscriptVirtualSnapshot(sessionKey));
  const viewport = dom.window.document.querySelector('.transcript');
  const heights = new Map();
  const pending = new Set();
  const heightOf = (row) => {
    const key = row.dataset.timelineKey;
    const own = SIZES[row.querySelector('[data-tag]').dataset.tag];
    return own ?? heights.get(key.slice(key.lastIndexOf(':') + 1)) ?? 100;
  };
  const px = (name) =>
    Number.parseFloat(viewport.querySelector(`.transcript-virtual-spacer-${name}`).style.height) || 0;
  const inFlow = () => [...viewport.querySelectorAll('.transcript-virtual-row:not([data-pinned-outside])')];
  const contentHeight = () =>
    viewport.querySelector('.transcript-virtual-space')
      ? px('top') + inFlow().reduce((sum, row) => sum + heightOf(row), 0) + px('bottom')
      : 0;
  const end = () => Math.max(0, contentHeight() - VIEW);
  let top = 0;
  Object.defineProperties(viewport, {
    clientHeight: { get: () => VIEW },
    clientWidth: { get: () => 600 },
    scrollHeight: { get: () => Math.max(VIEW, contentHeight()) },
    scrollTop: {
      get: () => {
        top = Math.min(top, end());
        return top;
      },
      set: (value) => {
        top = Math.max(0, Math.min(value, end()));
      },
    },
  });
  dom.window.HTMLElement.prototype.getBoundingClientRect = function () {
    const box = (from, height) => ({ top: from, bottom: from + height, height, left: 0, right: 600, width: 600 });
    if (this.matches('.conversation, .transcript-shell, .transcript')) return box(0, VIEW);
    const row = this.closest('.transcript-virtual-row');
    if (!row) return box(0, 0);
    const rows = inFlow();
    const above = rows.slice(0, rows.indexOf(row)).reduce((sum, own) => sum + heightOf(own), px('top'));
    return box(above - viewport.scrollTop, heightOf(row));
  };
  const setAnchorBottomRef = { current: () => {} };
  const viewportRef = { current: viewport };
  const content = { current: null };
  const scrollToEndRef = { current: () => {} };
  const fold = createTurnFolder();
  let following = true;
  let rows = [];
  const renderRow = (row) =>
    React.createElement(
      'div',
      null,
      row.key,
      pending.has(row.item?.id) && React.createElement('i', { 'data-transcript-pending': '' })
    );
  const render = () =>
    act(async () =>
      root.render(
        React.createElement(
          SurfaceActiveContext.Provider,
          { value: true },
          React.createElement(TranscriptList, {
            sessionKey,
            rows,
            viewport: viewportRef,
            content,
            shouldAnchorBottom: following,
            scrollToEndRef,
            setAnchorBottomRef,
            renderRow: (row) => renderRow(row),
            hasScrollGesture: () => false,
            onSelectionAutoScroll() {},
            onFollowYield: () => follow(false),
          })
        )
      )
    );
  const follow = (next) => {
    following = next;
    setAnchorBottomRef.current(next);
  };
  return {
    heights,
    pending,
    viewport,
    end,
    /** The conversation holds `items` after its history, its last turn at work while `live`. */
    async show(items, live = true) {
      const all = [...HISTORY, PROMPT, ...items];
      const settled = projectSettledTranscriptRows({
        sessionKey: 's',
        items: all,
        turnKeys: transcriptTurnKeys(all),
        failedTurns: new Set(),
      });
      const whole = appendLiveTranscriptRows({
        sessionKey: 's',
        settled,
        rest: !live,
        turnRunning: live,
        thinking: live,
      });
      rows = fold(whole, { style, chosen: NONE, waits: false, rest: !live });
      await render();
    },
    /** What follow decides, then the render that carries it. */
    async follow(next) {
      await act(async () => follow(next));
      await render();
    },
    topOf(id) {
      const row = inFlow().findLast((own) => own.dataset.timelineKey.endsWith(`:${id}`));
      return row?.getBoundingClientRect().top;
    },
  };
}

test('a text that reaches the top of the view folds: the line it goes behind comes no farther than the top', async (t) => {
  const list = await openedList(t, 'concise');
  list.heights.set('long', 900);
  list.heights.set('next', 24);
  await list.show([read('t1', 1_001)]);
  await list.show([read('t1', 1_001), said('long', 1_003)]);
  assert.ok(list.topOf('work') < 0, 'the text fills the view');
  await list.show([read('t1', 1_001), said('long', 1_003), read('t2', 1_005), said('next', 1_007)]);
  assert.equal(list.topOf('long'), undefined, 'it is folded');
  assert.equal(list.topOf('work'), 0);
  assert.equal(list.topOf('next'), LINE, 'the words that come stand under the line');
});

test('a text that reaches the top of the view folds into a line of its own, which stands at the top', async (t) => {
  const list = await openedList(t, 'answer');
  list.heights.set('long', 900);
  await list.show([said('long', 1_003)]);
  assert.ok(list.topOf('long') < 0, 'the text fills the view');
  await list.show([said('long', 1_003), read('t1', 1_005)]);
  assert.equal(list.topOf('long'), undefined, 'it is folded');
  assert.equal(list.topOf('work'), 0);
});

test('a text wholly in view folds with nothing over it moved', async (t) => {
  const list = await openedList(t, 'concise');
  list.heights.set('short', 200);
  const items = [read('t1', 1_001), said('short', 1_003)];
  await list.show(items);
  const line = list.topOf('work');
  await list.show([...items, read('t2', 1_005), said('next', 1_007)]);
  assert.equal(list.topOf('work'), line);
});

test('a turn a report woke that leaves nothing goes with the gap over it, and no row comes down', async (t) => {
  const list = await openedList(t, 'concise');
  const over = [said('reply', 1_003), done('d', 1_004)];
  await list.show(over, false);
  const args = { type: 'result', status: 'completed', task_id: 'report', surface: 'agent' };
  const report = { ...read('report', 2_000), name: 'agent', args };
  await list.show([...over, report, read('t1', 2_002)]);
  const stood = list.topOf('reply');
  await list.show(
    [...over, report, read('t1', 2_002), { ...said('stop', 2_004), text: '.' }, done('d2', 2_005)],
    false
  );
  assert.equal(list.topOf('work'), undefined, 'the turn left no line');
  assert.equal(list.topOf('reply'), stood);
});

/** The turn's answer, still to be parsed, stands whole under the line its work folded behind. */
async function answered(t) {
  const list = await openedList(t, 'answer');
  const work = [read('t1', 1_001)];
  await list.show(work);
  list.pending.add('answer');
  const items = [...work, said('answer', 1_003), done('d', 1_004)];
  await list.show(items, false);
  assert.equal(list.viewport.scrollTop, list.end(), 'at the end');
  return { list, items };
}

test('a reader who left the end before the answer was parsed comes back to the end, not to its line', async (t) => {
  const { list, items } = await answered(t);
  await list.follow(false);
  list.pending.clear();
  list.heights.set('answer', 1_500);
  await list.show(items, false);
  await list.follow(true);
  assert.equal(list.viewport.scrollTop, list.end());
});

test('a turn that comes while the answer over it is still to be parsed is followed to its end', async (t) => {
  const { list, items } = await answered(t);
  list.heights.set('more', 1_500);
  await list.show([...items, user('more', 2_000)]);
  assert.equal(list.viewport.scrollTop, list.end());
});
