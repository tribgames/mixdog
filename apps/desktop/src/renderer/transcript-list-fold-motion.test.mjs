import assert from 'node:assert/strict';
import test from 'node:test';
import { JSDOM } from 'jsdom';
import { noteCarried } from './list-carry.ts';
import { TRANSCRIPT_DISCLOSURE_TOGGLE_EVENT } from './transcript-disclosure-toggle.ts';
import { bindDisclosureToggleAnchor } from './transcript-list-disclosure-anchor.ts';
import { heldFoldCuts, replyWritten } from './transcript-list-held-folds.ts';
import { nextLeaving } from './transcript-list-leaving-rows.ts';
import { towardLowerEnd } from './transcript-list-reading-anchor.ts';
import { createTurnFolder, noteFoldedAs } from './turn-fold.ts';

test('a line of a reply is taken once out of the folds over it, however many hold', () => {
  const heights = [40, 60];
  let stands = [240, 200];
  let reply = 140;
  for (const line of [26, 26, 26]) {
    reply += line;
    const under = [heights[0] + heights[1] + reply, heights[1] + reply];
    const cuts = heldFoldCuts(heights.map((stood, row) => ({ row, stood, under: under[row], stands: stands[row] })));
    stands = cuts.map((fold) => fold.stands);
    for (const [at, { cut }] of cuts.entries()) heights[at] -= cut;
    assert.equal(heights[0] + heights[1] + reply, 240, `the rows stand after ${reply}px of the reply`);
  }
});

test('what the newest words take the place of waits for them only until the work goes on, though their message is not over', () => {
  const reply = { _tag: 'AssistantPart', key: 'a', live: true };
  const old = { _tag: 'AssistantPart', key: 'old' };
  const rows = (line) => [{ _tag: 'TurnWork', key: 'work', line: true, ...line }, old, reply, { _tag: 'Thinking' }];
  const leaving = new Set(['old']);
  assert.equal(replyWritten(rows({ over: true, writing: true }), leaving), 2);
  assert.equal(replyWritten(rows({}), leaving), -1, 'its calls are being made');
  assert.equal(replyWritten([old, reply], leaving), 1, 'no work stands over it');
});

test('the view goes toward an end the shutting rows leave above it, for those under the place kept and never past its beginning', () => {
  const shifts = [{ index: 2, delta: -40 }];
  assert.equal(towardLowerEnd(500, 560, shifts, [{ index: 2, delta: 160 }], 1), 480, 'a fifth of the way of 100px');
  assert.equal(towardLowerEnd(0, 0, shifts, [{ index: 2, delta: 160 }], 1), undefined, 'a chat shorter than the pane');
  assert.equal(towardLowerEnd(500, 560, shifts, [{ index: 2, delta: 160 }], 3), undefined, 'rows over the place');
});

test('a header beside what it opens shuts that by a press, and nothing else', () => {
  const { window } = new JSDOM(
    `<div id="root"><div class="transcript-virtual-row" data-index="0">
      <div id="box"><div id="work"></div></div><div id="other"></div><button aria-controls="work"></button>
    </div></div>`
  );
  const find = (selector) => window.document.querySelector(selector);
  const pressShutsRef = { current: null };
  const unbind = bindDisclosureToggleAnchor(find('#root'), {
    still: (read) => read(),
    rows: () => [{ _tag: 'ToolActivity', key: 'work', items: [] }],
    logicalTop: () => 0,
    anchorRef: { current: [] },
    scrollClampedTopRef: { current: null },
    followingRef: { current: true },
    pressedLineRef: { current: null },
    pressShutsRef,
    releaseFloors() {},
  });
  globalThis.Element ??= window.Element;
  const detail = { opening: false, overRows: false };
  find('button').dispatchEvent(new window.CustomEvent(TRANSCRIPT_DISCLOSURE_TOGGLE_EVENT, { bubbles: true, detail }));
  assert.deepEqual(
    ['#box', '#other', '#root'].map((selector) => pressShutsRef.current?.(find(selector))),
    [true, false, false]
  );
  unbind();
});

test('an update no row left in reads none of the rows before it', () => {
  const item = (at) => ({ kind: 'assistant', id: `a${at}`, text: 'words', at });
  const part = (at) => ({ _tag: 'AssistantPart', key: `a${at}`, turnKey: 'u', item: item(at), index: at });
  const tool = {
    kind: 'tool',
    id: 't',
    name: 'read',
    args: { file_path: 'a.ts' },
    result: 'ok',
    startedAt: 1,
    completedAt: 2,
  };
  const work = { _tag: 'ToolActivity', key: 't', turnKey: 'u', items: [tool], index: 0 };
  const band = { _tag: 'Thinking', key: 'band', turnKey: 'u', active: true };
  const whole = [work, band];
  const folded = createTurnFolder()(whole, { folds: true, chosen: new Map(), waits: false });
  assert.notEqual(folded, whole, 'the work folds');
  let reads = 0;
  const before = new Proxy(
    Array.from({ length: 500 }, (_, at) => part(at)),
    {
      get(rows, key) {
        if (typeof key === 'string' && /^\d+$/.test(key)) reads += 1;
        return rows[key];
      },
    }
  );
  noteFoldedAs(before, folded);
  const rows = [...before, part(500)];
  noteFoldedAs(rows, folded);
  noteCarried(rows, before, 500);
  nextLeaving(before, rows, new Map(), true);
  reads = 0;
  nextLeaving(before, rows, new Map(), true);
  assert.equal(reads, 0);
});
