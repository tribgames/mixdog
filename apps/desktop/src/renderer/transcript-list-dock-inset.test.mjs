import assert from 'node:assert/strict';
import test from 'node:test';
import { installTestDom } from './test-support/test-dom.mjs';

test('a viewport an earlier list left an inset on is given the inset the dock covers now, none included', async () => {
  const { restore } = installTestDom(null, {
    html:
      "<div id='root'></div><section class='conversation'><div class='transcript-shell'>" +
      "<div class='transcript' style='--transcript-dock-inset: 110px'></div></div></section>",
    jsdom: { url: 'http://localhost/', pretendToBeVisual: true },
    expose: ['Element', 'HTMLElement'],
  });
  try {
    const [React, { createRoot }, { useDockInset, transcriptDockInset }] = await Promise.all([
      import('react'),
      import('react-dom/client'),
      import('./transcript-list-dock-inset.ts'),
    ]);
    const view = document.querySelector('.transcript');
    // The dock is gone: the shell ends where the viewport does.
    const rect = { left: 0, top: 0, right: 600, bottom: 800, width: 600, height: 800 };
    view.getBoundingClientRect = () => rect;
    view.parentElement.getBoundingClientRect = () => rect;
    const instance = { options: { paddingEnd: 24, anchorTo: 'start', followOnAppend: false }, notify() {} };
    let changes = 0;
    function Harness() {
      useDockInset({
        viewport: { current: view },
        spacer: React.useRef(null),
        virtualizerRef: { current: instance },
        bottomInset: React.useRef(0),
        onChange: () => {
          changes += 1;
        },
      });
      return null;
    }
    const root = createRoot(document.getElementById('root'));
    await React.act(async () => root.render(React.createElement(Harness)));
    await React.act(async () => {});
    assert.equal(transcriptDockInset(view), 0, 'the inset left by the earlier list is not kept');
    assert.equal(view.style.getPropertyValue('--transcript-dock-inset'), '0px');
    assert.equal(changes, 0, "the list's own extent did not change");
    await React.act(async () => root.unmount());
  } finally {
    restore();
  }
});

