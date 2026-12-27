import { renderCount, resetRenderCount } from './test-support/react-render-count.mjs';
import test, { after } from 'node:test';
import assert from 'node:assert/strict';

import React, { act } from 'react';
import { createRoot } from 'react-dom/client';
import { installTestDom } from './test-support/test-dom.mjs';

import { preloadSyncMarkdownParser } from './markdown-worker-client';
import { preloadMarkdownBody } from './markdown-body-loader';
import { PAGE_FANOUT, PAGE_LEVELS } from './markdown-document';
import { MarkdownResponse } from './MarkdownResponse';
import { markdownWorkCounts, resetMarkdownWorkCounts } from './markdown-work-counts';

// jsdom lays nothing out: the observer never reports, but parking keeps its
// books for every block as in the app.
class QuietIntersectionObserver {
  observe() {}
  unobserve() {}
  disconnect() {}
  takeRecords() {
    return [];
  }
}

const ROW =
  '<!doctype html><html><body><div id="scroller" style="overflow-y: auto; height: 600px"></div></body></html>';

const { dom, restore } = installTestDom(null, {
  html: ROW,
  jsdom: { url: 'http://localhost/' },
  expose: ['MutationObserver', 'getComputedStyle', 'Element', 'Node', 'HTMLElement'],
  globals: { IntersectionObserver: QuietIntersectionObserver },
});
after(() => restore());
await preloadMarkdownBody();
await preloadSyncMarkdownParser();

/** What one update of a live reply from `before` to `after` costs: what React
 *  rendered and visited, the block boundaries the splitter looked at, and the
 *  block entries parking looked at. */
async function workOfOneUpdate(before, after) {
  const scroller = dom.window.document.getElementById('scroller');
  const host = dom.window.document.createElement('div');
  host.className = 'transcript-virtual-row';
  host.id = 'root';
  scroller.replaceChildren(host);
  const root = createRoot(host);
  const realNow = performance.now.bind(performance);
  performance.now = () => 0;
  try {
    const render = (text) =>
      act(async () => root.render(React.createElement(MarkdownResponse, { text, streaming: true })));
    resetMarkdownWorkCounts();
    await render(before);
    // Drain any microtask work queued by the initial attach (parking sync, async parse).
    await act(async () => {});
    assert.equal(dom.window.document.querySelector('[data-transcript-pending]'), null, 'initial reply settled');
    const joined = { ...markdownWorkCounts };
    resetRenderCount();
    resetMarkdownWorkCounts();
    await render(after);
    await act(async () => {});
    assert.equal(dom.window.document.querySelector('[data-transcript-pending]'), null, 'updated reply settled');
    const blocks = dom.window.document.querySelectorAll('[data-md-unit]').length;
    const textContent = host.textContent ?? '';
    return { ...renderCount(), ...markdownWorkCounts, joined, blocks, textContent };
  } finally {
    performance.now = realNow;
    await act(async () => root.unmount());
    host.remove();
  }
}

const paragraphs = (count) => Array.from({ length: count }, (_, index) => `Paragraph ${index}.`).join('\n\n');

/** The same update behind a short and a long complete prefix costs the same. */
function sameWork(short, long, label) {
  assert.ok(short.commits > 0 && short.rendered > 0, `${label}: the update was committed (${JSON.stringify(short)})`);
  assert.ok(long.blocks > short.blocks, `${label}: the long reply has more blocks (${long.blocks} / ${short.blocks})`);
  assert.deepEqual(long.names, short.names, `${label}: the same components rendered, pages included`);
  assert.equal(long.rendered, short.rendered, `${label}: rendered`);
  // Each page on the last path holds at most PAGE_FANOUT items.
  assert.ok(
    long.reconciled - short.reconciled <= PAGE_FANOUT * PAGE_LEVELS,
    `${label}: visited ${long.reconciled} fibers against ${short.reconciled}`
  );
  assert.equal(long.splitterBoundaries, short.splitterBoundaries, `${label}: splitter boundaries`);
  assert.equal(long.parkingEntries, short.parkingEntries, `${label}: parking entries`);
}

// Behind 40 and behind 3,112 complete paragraphs (three more full pages of
// pages).
const SHORT = 40;
const LONG = 40 + 3 * PAGE_FANOUT * PAGE_FANOUT;

test('a word added to a live reply costs the same however much of it is complete', async () => {
  const update = (count) => workOfOneUpdate(`${paragraphs(count)}\n\nTail`, `${paragraphs(count)}\n\nTail grows`);
  const short = await update(SHORT);
  const long = await update(LONG);
  sameWork(short, long, 'a word');
  assert.ok(
    long.joined.parkingEntries >= LONG,
    `parking took in every block as it attached (${long.joined.parkingEntries})`
  );
  assert.ok(long.parkingEntries > 0, 'parking was told of the changed block');
});
