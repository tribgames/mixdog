import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import { installPhonePaneDom, laneSnapshot } from './test-support/phone-pane-dom.mjs';

// A pane switching to a session whose lane the renderer kept from before it was shown (the Agents surface observed it,
// or a pane showed it earlier). The kept lane is shown only once the host's newest frame of it says it is current.

const ID = 'kept-lane';

const NO_CHANGES = {
  status: 'none',
  supported: true,
  authoritative: true,
  complete: true,
  snapshotKind: 'worktree',
  checkpointId: 'prompt',
  patch: '',
  files: [],
  agents: [],
};

/** The lane kept at generation `revision` from a live frame the host still holds (core-direct/session-states.ts keeps
 *  the last frame it delivered, and `cachedOnly` redelivers it as that record: the same state). */
async function switchToKept(t, { revision = 3, positioned = false } = {}) {
  const pane = await installPhonePaneDom(t, { mobile: false });
  const { PanePresentationContext } = await import('./pane-presentation.ts');
  // Loaded at startup in the app (lazy-widgets.ts): the rows' bodies take their boxes in the commit that shows them.
  await (await import('./markdown-body-loader.ts')).preloadMarkdownBody();
  const store = pane.defaultSessionLaneStore;
  const calls = [];
  pane.dom.window.mixdogDesktop = {
    previewSession: async () => null,
    prefetchSession: () => new Promise(() => {}),
    resyncSessionState: (id, options) => calls.push([id, options]),
    // The dock's reads (the session's changes, its branch): answered, with nothing changed.
    invokeCapability: async () => ({ value: NO_CHANGES }),
  };
  t.after(() => delete pane.dom.window.mixdogDesktop);
  const { snapshot } = laneSnapshot(ID);
  const heldFrame = {
    sessionId: ID,
    frameSource: 'live',
    contentRevision: revision,
    snapshot: positioned ? { ...snapshot, transcriptPositioned: true, transcriptWindowVersion: 1 } : snapshot,
  };
  store.apply(heldFrame);
  store.setShownSessionIds([ID]);
  t.after(() => store.setShownSessionIds([]));
  let ready = 0;
  const presentation = { preparing: true, visit: 1, ready: () => (ready += 1), keep: () => {} };
  await act(async () =>
    pane.root.render(
      React.createElement(
        PanePresentationContext.Provider,
        { value: presentation },
        React.createElement(pane.PaneConversation, pane.props(ID))
      )
    )
  );
  const doc = pane.dom.window.document;
  const apply = (frame) => act(async () => store.apply(frame));
  return {
    store,
    calls,
    ready: () => ready,
    live: () => store.liveSessionIds().has(ID),
    pending: () => Boolean(doc.querySelector('.pane-surface-cover[data-lane-pending]')),
    /** The host answers `cachedOnly` with the frame it holds. */
    redeliver: () => apply({ ...heldFrame }),
    replay: (contentRevision, extra = {}) =>
      apply({ sessionId: ID, frameSource: 'replay', contentRevision, snapshot: { ...snapshot, ...extra } }),
    apply,
  };
}

test('a switch to a kept lane asks for the frame the host holds of it, and waits for it', async (t) => {
  const view = await switchToKept(t);
  assert.deepEqual(view.calls, [[ID, { cachedOnly: true }]], 'the delivered frame is asked for');
  assert.equal(view.live(), false);
  assert.equal(view.ready(), 0, 'the kept lane is not presented as current');
  assert.ok(view.pending(), 'the conversation laid out behind the pane is covered');
  await view.redeliver();
  assert.ok(view.live(), 'the frame the host holds is the kept one: the lane is current');
  assert.equal(view.ready(), 1, 'the pane is handed over in that commit');
  assert.equal(view.pending(), false);
});

test('a switch to a kept lane: reads that arrive late, of its generation or older, leave it waiting', async (t) => {
  const view = await switchToKept(t);
  await view.replay(2);
  assert.equal(view.live(), false, 'an older read says nothing of now');
  await view.replay(3);
  assert.equal(view.live(), false, 'nor does a read of the generation kept, which may be an old one answered late');
  assert.equal(view.ready(), 0);
  assert.ok(view.pending());
  await view.redeliver();
  assert.equal(view.ready(), 1);
});

test('a switch to a kept window after a newer read was seen: nothing of its generation makes it current, the newer frame does', async (t) => {
  const view = await switchToKept(t, { revision: 5, positioned: true });
  // A read of its newest rows, a generation on: not let replace the window, which is now known to be behind.
  await view.replay(6);
  await view.replay(5);
  assert.equal(view.live(), false, 'a late read of the kept generation');
  await view.redeliver();
  assert.equal(view.live(), false, 'the kept frame delivered again');
  assert.equal(view.ready(), 0, 'the kept window is not presented as current');
  assert.ok(view.pending());
  const { snapshot } = laneSnapshot(ID);
  await view.apply({
    sessionId: ID,
    frameSource: 'live',
    contentRevision: 6,
    snapshot: { ...snapshot, transcriptPositioned: true, transcriptWindowVersion: 2 },
  });
  assert.ok(view.live(), 'the subscription frame of the newer generation is current');
  assert.equal(view.ready(), 1);
  assert.equal(view.pending(), false);
});
