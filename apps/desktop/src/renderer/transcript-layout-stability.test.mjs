import test from 'node:test';
import assert from 'node:assert/strict';
import React, { act } from 'react';
import { installTestDom } from './test-support/test-dom.mjs';
import { TranscriptAssistantRow } from './TranscriptAssistantRow';
import { preloadMarkdownBody } from './markdown-body-loader';
import { parseStreamingMarkdownAst } from './markdown-worker-client';
import { useTranscriptRows } from './use-conversation-rows';

function mount(t) {
  const { dom, root } = installTestDom(t, {
    html: '<!doctype html><div id="root"></div>',
    jsdom: { pretendToBeVisual: true },
    expose: ['HTMLElement', 'Element', 'Node', 'CustomEvent', 'MutationObserver'],
    rootId: 'root',
  });
  // jsdom has no layout, so nothing ever resizes: the review lift observer
  // only needs to exist.
  const previousResizeObserver = globalThis.ResizeObserver;
  globalThis.ResizeObserver = class {
    observe() {}
    unobserve() {}
    disconnect() {}
  };
  t.after(() => {
    globalThis.ResizeObserver = previousResizeObserver;
  });
  dom.window.matchMedia = () => ({ matches: false, addEventListener() {}, removeEventListener() {} });
  dom.window.mixdogDesktop = {};
  return { root, document: dom.window.document, window: dom.window };
}

test('settling an assistant preserves its rendered Markdown without an empty intermediate commit', async (t) => {
  const { root, document } = mount(t);
  const text = '**Already rendered answer** with unchanged text.';
  await preloadMarkdownBody();
  await parseStreamingMarkdownAst(text);
  const item = { kind: 'assistant', id: 'answer', text, streaming: true };
  await act(async () => root.render(React.createElement(TranscriptAssistantRow, { item, live: true })));
  const body = document.querySelector('.markdown');
  const strong = body.querySelector('strong');
  const expectedText = body.textContent;
  assert.ok(strong);
  // A reply watched streaming breaks lines greedily (22-markdown.css), so its
  // words never re-wrap as it grows, and settling keeps that: no reflow.
  assert.ok(body.classList.contains('streamed'));
  act(() => {
    root.render(
      React.createElement(TranscriptAssistantRow, {
        item: { ...item, streaming: false },
        live: false,
        completion: { kind: 'turndone', status: 'complete', elapsedMs: 12_000 },
      })
    );
  });
  assert.equal(document.querySelector('.markdown'), body);
  assert.equal(document.querySelector('.markdown strong'), strong);
  assert.equal(body.textContent, expectedText);
  assert.ok(body.classList.contains('streamed'));
  assert.equal(document.querySelector('[data-transcript-pending]'), null);
  assert.ok(document.querySelector('.response-footer'));
  // A settled reply mounted whole keeps the pretty line breaks.
  act(() => root.render(React.createElement('div')));
  act(() => {
    root.render(
      React.createElement(TranscriptAssistantRow, { item: { ...item, id: 'history', streaming: false }, live: false })
    );
  });
  assert.equal(document.querySelector('.markdown').classList.contains('streamed'), false);
});

