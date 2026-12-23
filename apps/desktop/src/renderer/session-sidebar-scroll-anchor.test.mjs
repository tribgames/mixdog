import assert from 'node:assert/strict';
import { test } from 'node:test';
import React, { act } from 'react';
import { installTestDom } from './test-support/test-dom.mjs';

const ROW_PX = 40;
const VIEWPORT_PX = 300;
const NO_HIDDEN = new Set();
// The same objects every render, as the sidebar's memos keep them: only what a test changes re-anchors the list.
const UNCHANGED = {
  archivedRows: [],
  projectOpen: {},
  projectGroups: [],
  projectRowLimits: new Map(),
  sectionOrder: { orderedIds: [] },
};

const session = (id) => ({
  id,
  title: id,
  preview: '',
  updatedAt: 1,
  activityAt: 1,
  messageCount: 1,
  cwd: '',
  classification: 'task',
  projectPath: null,
  working: false,
});

/** The Sessions scroller with a laid-out list: rows ROW_PX tall under a
 *  VIEWPORT_PX viewport, and a scrollTop the "browser" clamps to the content. */
async function mountList(t) {
  const { root, window } = installTestDom(t, { rootId: 'root', expose: ['HTMLElement'] });
  const { useSidebarListScroll } = await import('./session-sidebar-scroll.ts');
  let scroller = null;
  let stored = 0;
  const rowEls = () => [...scroller.querySelectorAll('.session-row[data-session-id]')];
  const maxScroll = () => Math.max(0, rowEls().length * ROW_PX - VIEWPORT_PX);
  const nativeRect = window.HTMLElement.prototype.getBoundingClientRect;
  window.HTMLElement.prototype.getBoundingClientRect = function rect() {
    if (this === scroller) return { top: 0, bottom: VIEWPORT_PX, left: 0, right: 200, height: VIEWPORT_PX };
    const index = scroller ? rowEls().indexOf(this) : -1;
    if (index < 0) return nativeRect.call(this);
    const top = index * ROW_PX - scroller.scrollTop;
    return { top, bottom: top + ROW_PX, left: 0, right: 200, height: ROW_PX };
  };
  function List({
    rows,
    favorites = [],
    extraGroups = [],
    needsOpen = true,
    favoritesOpen = true,
    hiddenSections = NO_HIDDEN,
    rowOrder,
  }) {
    const scrollerRef = React.useRef(null);
    const { recentScrollerRef, handleRecentScroll } = useSidebarListScroll({
      scrollerRef,
      open: true,
      panelActive: false,
      selection: { kind: 'new' },
      rows,
      visibleRecentRowCount: rows.length,
      revealMoreRecentRows() {},
      recentOpen: true,
      agentsOpen: true,
      favoritesOpen,
      needsOpen,
      workingOpen: true,
      hiddenSections,
      archivedOpen: false,
      archivedRowLimit: 0,
      setArchivedRowLimit() {},
      allRows: rows,
      ...UNCHANGED,
      rowOrder,
    });
    const attach = (element) => {
      recentScrollerRef.current = element;
      if (!element || element === scroller) return;
      scroller = element;
      Object.defineProperty(element, 'scrollTop', {
        configurable: true,
        get: () => Math.min(stored, maxScroll()),
        set: (value) => {
          stored = Math.max(0, Math.min(value, maxScroll()));
        },
      });
      Object.defineProperty(element, 'scrollHeight', { configurable: true, get: () => rowEls().length * ROW_PX });
      Object.defineProperty(element, 'clientHeight', { configurable: true, get: () => VIEWPORT_PX });
    };
    const list = (key, items) =>
      React.createElement(
        'div',
        { key },
        items.map((row) =>
          React.createElement('div', { key: row.id, className: 'session-row', 'data-session-id': row.id })
        )
      );
    return React.createElement('div', { ref: attach, onScroll: handleRecentScroll }, [
      list('favorites', favorites),
      list('recent', rows),
      ...extraGroups.map(([groupKey, items]) => list(groupKey, items)),
    ]);
  }
  return {
    render: (rows, favorites, flags = {}) =>
      act(async () => root.render(React.createElement(List, { rows, favorites, ...flags }))),
    /** The browser moved the list; `report` also delivers its scroll event. */
    scrollTo: async (top, report) => {
      scroller.scrollTop = top;
      if (report) await act(async () => scroller.dispatchEvent(new window.Event('scroll')));
    },
    scrollTop: () => scroller.scrollTop,
  };
}

