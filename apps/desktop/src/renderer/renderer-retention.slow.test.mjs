import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import { installPhonePaneDom } from './test-support/phone-pane-dom.mjs';

// Opens and closes conversations in a pane (a tab) and under a reader scope (an agent panel), then reads what each
// renderer store still holds for them.

const CYCLES = 20;
const PASTE_TOKEN = '[Pasted text #1 +40 lines]';
const pasteText = Array.from({ length: 40 }, (_, line) => `pasted line ${line} `.repeat(4)).join('\n');

function transcript(sessionId) {
  const items = [];
  for (let turn = 0; turn < 30; turn += 1) {
    const paste = turn % 5 === 4;
    items.push({
      kind: 'user',
      id: `${sessionId}-u${turn}`,
      text: paste ? `look at this ${PASTE_TOKEN}` : `question ${turn} of ${sessionId}`,
      ...(paste ? { attachments: [{ id: `att-${turn}`, name: 'Pasted text', kind: 'text' }] } : {}),
    });
    items.push({
      kind: 'tool',
      id: `${sessionId}-t${turn}`,
      name: 'shell',
      args: { command: `ls out/${turn}` },
      result: `file-${turn}.txt\n`.repeat(20),
    });
    items.push({
      kind: 'assistant',
      id: `${sessionId}-a${turn}`,
      text: `## Answer ${turn}\n\n${'Some **markdown** with `code` and a [link](https://example.com). '.repeat(12)}\n\n- one\n- two\n`,
    });
  }
  return items;
}

const pasteItem = (turn) => ({
  kind: 'user',
  id: `probe-u${turn}`,
  text: `look at this ${PASTE_TOKEN}`,
  attachments: [{ id: `att-${turn}`, name: 'Pasted text', kind: 'text' }],
});

async function measureCycles(t) {
  const pane = await installPhonePaneDom(t, { mobile: false });
  const win = pane.dom.window;
  const doc = win.document;
  const net = { window: 0, document: 0 };
  for (const [target, name] of [
    [win, 'window'],
    [doc, 'document'],
  ]) {
    const add = target.addEventListener.bind(target);
    const remove = target.removeEventListener.bind(target);
    const held = new Set();
    target.addEventListener = (type, listener, options) => {
      const key = `${type}`;
      if (!held.has(listener)) {
        held.add(listener);
        net[name] += 1;
      }
      return add(key, listener, options);
    };
    target.removeEventListener = (type, listener, options) => {
      if (held.delete(listener)) net[name] -= 1;
      return remove(type, listener, options);
    };
  }
  const encoded = Buffer.from(pasteText).toString('base64');
  win.mixdogDesktop = {
    prefetchSession: () => new Promise(() => {}),
    invokeCapability: async () => ({
      value: { supported: true, authoritative: true, snapshotKind: 'worktree', patch: '', files: [], agents: [] },
    }),
    readSessionAttachment: async () => ({ dataUrl: `data:text/plain;base64,${encoded}` }),
  };
  t.after(() => {
    delete win.mixdogDesktop;
  });
  await (await import('./markdown-body-loader.ts')).preloadMarkdownBody();
  const { useVisibleSessions, isVisibleSession } = await import('./use-visible-sessions.ts');
  const { ReaderPlaceScope, readerPlaceCount } = await import('./transcript-list-reader-place.ts');
  const { sentPastedTexts } = await import('./transcript-attachments.tsx');
  const { totalBudgetedChars } = await import('./renderer-cache-budget.ts');
  const { useReplyStyle } = await import('./reply-style-store.ts');
  const store = pane.defaultSessionLaneStore;
  const settle = async () => {
    for (let round = 0; round < 12; round += 1) {
      await act(async () => {
        await new Promise((resolve) => setImmediate(resolve));
        for (const [id, callback] of [...pane.frames]) {
          pane.frames.delete(id);
          callback(performance.now());
        }
      });
    }
  };
  function Open({ sessionId, panel }) {
    useVisibleSessions([sessionId]);
    const conversation = pane.element(sessionId);
    return panel
      ? React.createElement(ReaderPlaceScope, { session: sessionId, shown: true }, conversation)
      : conversation;
  }
  // The reply style is heard once for the whole app, from the first conversation on.
  const Style = () => {
    useReplyStyle();
    return null;
  };
  await act(async () => pane.root.render(React.createElement(Style)));
  await act(async () => pane.root.render(null));
  const baseline = { ...net };
  const sessions = [];
  for (let cycle = 0; cycle < CYCLES; cycle += 1) {
    const sessionId = `retained-${cycle}`;
    sessions.push(sessionId);
    store.apply({ sessionId, snapshot: { sessionId, items: transcript(sessionId) }, frameSource: 'live' });
    await act(async () => pane.root.render(React.createElement(Open, { sessionId, panel: cycle % 2 === 1 })));
    await settle();
    const shown = doc.querySelector('.transcript')?.textContent ?? '';
    assert.ok(shown.includes('Answer 29'), `shown: ${shown.slice(0, 200)}`);
    await act(async () => pane.root.render(null));
    await settle();
  }
  const stats = store.stats();
  store.evictInactive();
  return {
    lanePinned: store.stats().entries,
    laneEntries: stats.entries,
    laneBytes: stats.estimatedBytes,
    laneSubscribed: stats.subscribedSessions,
    laneNotificationKeys: stats.notificationKeys,
    shownIds: sessions.filter(isVisibleSession).length,
    readerPlaces: readerPlaceCount(),
    storedPasteSessions: sessions.filter((sessionId) => sentPastedTexts(pasteItem(29), sessionId)[0] !== undefined)
      .length,
    budgetedChars: totalBudgetedChars(),
    windowListeners: net.window - baseline.window,
    documentListeners: net.document - baseline.document,
    pendingFrames: pane.frames.size,
  };
}

test(`after ${CYCLES} conversations opened and closed, what the renderer still holds`, async (t) => {
  const held = await measureCycles(t);
  const report = JSON.stringify(held);
  // A closed conversation's lane is the lane cache's to let go: nothing pins it.
  assert.equal(held.lanePinned, 0, report);
  assert.equal(held.laneSubscribed, 0, report);
  assert.equal(held.laneNotificationKeys, 0, report);
  assert.equal(held.shownIds, 0, report);
  assert.equal(held.readerPlaces, 0, report);
  assert.equal(held.windowListeners, 0, report);
  assert.equal(held.documentListeners, 0, report);
  assert.equal(held.pendingFrames, 0, report);
});