test('a failed or stopped turn end settles the Thinking band on the same frame even while busy is still true', async (t) => {
  const { root } = mount(t);
  const prompt = { kind: 'user', id: 'u1', text: 'Run task' };
  const reply = { kind: 'assistant', id: 'a1', text: 'Working on it.' };
  let rows = [];
  function Rows(props) {
    rows = useTranscriptRows({
      identity: props.identity,
      sessionKey: props.identity,
      settledItems: props.items,
      settledRowItems: props.items,
      failedTurnKeys: props.failedTurnKeys ?? [],
      precomputedTurnKeys: null,
      pendingItems: [],
      liveItem: null,
      busy: props.busy,
      commandBusy: false,
      commandActivityVisible: false,
      optimisticActivityStartedAt: 0,
    }).transcriptRows;
    return null;
  }
  const render = (props) => act(async () => root.render(React.createElement(Rows, props)));

  for (const [label, identity, endItem, failedTurnKeys] of [
    ['failed', 'band-failed', { kind: 'turndone', id: 'd-fail', status: 'failed', detail: 'boom' }, ['turn:u1']],
    ['stopped', 'band-stopped', { kind: 'turndone', id: 'd-stop', status: 'cancelled' }, []],
  ]) {
    await render({ identity, items: [prompt, reply], busy: true, failedTurnKeys: [] });
    assert.equal(rows.at(-1)?._tag, 'Thinking', `${label}: Thinking band stands while running`);
    const runningCount = rows.length;

    // Terminal turndone lands while snapshot.busy has not yet cleared to false: no Thinking band under the end.
    await render({ identity, items: [prompt, reply, endItem], busy: true, failedTurnKeys });
    assert.equal(
      rows.some((row) => row._tag === 'Thinking'),
      false,
      `${label}: Thinking band does not stay under the end while busy is still true`
    );
    const endedBusyCount = rows.length;
    assert.equal(endedBusyCount, runningCount, `${label}: end replaces the band in place`);

    // snapshot.busy flips to false on the next frame: row count stays identical.
    await render({ identity, items: [prompt, reply, endItem], busy: false, failedTurnKeys });
    assert.equal(rows.length, endedBusyCount, `${label}: busy clearing drops no row`);
  }
});