test('TranscriptList syncs dock inset on rowsChanged before pinning, skipping overshoot and same-rows commits', async (t) => {
  const { dom, restore } = installTestDom(null, {
    html:
      "<!doctype html><section class='conversation'><div class='transcript-shell'>" +
      "<div class='transcript'><div class='thread'></div></div></div>" +
      "<div class='composer-region'></div></section>",
    jsdom: { url: 'http://localhost/', pretendToBeVisual: true },
    expose: ['HTMLElement', 'Element', 'Node', 'CustomEvent', 'MutationObserver'],
  });
  const doc = dom.window.document;
  const conversation = doc.querySelector('.conversation');
  const shell = doc.querySelector('.transcript-shell');
  const viewport = doc.querySelector('.transcript');
  const thread = doc.querySelector('.thread');
  const dock = doc.querySelector('.composer-region');
  const viewportHeight = 700;
  let dockHeight = 206;
  const rows = Array.from({ length: 10 }, (_, i) => ({
    _tag: 'TurnGap',
    key: `dk:r${i}`,
    turnKey: `dk:r${i}`,
  }));
  const heights = new Map(rows.map((row) => [row.key, 150]));

  const totalHeight = () => {
    const space = viewport.querySelector('.transcript-virtual-space');
    if (!space) return 0;
    const topSpacer =
      Number.parseFloat(space.querySelector('.transcript-virtual-spacer-top')?.style.height || '0') || 0;
    const bottomSpacer =
      Number.parseFloat(space.querySelector('.transcript-virtual-spacer-bottom')?.style.height || '0') || 0;
    let cursor = topSpacer;
    for (const row of space.querySelectorAll('.transcript-virtual-row')) {
      if (row.dataset.pinnedOutside !== 'true') cursor += heights.get(row.dataset?.timelineKey) ?? 0;
    }
    return cursor + bottomSpacer;
  };
  const maxTop = () => Math.max(0, totalHeight() - viewportHeight);
  let top = 0;
  const writes = [];
  Object.defineProperties(viewport, {
    clientHeight: { configurable: true, get: () => viewportHeight },
    clientWidth: { configurable: true, get: () => 600 },
    offsetHeight: { configurable: true, get: () => viewportHeight },
    offsetWidth: { configurable: true, get: () => 600 },
    scrollHeight: { configurable: true, get: () => Math.max(viewportHeight, totalHeight()) },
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
    if (this === shell) {
      return {
        top: 0,
        bottom: viewportHeight - dockHeight,
        height: viewportHeight - dockHeight,
        left: 0,
        right: 600,
        width: 600,
        x: 0,
        y: 0,
      };
    }
    if (this === dock) {
      return {
        top: viewportHeight - dockHeight,
        bottom: viewportHeight,
        height: dockHeight,
        left: 0,
        right: 600,
        width: 600,
        x: 0,
        y: viewportHeight - dockHeight,
      };
    }
    if (heights.has(this.dataset?.timelineKey)) {
      const space = viewport.querySelector('.transcript-virtual-space');
      let cursor = Number.parseFloat(space?.querySelector('.transcript-virtual-spacer-top')?.style.height || '0') || 0;
      for (const row of space?.querySelectorAll('.transcript-virtual-row') ?? []) {
        if (row === this) break;
        if (row.dataset.pinnedOutside !== 'true') cursor += heights.get(row.dataset?.timelineKey) ?? 0;
      }
      const height = heights.get(this.dataset.timelineKey) ?? 0;
      const rowTop = cursor - viewport.scrollTop;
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

  const [
    React,
    { createRoot },
    { TranscriptList },
    { SurfaceActiveContext },
    { transcriptDockInset },
    { forgetTranscriptVirtualSnapshot },
  ] = await Promise.all([
    import('react'),
    import('react-dom/client'),
    import('./TranscriptList.tsx'),
    import('./surface-activity.ts'),
    import('./transcript-list-dock-inset.ts'),
    import('./transcript-virtual-cache.ts'),
  ]);
  const sessionKey = 'dock-rows-changed-sync';
  const root = createRoot(thread);
  t.after(async () => {
    try {
      await React.act(async () => root.unmount());
    } finally {
      globalThis.ResizeObserver = previousResizeObserver;
      forgetTranscriptVirtualSnapshot(sessionKey);
      restore();
    }
  });

  const viewportRef = { current: viewport };
  const render = (nextRows, following = true) =>
    React.act(async () => {
      root.render(
        React.createElement(
          SurfaceActiveContext.Provider,
          { value: true },
          React.createElement(TranscriptList, {
            sessionKey,
            rows: nextRows,
            viewport: viewportRef,
            content: { current: null },
            shouldAnchorBottom: following,
            scrollToEndRef: { current: () => {} },
            renderRow: (row) => React.createElement('div', null, row.key),
            markProgrammaticScroll: () => {},
            hasScrollGesture: () => false,
            onSelectionAutoScroll: () => {},
          })
        )
      );
    });
  const deliverDock = () =>
    React.act(async () => {
      for (const observer of [...observers]) {
        if (observer.targets.has(dock)) {
          observer.callback(
            [
              {
                target: dock,
                borderBoxSize: [{ blockSize: dockHeight, inlineSize: 600 }],
                contentRect: { height: dockHeight, width: 600 },
              },
            ],
            observer
          );
        }
      }
    });

  await render(rows, true);
  await deliverDock();
  assert.equal(transcriptDockInset(viewport), 206);
  const beforeTop = viewport.scrollTop;
  assert.equal(beforeTop, maxTop());

  // Multiline draft collapses (206 -> 112) in the same commit that appends a new user message (+228px).
  const sent = { _tag: 'TurnGap', key: 'dk:sent', turnKey: 'dk:sent' };
  heights.set(sent.key, 228);
  const nextRows = [...rows, sent];
  dockHeight = 112;
  writes.length = 0;
  await render(nextRows, true);
  const expectedTop = beforeTop + 228 - (206 - 112);
  assert.equal(transcriptDockInset(viewport), 112, 'dock inset updates before paint on rowsChanged');
  assert.deepEqual(
    writes,
    [expectedTop],
    'pins once to the final offset without overshooting via the stale 206px inset'
  );
  assert.equal(viewport.scrollTop, expectedTop);

  // Subsequent ResizeObserver notification for the collapsed dock is a no-op with no second scrollTop write.
  await deliverDock();
  assert.deepEqual(writes, [expectedTop], 'observer pass after rowsChanged does not write scrollTop a second time');

  // A commit with the same rows reference (e.g. non-row-changing streaming update) does not re-sync the dock inset.
  dockHeight = 160;
  writes.length = 0;
  await render(nextRows, false);
  assert.equal(transcriptDockInset(viewport), 112, 'unchanged rows reference leaves dock inset to ResizeObserver');

  // When scrolled up, rowsChanged syncing a shrinking dock preserves the visible reading anchor.
  await React.act(async () => {
    viewport.scrollTop = 400;
    viewport.dispatchEvent(new dom.window.Event('scroll'));
  });
  const anchorEl = viewport.querySelector('.transcript-virtual-row[data-timeline-key="dk:r3"]');
  const anchorTopBefore = anchorEl.getBoundingClientRect().top;
  dockHeight = 100;
  writes.length = 0;
  await render([...nextRows], false);
  assert.equal(transcriptDockInset(viewport), 100);
  assert.deepEqual(writes, [], 'scrolled-up anchor needs no scrollTop write when dock shrinks');
  assert.equal(anchorEl.getBoundingClientRect().top, anchorTopBefore);
});