const ids = (from, to) => Array.from({ length: to - from }, (_, index) => session(`s${from + index}`));

test('a catalog update keeps a scroll whose scroll event has not arrived yet', async (t) => {
  const list = await mountList(t);
  const rows = ids(0, 40);
  await list.render(rows);
  await list.scrollTo(200, true);
  // WebKit order: the drag moved the list, and a live update commits before
  // that move's scroll event. The list stays where the drag left it.
  await list.scrollTo(600, false);
  await list.render([...rows]);
  assert.equal(list.scrollTop(), 600);
  // A row inserted above the reader still shifts the list by exactly its height.
  await list.scrollTo(800, false);
  await list.render([session('fresh'), ...rows]);
  assert.equal(list.scrollTop(), 800 + ROW_PX);
});

test('a reported scroll still compensates a shift above the reader', async (t) => {
  const list = await mountList(t);
  const rows = ids(0, 40);
  await list.render(rows);
  await list.scrollTo(200, true);
  await list.render([session('fresh-a'), session('fresh-b'), ...rows]);
  assert.equal(list.scrollTop(), 200 + 2 * ROW_PX);
});

test('rows removed above a list at its end keep the reader on the same row', async (t) => {
  const list = await mountList(t);
  const rows = ids(0, 30);
  await list.render(rows);
  // At the end (max 900): removing two rows clamps scrollTop to 820, which is
  // exactly where the anchored row now sits; it must not read as a scroll.
  await list.scrollTo(900, true);
  await list.render(rows.slice(2));
  assert.equal(list.scrollTop(), 820);
});

test('a session listed twice anchors on the copy the reader sees', async (t) => {
  const list = await mountList(t);
  const rows = ids(0, 40);
  // s5 is a favorite inside its folder: one copy at the top (Favorites), one
  // at 240px. The reader sees the second copy at the top of the viewport.
  await list.render(rows, [rows[5]]);
  await list.scrollTo(240, true);
  await list.render([...rows], [rows[5]]);
  assert.equal(list.scrollTop(), 240, 'a live update does not jump to the Favorites copy');
});

test('folding or unfolding 확인 필요 above the reader keeps the reader’s rows in place', async (t) => {
  const list = await mountList(t);
  const rows = ids(0, 40);
  const needs = ids(100, 103);
  await list.render(rows, needs, { needsOpen: true });
  await list.scrollTo(400, true);
  // Folded by hand: its three rows leave the top of the list, nothing else changes.
  await list.render(rows, [], { needsOpen: false });
  assert.equal(list.scrollTop(), 400 - 3 * ROW_PX);
  await list.render(rows, needs, { needsOpen: true });
  assert.equal(list.scrollTop(), 400);
});

test('folding 즐겨찾기 or hiding a section above the reader keeps the reader’s rows in place', async (t) => {
  const list = await mountList(t);
  const rows = ids(0, 40);
  const favorites = ids(100, 103);
  await list.render(rows, favorites);
  await list.scrollTo(400, true);
  await list.render(rows, [], { favoritesOpen: false });
  assert.equal(list.scrollTop(), 400 - 3 * ROW_PX, 'folded');
  await list.render(rows, favorites);
  assert.equal(list.scrollTop(), 400, 'unfolded');
  await list.render(rows, [], { hiddenSections: new Set(['favorites']) });
  assert.equal(list.scrollTop(), 400 - 3 * ROW_PX, 'hidden from the ⋯ menu');
});

test('a bot row arriving above the reader keeps the reader’s rows in place', async (t) => {
  const list = await mountList(t);
  const rows = ids(0, 40);
  await list.render(rows, [], { rowOrder: ['s0'] });
  await list.scrollTo(400, true);
  // The sessions are the same: only the bot list grew.
  await list.render(rows, [session('mia')], { rowOrder: ['s0', 'mia'] });
  assert.equal(list.scrollTop(), 400 + ROW_PX);
});