async function mountClampingTranscript(
  t,
  { sessionKey, heights, viewportHeight = 700, dockHeight = 0, withDock = false }
) {
  const html = withDock
    ? "<!doctype html><section class='conversation'><div class='transcript-shell'>" +
      "<div class='transcript'><div class='thread'></div></div></div>" +
      "<div class='composer-region'></div></section>"
    : "<!doctype html><div class='transcript'><div class='thread'></div></div>";
  const { dom, restore } = installTestDom(null, {
    html,
    jsdom: { url: 'http://localhost/', pretendToBeVisual: true },
    expose: ['HTMLElement', 'Element', 'Node', 'CustomEvent', 'MutationObserver'],
  });
  const doc = dom.window.document;
  const conversation = doc.querySelector('.conversation');
  const shell = doc.querySelector('.transcript-shell');
  const viewport = doc.querySelector('.transcript');
  const thread = doc.querySelector('.thread');
  const dock = doc.querySelector('.composer-region');
  let currentDockHeight = dockHeight;
  let gesture = false;
  let touch = false;

  const flowRowTops = () => {
    const space = viewport.querySelector('.transcript-virtual-space');
    const tops = new Map();
    if (!space) return { tops, total: 0 };
    const topSpacer =
      Number.parseFloat(space.querySelector('.transcript-virtual-spacer-top')?.style.height || '0') || 0;
    const bottomSpacer =
      Number.parseFloat(space.querySelector('.transcript-virtual-spacer-bottom')?.style.height || '0') || 0;
    let cursor = topSpacer;
    for (const row of space.querySelectorAll('.transcript-virtual-row')) {
      if (row.dataset.pinnedOutside === 'true') {
        tops.set(row, Number.parseFloat(row.style.top || '0') || 0);
      } else {
        tops.set(row, cursor);
        cursor += heights.get(row.dataset?.timelineKey) ?? 0;
      }
    }
    const marginBottom = Number.parseFloat(space.style.marginBottom || '0') || 0;
    return { tops, total: cursor + bottomSpacer + Math.min(0, marginBottom) };
  };
  const spaceTranslateY = () => {
    const match = /translateY\((-?[\d.]+)px\)/.exec(
      viewport.querySelector('.transcript-virtual-space')?.style.transform || ''
    );
    return match ? Number(match[1]) : 0;
  };
  const maxTop = () => Math.max(0, flowRowTops().total - viewportHeight);
  let top = 0;
  const writes = [];
  Object.defineProperties(viewport, {
    clientHeight: { configurable: true, get: () => viewportHeight },
    clientWidth: { configurable: true, get: () => 600 },
    offsetHeight: { configurable: true, get: () => viewportHeight },
    offsetWidth: { configurable: true, get: () => 600 },
    scrollHeight: { configurable: true, get: () => Math.max(viewportHeight, flowRowTops().total) },
    scrollTop: {
      configurable: true,
      get: () => {
        top = Math.max(0, Math.min(top, maxTop()));
        return top;
      },
      set: (value) => {
        const next = Math.max(0, Math.min(Number(value) || 0, maxTop()));
        writes.push(next);
        top = next;
      },
    },
  });
  dom.window.HTMLElement.prototype.getBoundingClientRect = function getBoundingClientRect() {
    if (this === viewport || this === conversation) {
      return { top: 0, bottom: viewportHeight, height: viewportHeight, left: 0, right: 600, width: 600, x: 0, y: 0 };
    }
    if (shell && this === shell) {
      const h = viewportHeight - currentDockHeight;
      return { top: 0, bottom: h, height: h, left: 0, right: 600, width: 600, x: 0, y: 0 };
    }
    if (dock && this === dock) {
      return {
        top: viewportHeight - currentDockHeight,
        bottom: viewportHeight,
        height: currentDockHeight,
        left: 0,
        right: 600,
        width: 600,
        x: 0,
        y: viewportHeight - currentDockHeight,
      };
    }
    if (heights.has(this.dataset?.timelineKey)) {
      const height = heights.get(this.dataset.timelineKey) ?? 0;
      const { tops } = flowRowTops();
      const rowTop = (tops.get(this) ?? 0) - viewport.scrollTop + spaceTranslateY();
      return { top: rowTop, bottom: rowTop + height, height, left: 0, right: 600, width: 600, x: 0, y: rowTop };
    }
    return { top: 0, bottom: 0, height: 0, left: 0, right: 0, width: 0, x: 0, y: 0 };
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
  const previousResizeObserver = globalThis.ResizeObserver;
  globalThis.ResizeObserver = FakeResizeObserver;
  dom.window.ResizeObserver = FakeResizeObserver;

  const [{ createRoot }, { TranscriptList }, { SurfaceActiveContext }, { forgetTranscriptVirtualSnapshot }] =
    await Promise.all([
      import('react-dom/client'),
      import('./TranscriptList.tsx'),
      import('./surface-activity.ts'),
      import('./transcript-virtual-cache.ts'),
    ]);
  const listRoot = createRoot(thread);
  t.after(async () => {
    try {
      await act(async () => listRoot.unmount());
    } finally {
      globalThis.ResizeObserver = previousResizeObserver;
      forgetTranscriptVirtualSnapshot(sessionKey);
      restore();
    }
  });

  const viewportRef = { current: viewport };
  const render = (rows, following = false) =>
    act(async () => {
      listRoot.render(
        React.createElement(
          SurfaceActiveContext.Provider,
          { value: true },
          React.createElement(TranscriptList, {
            sessionKey,
            rows,
            viewport: viewportRef,
            content: { current: null },
            shouldAnchorBottom: following,
            scrollToEndRef: { current: () => {} },
            renderRow: (row) => React.createElement('div', null, row.key),
            markProgrammaticScroll: () => {},
            hasScrollGesture: () => gesture,
            hasTouchScroll: () => touch,
            onSelectionAutoScroll: () => {},
          })
        )
      );
    });
  const deliver = (filter) =>
    act(async () => {
      for (const observer of [...observers]) {
        const entries = [...observer.targets]
          .filter((target) => target.isConnected && (!filter || filter(target)))
          .map((target) => {
            const height =
              target === viewport
                ? viewportHeight
                : target === dock
                  ? currentDockHeight
                  : (heights.get(target.dataset?.timelineKey) ?? 0);
            return {
              target,
              borderBoxSize: [{ blockSize: height, inlineSize: 600 }],
              contentRect: { height, width: 600 },
            };
          });
        if (entries.length) observer.callback(entries, observer);
      }
    });
  const scrollToAndEmit = async (value) => {
    await act(async () => {
      viewport.scrollTop = value;
      viewport.dispatchEvent(new dom.window.Event('scroll'));
    });
    await deliver();
  };
  const rowEl = (key) => viewport.querySelector(`.transcript-virtual-row[data-timeline-key="${key}"]`);
  const rowTop = (key) => rowEl(key)?.getBoundingClientRect().top ?? null;
  const firstInsideKey = () => {
    for (const el of viewport.querySelectorAll('.transcript-virtual-row')) {
      const box = el.getBoundingClientRect();
      if (box.top >= 0 && box.bottom <= viewportHeight) return el.dataset.timelineKey;
    }
    return null;
  };
  const holdFrames = () => {
    const frames = new Map();
    let nextFrame = 0;
    dom.window.requestAnimationFrame = (callback) => {
      frames.set(++nextFrame, callback);
      return nextFrame;
    };
    dom.window.cancelAnimationFrame = (id) => frames.delete(id);
    return () =>
      act(async () => {
        const now = dom.window.performance.now();
        for (const [id, callback] of [...frames]) {
          if (frames.delete(id)) callback(now);
        }
      });
  };
  return {
    viewport,
    writes,
    maxTop,
    deviation: () => -spaceTranslateY() || 0,
    holdFrames,
    render,
    deliver,
    scrollToAndEmit,
    rowEl,
    rowTop,
    firstInsideKey,
    setRawScrollTop: (value) => {
      top = Math.max(0, Math.min(value, maxTop()));
    },
    setGesture: (next) => {
      gesture = next;
    },
    setTouch: (next) => {
      touch = next;
    },
    setDockHeight: (next) => {
      currentDockHeight = next;
    },
  };
}

test('shrinking a row above the reading anchor near the bottom accounts for browser scrollTop clamping without double-compensating', async (t) => {
  const rows = Array.from({ length: 20 }, (_, i) => ({
    _tag: 'TurnGap',
    key: `c1:b${i}`,
    turnKey: `c1:b${i}`,
  }));
  const heights = new Map(rows.map((row, i) => [row.key, i === 0 ? 405 : i === 15 ? 600 : 200]));
  const rig = await mountClampingTranscript(t, { sessionKey: 'clamp-r2a', heights });
  await rig.render(rows, false);
  await rig.deliver();
  // Jump to the tail first so rows near the bottom are mounted and measured.
  await rig.scrollToAndEmit(Number.MAX_SAFE_INTEGER);
  await rig.scrollToAndEmit(Number.MAX_SAFE_INTEGER);
  const initialMax = rig.maxTop();
  assert.equal(initialMax, 3929);

  await rig.scrollToAndEmit(3779);
  const anchorKey = rig.firstInsideKey();
  assert.ok(anchorKey, 'a visible reading anchor is mounted');
  assert.ok(rig.rowEl('c1:b15'), 'shrinking row above the anchor is mounted');
  const anchorTopBefore = rig.rowTop(anchorKey);

  // Shrink b15 600 -> 80 (-520px): maxTop drops 3929 -> 3409, clamping scrollTop 3779 -> 3409 (-370px).
  heights.set('c1:b15', 80);
  assert.equal(rig.maxTop(), 3409);
  await rig.deliver();
  assert.equal(
    rig.viewport.scrollTop,
    3259,
    'compensates only the remaining -150px instead of double-counting to 2889'
  );
  assert.equal(rig.rowTop(anchorKey), anchorTopBefore, 'reading anchor stays at the exact same screen offset');

  // Shrinking a row below the anchor near the bottom clamps scrollTop without a redundant write,
  // and growing it back keeps the clamped position instead of snapping back down.
  await rig.scrollToAndEmit(rig.maxTop() - 40);
  const belowAnchor = rig.firstInsideKey();
  const writesBeforeBelowShrink = rig.writes.length;
  heights.set('c1:b19', 20);
  const clampedAfterBelow = rig.maxTop();
  await rig.deliver();
  assert.equal(rig.viewport.scrollTop, clampedAfterBelow);
  assert.equal(
    rig.writes.length,
    writesBeforeBelowShrink,
    'no redundant scrollTop write when already clamped at maxTop'
  );
  const clampedTop = rig.rowTop(belowAnchor);
  heights.set('c1:b19', 200);
  await rig.deliver();
  assert.equal(rig.viewport.scrollTop, clampedAfterBelow, 'anchor stays at the clamped offset when content grows back');
  assert.equal(rig.rowTop(belowAnchor), clampedTop);

  // When paused right at maxTop and a shrink above is fully absorbed by the clamp (0px screen drift),
  // a subsequent unreported gesture scroll up must not double-compensate the already-absorbed shrink.
  heights.set('c1:b15', 300);
  await rig.deliver();
  await rig.scrollToAndEmit(rig.maxTop());
  const atEnd = rig.viewport.scrollTop;
  heights.set('c1:b15', 150);
  await rig.deliver();
  assert.equal(rig.viewport.scrollTop, atEnd - 150);
  rig.setGesture(true);
  rig.setRawScrollTop(atEnd - 350);
  await rig.deliver();
  assert.equal(rig.viewport.scrollTop, atEnd - 350, 'already-clamped shrink is not applied again under a gesture');
});

test('unreported scroll before its scroll event is never reversed with or without an active gesture', async (t) => {
  const rows = Array.from({ length: 20 }, (_, i) => ({
    _tag: 'TurnGap',
    key: `s1:b${i}`,
    turnKey: `s1:b${i}`,
  }));
  const heights = new Map(rows.map((row) => [row.key, 200]));
  const rig = await mountClampingTranscript(t, { sessionKey: 'unreported-scroll', heights });
  await rig.render(rows, false);
  await rig.deliver();
  await rig.scrollToAndEmit(1000);

  // Active gesture: compositor moves scrollTop before its scroll event arrives, with and without row growth above.
  rig.setGesture(true);
  rig.setRawScrollTop(1400);
  await rig.deliver();
  assert.equal(rig.viewport.scrollTop, 1400, 'downward gesture scroll before scroll event is kept');

  rig.setRawScrollTop(800);
  const aboveKey = 's1:b3';
  assert.ok(rig.rowEl(aboveKey), 'row above the anchor is mounted');
  heights.set(aboveKey, 300);
  await rig.deliver();
  assert.equal(rig.viewport.scrollTop, 900, 'upward gesture scroll is kept while compensating +100px growth above');

  // Idle (no gesture flag): external scrollTop move before its scroll event is also preserved when unclamped.
  rig.setGesture(false);
  await rig.scrollToAndEmit(900);
  rig.setRawScrollTop(1250);
  await rig.deliver();
  assert.equal(rig.viewport.scrollTop, 1250, 'downward idle scroll before scroll event is not reversed');
  rig.setRawScrollTop(600);
  await rig.deliver();
  assert.equal(rig.viewport.scrollTop, 600, 'upward unclamped idle scroll before scroll event is not reversed');
});

test('clamped shrink above the reading anchor during an active gesture does not double-compensate, including with deviation holds', async (t) => {
  const rows = Array.from({ length: 20 }, (_, i) => ({
    _tag: 'TurnGap',
    key: `g1:b${i}`,
    turnKey: `g1:b${i}`,
  }));

  await t.test('native write during gesture without deviation hold', async (st) => {
    const heights = new Map(rows.map((row, i) => [row.key, i === 0 ? 405 : i === 15 ? 600 : 200]));
    const rig = await mountClampingTranscript(st, { sessionKey: 'clamp-gesture-native', heights });
    await rig.render(rows, false);
    await rig.deliver();
    await rig.scrollToAndEmit(Number.MAX_SAFE_INTEGER);
    await rig.scrollToAndEmit(Number.MAX_SAFE_INTEGER);
    assert.equal(rig.maxTop(), 3929);

    await rig.scrollToAndEmit(3779);
    const anchorKey = rig.firstInsideKey();
    const anchorTopBefore = rig.rowTop(anchorKey);
    rig.setGesture(true);
    heights.set('g1:b15', 80);
    assert.equal(rig.maxTop(), 3409);
    await rig.deliver();
    assert.equal(rig.viewport.scrollTop, 3259, 'gesture clamp compensates only -150px, not -520px to 2889');
    assert.equal(rig.rowTop(anchorKey), anchorTopBefore, 'anchor stays at 0px drift during gesture');
  });

  await t.test('wheel-ramp deviation hold starting at held=0', async (st) => {
    const heights = new Map(rows.map((row, i) => [row.key, i === 0 ? 405 : i === 15 ? 600 : 200]));
    const rig = await mountClampingTranscript(st, { sessionKey: 'clamp-gesture-hold', heights });
    await rig.render(rows, false);
    await rig.deliver();
    await rig.scrollToAndEmit(Number.MAX_SAFE_INTEGER);
    await rig.scrollToAndEmit(Number.MAX_SAFE_INTEGER);
    await rig.scrollToAndEmit(3779);
    const anchorKey = rig.firstInsideKey();
    const anchorTopBefore = rig.rowTop(anchorKey);
    const frame = rig.holdFrames();

    rig.setGesture(true);
    rig.setTouch(true);
    const writesBefore = rig.writes.length;
    heights.set('g1:b15', 80);
    await rig.deliver();
    assert.equal(rig.writes.length, writesBefore, 'no scrollTop write lands while held under wheel ramp');
    assert.equal(rig.viewport.scrollTop, 3409);
    assert.equal(rig.deviation(), -150, 'holds only the remaining -150px instead of -520px');
    assert.equal(rig.rowTop(anchorKey), anchorTopBefore, 'anchor stays at 0px drift while held');

    rig.setTouch(false);
    rig.setGesture(false);
    await frame();
    assert.equal(rig.deviation(), 0);
    assert.equal(rig.viewport.scrollTop, 3259, 'lands at 3259 once the deviation hold settles');
    assert.equal(rig.rowTop(anchorKey), anchorTopBefore, 'anchor stays at 0px drift after landing');
  });

  await t.test('existing positive deviation hold (+100px) during clamped shrink', async (st) => {
    const heights = new Map(rows.map((row, i) => [row.key, i === 0 ? 405 : i === 14 ? 100 : i === 15 ? 600 : 200]));
    const rig = await mountClampingTranscript(st, { sessionKey: 'clamp-gesture-pos-hold', heights });
    await rig.render(rows, false);
    await rig.deliver();
    await rig.scrollToAndEmit(Number.MAX_SAFE_INTEGER);
    await rig.scrollToAndEmit(Number.MAX_SAFE_INTEGER);
    assert.equal(rig.maxTop(), 3829);
    await rig.scrollToAndEmit(3679);
    const anchorKey = rig.firstInsideKey();
    const anchorTopBefore = rig.rowTop(anchorKey);
    const frame = rig.holdFrames();

    rig.setGesture(true);
    rig.setTouch(true);
    heights.set('g1:b14', 200);
    await rig.deliver();
    assert.equal(rig.deviation(), 100, 'prior +100px growth is held as positive deviation');
    assert.equal(rig.viewport.scrollTop, 3679);
    assert.equal(rig.maxTop(), 3829, 'negative marginBottom keeps nativeMaxTop aligned with held rows');

    heights.set('g1:b15', 80);
    await rig.deliver();
    assert.equal(rig.viewport.scrollTop, 3309);
    assert.equal(rig.deviation(), -50, 'logical target is 3309 - 50 = 3259 without double-counting held');
    assert.equal(rig.rowTop(anchorKey), anchorTopBefore, 'anchor stays at 0px drift with active positive hold');

    rig.setTouch(false);
    rig.setGesture(false);
    await frame();
    assert.equal(rig.deviation(), 0);
    assert.equal(rig.viewport.scrollTop, 3259);
    assert.equal(rig.rowTop(anchorKey), anchorTopBefore);
  });

  await t.test('same-commit dock growth during gesture preserves shrink clamp', async (st) => {
    const heights = new Map(rows.map((row, i) => [row.key, i === 15 ? 600 : 200]));
    const rig = await mountClampingTranscript(st, {
      sessionKey: 'clamp-gesture-dock-grow',
      heights,
      dockHeight: 112,
      withDock: true,
    });
    await rig.render(rows, false);
    await rig.deliver();
    await rig.scrollToAndEmit(Number.MAX_SAFE_INTEGER);
    await rig.scrollToAndEmit(Number.MAX_SAFE_INTEGER);
    const startTop = rig.maxTop() - 150;
    await rig.scrollToAndEmit(startTop);
    const anchorKey = rig.firstInsideKey();
    const anchorTopBefore = rig.rowTop(anchorKey);

    rig.setGesture(true);
    heights.set('g1:b15', 80);
    rig.setDockHeight(206);
    await rig.render([...rows], false);
    assert.equal(rig.viewport.scrollTop, startTop - 520, 'gesture clamp is captured before spacer extension');
    assert.equal(rig.rowTop(anchorKey), anchorTopBefore);
  });
});
