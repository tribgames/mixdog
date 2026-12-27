import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import { installPhonePaneDom, laneSnapshot } from './test-support/phone-pane-dom.mjs';
import { TRANSCRIPT_READ_TIMEOUT_MS } from '../shared/transcript-read-policy.ts';

// A pane showing a session through the real PaneConversation: what its transcript viewport shows once the session's
// lane is in hand, and what it offers when its entry is never shown.

const PANE = 'pane-entry';
/** `switched`: the pane switches to the session (its presentation is prepared and the session shown); else the
 *  conversation is put up as it is, the session not shown in a pane. `stuckScroll`: the viewport takes no scroll. */
async function showPane(t, sessionId, { reads = [], moves = [], switched = true, stuckScroll = false } = {}) {
  const pane = await installPhonePaneDom(t, { mobile: false });
  const diagnostics = [];
  const { PanePresentationContext } = await import('./pane-presentation.ts');
  const { PaneKeyContext } = await import('./pane-key-context.ts');
  const { voidReaderPlace } = await import('./transcript-list-reader-place.ts');
  await (await import('./markdown-body-loader.ts')).preloadMarkdownBody();
  t.after(() => voidReaderPlace(PANE, sessionId));
  if (stuckScroll) {
    Object.defineProperty(pane.dom.window.HTMLElement.prototype, 'scrollTop', {
      configurable: true,
      get: () => 0,
      set() {},
    });
  }
  pane.dom.window.mixdogDesktop = {
    rendererDiagnostic: (entry) => diagnostics.push(entry),
    prefetchSession: (id, _limit, _trace, options) => {
      reads.push([id, options ?? null]);
      return new Promise(() => {});
    },
    // The core refuses a window move of a thread it does not follow.
    moveTranscriptWindow: async (id, move) => {
      moves.push([id, move]);
      return false;
    },
  };
  t.after(() => delete pane.dom.window.mixdogDesktop);
  if (switched) {
    pane.defaultSessionLaneStore.setShownSessionIds([sessionId]);
    t.after(() => pane.defaultSessionLaneStore.setShownSessionIds([]));
  }
  const conversation = React.createElement(pane.PaneConversation, pane.props(sessionId));
  const presentation = { preparing: true, visit: 1, ready: () => {}, keep: () => {} };
  await act(async () =>
    pane.root.render(
      React.createElement(
        PaneKeyContext.Provider,
        { value: PANE },
        switched
          ? React.createElement(PanePresentationContext.Provider, { value: presentation }, conversation)
          : conversation
      )
    )
  );
  const doc = pane.dom.window.document;
  return {
    pane,
    diagnostics,
    /** Animation frames and the tasks between them until nothing is left to run. */
    async settle() {
      for (let round = 0; round < 20; round += 1) {
        await act(async () => {
          await new Promise((resolve) => setImmediate(resolve));
          for (const [id, callback] of [...pane.frames]) {
            pane.frames.delete(id);
            callback(performance.now());
          }
        });
      }
    },
    covered: () => Boolean(doc.querySelector('.pane-surface-cover:not(.session-unavailable)')),
    retry: () => doc.querySelector('.session-unavailable button'),
    text: () => doc.querySelector('.transcript')?.textContent ?? '',
  };
}

test("a visit entered with no rows, whose first rows the reveal then keeps hidden: past a read's bound the cover offers Retry, and Retry reads the session again", async (t) => {
  t.mock.timers.enable({ apis: ['setTimeout'] });
  const id = 'entry-rowless-then-hidden';
  const reads = [];
  const view = await showPane(t, id, { reads, stuckScroll: true });
  await act(async () =>
    view.pane.defaultSessionLaneStore.apply({
      sessionId: id,
      frameSource: 'live',
      snapshot: { sessionId: id, items: [] },
    })
  );
  await view.settle();
  assert.equal(view.covered(), false, 'entered with no rows to show');
  // Its first rows: their end pin never lands, so the reveal keeps them hidden under the cover.
  await act(async () => view.pane.defaultSessionLaneStore.apply({ ...laneSnapshot(id), frameSource: 'live' }));
  await view.settle();
  await act(async () => t.mock.timers.tick(TRANSCRIPT_READ_TIMEOUT_MS - 1));
  await view.settle();
  // The cover comes back past its grace (PaneSurfaceGate.tsx SURFACE_HOLD_GRACE_MS).
  assert.ok(view.covered(), 'the rows are hidden under the cover');
  assert.equal(view.retry(), null, 'within the bound');
  await act(async () => t.mock.timers.tick(1));
  await view.settle();
  assert.ok(view.retry(), 'past it the pane offers Retry');
  await act(async () => view.retry().click());
  await view.settle();
  assert.deepEqual(reads, [[id, { retry: true }]], 'Retry reads the session again');
});