test('the reader’s top row re-sorted by activity does not carry the list along', async (t) => {
  const list = await mountList(t);
  const rows = ids(0, 40);
  await list.render(rows);
  // s10 is the first visible row; it gets activity and moves to the top.
  await list.scrollTo(400, true);
  await list.render([rows[10], ...rows.slice(0, 10), ...rows.slice(11)]);
  assert.equal(list.scrollTop(), 400, 'the rows around the reader stay where they were');
});

/** The page's timers on the test's clock; the returned call lets 260 ms pass, past the pause that ends a scroll. */
function scrollClock(t, window) {
  t.mock.timers.enable({ apis: ['setTimeout'] });
  t.mock.method(window, 'setTimeout', (...args) => globalThis.setTimeout(...args));
  t.mock.method(window, 'clearTimeout', (id) => globalThis.clearTimeout(id));
  return () => act(async () => t.mock.timers.tick(260));
}

/** useHeldDuringUserScroll over a scroller element the test touches. */
async function mountHeld(t) {
  const { root, document, window } = installTestDom(t, { rootId: 'root', expose: ['HTMLElement'] });
  const { useHeldDuringUserScroll } = await import('./session-sidebar-scroll.ts');
  let shown = null;
  function Probe({ value }) {
    const scrollerRef = React.useRef(null);
    shown = useHeldDuringUserScroll(scrollerRef, value);
    return React.createElement('div', { ref: scrollerRef, className: 'scroller' }, React.createElement('i'));
  }
  const render = (value) => act(async () => root.render(React.createElement(Probe, { value })));
  const fire = (type, target, init = {}) =>
    act(async () => {
      const event = new window.Event(type, { bubbles: true });
      Object.assign(event, init);
      target.dispatchEvent(event);
    });
  const idle = scrollClock(t, window);
  return { render, fire, idle, document, shown: () => shown };
}

test('a catalog update holds while a finger scrolls the list and lands once the fling ends', async (t) => {
  const held = await mountHeld(t);
  await held.render('a');
  const row = held.document.querySelector('.scroller > i');
  await held.fire('touchstart', row, { touches: [{}] });
  await held.render('b');
  assert.equal(held.shown(), 'a', 'no re-sort under the finger');
  await held.fire('touchend', row, { touches: [] });
  // The fling keeps scrolling after the finger lifts.
  await held.fire('scroll', held.document.querySelector('.scroller'));
  assert.equal(held.shown(), 'a', 'no re-sort during the fling');
  await held.idle();
  assert.equal(held.shown(), 'b', 'the update lands once the scroll is over');
  await held.render('c');
  assert.equal(held.shown(), 'c', 'a list at rest updates at once');
});

test('a wheel burst holds the update too; touches outside the list do not', async (t) => {
  const held = await mountHeld(t);
  await held.render('a');
  await held.fire('wheel', held.document.querySelector('.scroller > i'));
  await held.render('b');
  assert.equal(held.shown(), 'a');
  await held.idle();
  assert.equal(held.shown(), 'b');
  await held.fire('touchstart', held.document.body, { touches: [{}] });
  await held.render('c');
  assert.equal(held.shown(), 'c');
});

test('a 2-row category keeps its remaining first row anchored when its neighbour moves to a status group', async (t) => {
  const list = await mountList(t);
  const above = ids(0, 10);
  const groupA = [session('a1'), session('a2')];
  const groupB = ids(20, 35);
  // Layout: favorites(above: 10 rows = 400px), recent(groupA: 2 rows = 80px), extra(groupB: 15 rows).
  await list.render(groupA, above, { extraGroups: [['beta', groupB]] });
  // Reader is scrolled directly onto groupA (a1 at top of viewport = 400px).
  await list.scrollTo(400, true);
  // a2 leaves groupA and moves up into above (status group grows by +1 row above reader).
  // a1 is now the sole row in groupA: it must stay pinned at top of viewport (scrollTop = 440),
  // rather than falling through to groupB (which would jump scrollTop to 400 and push a1 up by 40px).
  await list.render([groupA[0]], [...above, groupA[1]], { extraGroups: [['beta', groupB]] });
  assert.equal(list.scrollTop(), 400 + ROW_PX);
});

