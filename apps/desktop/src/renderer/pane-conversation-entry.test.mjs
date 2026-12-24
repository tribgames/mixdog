import { renderCount, resetRenderCount } from './test-support/react-render-count.mjs';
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

/** A search hit opens the session at a record its lane holds no row of. */
async function jumpTo(sessionId, position) {
  const { requestTranscriptJump } = await import('./transcript-jump.ts');
  requestTranscriptJump(sessionId, position);
}

test('a session whose lane frame does not name it: the cover lifts once its rows are placed', async (t) => {
  const id = 'entry-unnamed';
  const view = await showPane(t, id);
  const { sessionId: _unnamed, ...snapshot } = laneSnapshot(id).snapshot;
  await act(async () => view.pane.defaultSessionLaneStore.apply({ sessionId: id, frameSource: 'live', snapshot }));
  await view.settle();
  assert.ok(view.text().includes(`answer ${id}`), 'its rows are in the transcript');
  assert.equal(view.covered(), false, 'and nothing covers them');
  assert.equal(view.retry(), null);
});

test('a pane going to its loading state, nothing of the conversation changed, does not draw the conversation again', async (t) => {
  t.mock.timers.enable({ apis: ['setTimeout'] });
  // The spinner's delay (18-surface-states.css).
  const SWITCH_COVER_DELAY_MS = 400;
  const id = 'entry-pane-only';
  const view = await showPane(t, id, { stuckScroll: true });
  await act(async () => view.pane.defaultSessionLaneStore.apply({ ...laneSnapshot(id), frameSource: 'live' }));
  await view.settle();
  resetRenderCount();
  await act(async () => t.mock.timers.tick(SWITCH_COVER_DELAY_MS));
  await view.settle();
  const { names } = renderCount();
  assert.ok(names.PaneConversation > 0, 'the pane hands over');
  assert.equal(names.Conversation, undefined);
});

test('a jump to a record a window paged by scroll offsets does not hold: the session is shown at its end', async (t) => {
  const id = 'entry-jump-offsets';
  const view = await showPane(t, id);
  const { pendingReaderPlace } = await import('./transcript-list-reader-place.ts');
  await jumpTo(id, 'p:not-held');
  await act(async () => view.pane.defaultSessionLaneStore.apply({ ...laneSnapshot(id), frameSource: 'live' }));
  await view.settle();
  assert.equal(pendingReaderPlace(PANE, id), null, 'the place is not waited on');
  assert.ok(view.text().includes(`answer ${id}`));
  assert.equal(view.covered(), false, 'the conversation is shown');
  assert.equal(view.retry(), null);
});

test('a jump to a record a positioned window does not hold, the session not followed: it is read around, and refused, the session is shown at its end', async (t) => {
  const id = 'entry-jump-unfollowed';
  const moves = [];
  const view = await showPane(t, id, { moves, switched: false });
  await jumpTo(id, 'p:not-held');
  const { snapshot } = laneSnapshot(id);
  await act(async () =>
    view.pane.defaultSessionLaneStore.apply({
      sessionId: id,
      frameSource: 'live',
      snapshot: { ...snapshot, transcriptPositioned: true, transcriptWindowVersion: 1 },
    })
  );
  await view.settle();
  assert.equal(view.pane.defaultSessionLaneStore.liveSessionIds().has(id), false, 'the session is not followed');
  assert.deepEqual(
    moves.filter(([, move]) => move.kind === 'at').map(([session, move]) => [session, move.position]),
    [[id, 'p:not-held']],
    'the rows around the record are asked for'
  );
  assert.ok(view.text().includes(`answer ${id}`));
  assert.equal(view.covered(), false, 'the conversation is shown');
  assert.equal(view.retry(), null);
});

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

test("on a phone, an entry left unshown while the page was hidden has a read's whole bound again from its return", async (t) => {
  t.mock.timers.enable({ apis: ['setTimeout'] });
  const { setRemoteConnectionState, clearRemoteConnectionState } = await import('./remote-connection-state.ts');
  const id = 'entry-away';
  const view = await showPane(t, id, { stuckScroll: true });
  const { document: doc, Event } = view.pane.dom.window;
  const visibility = (state) =>
    act(async () => {
      Object.defineProperty(doc, 'visibilityState', { configurable: true, value: state });
      doc.dispatchEvent(new Event('visibilitychange'));
    });
  t.after(() => clearRemoteConnectionState());
  await act(async () => setRemoteConnectionState('connected'));
  await act(async () => view.pane.defaultSessionLaneStore.apply({ ...laneSnapshot(id), frameSource: 'live' }));
  await view.settle();
  await act(async () => t.mock.timers.tick(TRANSCRIPT_READ_TIMEOUT_MS - 1));
  await visibility('hidden');
  await act(async () => t.mock.timers.tick(TRANSCRIPT_READ_TIMEOUT_MS * 4));
  await view.settle();
  await visibility('visible');
  await act(async () => t.mock.timers.tick(TRANSCRIPT_READ_TIMEOUT_MS - 1));
  await view.settle();
  assert.equal(view.retry(), null);
  await act(async () => t.mock.timers.tick(1));
  await view.settle();
  assert.ok(view.retry(), 'an entry that stalls in front of the reader is told');
});

test("an entry whose reader is never placed (its end pin does not land): past a read's bound the pane offers Retry, and Retry reads the session again", async (t) => {
  t.mock.timers.enable({ apis: ['setTimeout'] });
  const id = 'entry-stalled';
  const reads = [];
  const view = await showPane(t, id, { reads, stuckScroll: true });
  await act(async () => view.pane.defaultSessionLaneStore.apply({ ...laneSnapshot(id), frameSource: 'live' }));
  await view.settle();
  assert.ok(view.covered(), 'the entry is waited on');
  await act(async () => t.mock.timers.tick(TRANSCRIPT_READ_TIMEOUT_MS - 1));
  await view.settle();
  assert.ok(view.covered(), 'within the bound the cover stands');
  assert.equal(view.retry(), null);
  await act(async () => t.mock.timers.tick(1));
  await view.settle();
  assert.ok(view.retry(), 'past it the pane offers Retry');
  assert.equal(view.covered(), false, 'in place of the cover');
  await act(async () => view.retry().click());
  await view.settle();
  assert.deepEqual(reads, [[id, { retry: true }]], 'Retry reads the session again');
  assert.equal(view.retry(), null, 'and waits on the entry anew');
  assert.ok(view.covered());
  await act(async () => t.mock.timers.tick(TRANSCRIPT_READ_TIMEOUT_MS));
  await view.settle();
  assert.ok(view.retry(), 'an attempt that fails again offers Retry again');
  const stages = view.diagnostics.filter((event) => event.stage.startsWith('entry-'));
  assert.deepEqual(
    stages
      .filter((event) =>
        ['entry-start', 'entry-lane', 'entry-unavailable', 'entry-retry', 'entry-visible'].includes(event.stage)
      )
      .map((event) => event.stage),
    ['entry-start', 'entry-lane', 'entry-unavailable', 'entry-retry', 'entry-unavailable']
  );
  assert.equal(
    new Set(stages.map((event) => event.traceId)).size,
    1,
    'one visit across the failed placement and Retry'
  );
});