test('useUserScrollHold releases multiple held slots together in a single commit', async (t) => {
  const { root, document, window } = installTestDom(t, { rootId: 'root', expose: ['HTMLElement'] });
  const { useUserScrollHold } = await import('./session-sidebar-scroll.ts');
  const idle = scrollClock(t, window);
  const frames = [];
  function Probe({ sessions, placement }) {
    const scrollerRef = React.useRef(null);
    const scrollHold = useUserScrollHold(scrollerRef);
    const heldSessions = scrollHold.hold('sessions', sessions);
    const heldPlacement = scrollHold.hold('placement', placement);
    frames.push([heldSessions, heldPlacement]);
    return React.createElement('div', { ref: scrollerRef, className: 'scroller' }, React.createElement('i'));
  }
  const render = (sessions, placement) =>
    act(async () => root.render(React.createElement(Probe, { sessions, placement })));
  await render('s1', 'p1');
  await act(async () => {
    document.querySelector('.scroller > i').dispatchEvent(new window.Event('wheel', { bubbles: true }));
  });
  await render('s2', 'p2');
  assert.deepEqual(frames.at(-1), ['s1', 'p1']);
  frames.length = 0;
  await idle();
  // Single commit releases both slots together: never ['s2', 'p1'] followed by ['s2', 'p2'].
  assert.deepEqual(frames, [['s2', 'p2']]);
});

test('useUserScrollHold freezes the last committed values even if a gesture starts after an uncommitted render', async (t) => {
  const { root, document, window } = installTestDom(t, { rootId: 'root', expose: ['HTMLElement'] });
  const { useUserScrollHold } = await import('./session-sidebar-scroll.ts');
  const idle = scrollClock(t, window);
  let shown = null;
  let holdApi = null;
  function Probe({ value }) {
    const scrollerRef = React.useRef(null);
    holdApi = useUserScrollHold(scrollerRef);
    shown = holdApi.hold('sessions', value);
    return React.createElement('div', { ref: scrollerRef, className: 'scroller' }, React.createElement('i'));
  }
  const render = (value) => act(async () => root.render(React.createElement(Probe, { value })));
  await render('committed');
  assert.equal(shown, 'committed');

  // Simulate an abandoned concurrent render calling hold() without committing:
  // a wheel gesture starting immediately afterward must freeze 'committed', not 'speculative'.
  holdApi.hold('sessions', 'speculative');
  await act(async () => {
    document.querySelector('.scroller > i').dispatchEvent(new window.Event('wheel', { bubbles: true }));
  });
  await render('next-during-scroll');
  assert.equal(shown, 'committed', 'frozen on the last committed value, not the uncommitted render');
  await idle();
  assert.equal(shown, 'next-during-scroll');
});

test('useUserScrollHold does not snap backward when a gesture starts between render and commit', async (t) => {
  const { root, document, window } = installTestDom(t, { rootId: 'root', expose: ['HTMLElement'] });
  const { useUserScrollHold } = await import('./session-sidebar-scroll.ts');
  const idle = scrollClock(t, window);
  const committedFrames = [];
  let fireWheelDuringNextRender = false;
  function Probe({ value }) {
    const scrollerRef = React.useRef(null);
    const scrollHold = useUserScrollHold(scrollerRef);
    const held = scrollHold.hold('sessions', value);
    if (fireWheelDuringNextRender) {
      fireWheelDuringNextRender = false;
      document.querySelector('.scroller > i').dispatchEvent(new window.Event('wheel', { bubbles: true }));
    }
    React.useLayoutEffect(() => {
      committedFrames.push(held);
    });
    return React.createElement('div', { ref: scrollerRef, className: 'scroller' }, React.createElement('i'));
  }
  const render = (value) => act(async () => root.render(React.createElement(Probe, { value })));
  await render('V1');
  // Gesture fires after hold() returned live V2 but before React commits V2.
  fireWheelDuringNextRender = true;
  await render('V2');
  // Next push while the scroll gesture is still active must hold V2, not snap back to V1.
  await render('V3');
  assert.deepEqual(committedFrames, ['V1', 'V2', 'V2']);
  await idle();
  assert.deepEqual(committedFrames, ['V1', 'V2', 'V2', 'V3']);
});
