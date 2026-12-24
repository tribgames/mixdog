import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import { installPhonePaneDom, laneSnapshot } from './test-support/phone-pane-dom.mjs';

// A sidebar click through the real session-open hook into the real
// PaneConversation. Commits are recorded in a layout effect, so each entry is
// what the DOM holds when that commit lands, never a render.

async function clickScenario(t, { mobile, warm }) {
  const pane = await installPhonePaneDom(t, { mobile });
  const { flushSync } = await import('react-dom');
  const { useAppSessionOpen } = await import('./app-shell-session-open.ts');
  // The app loads the renderer once it starts (useTranscriptRendererPreload).
  await (await import('./markdown-body-loader.ts')).preloadMarkdownBody();
  const doc = pane.dom.window.document;
  pane.defaultSessionLaneStore.apply(laneSnapshot('a'));
  if (warm) pane.defaultSessionLaneStore.apply(laneSnapshot('b'));
  pane.dom.window.mixdogDesktop = {
    prefetchSession: () => new Promise(() => {}),
    // The island's entry read: an empty review, answered at once.
    invokeCapability: async () => ({
      value: { supported: true, authoritative: true, snapshotKind: 'worktree', patch: '', files: [], agents: [] },
    }),
  };
  t.after(() => {
    delete pane.dom.window.mixdogDesktop;
  });
  // One animation frame: every callback queued before it, in order.
  const runFrames = () =>
    act(async () => {
      for (const [id, callback] of [...pane.frames]) {
        pane.frames.delete(id);
        callback(performance.now());
      }
    });
  const commits = [];
  let recording = false;
  // What the DOM holds when a commit lands: rows count as painted only when
  // nothing covers or hides them.
  const snapshotOf = (source, selected) => {
    const log = doc.querySelector('.transcript');
    const text = log?.textContent ?? '';
    const cover = Boolean(doc.querySelector('.pane-surface-cover'));
    const shown = Boolean(log) && !cover && log.style.visibility !== 'hidden';
    return {
      source,
      selected,
      hidden: Boolean(log) && log.style.visibility === 'hidden',
      empty: Boolean(log) && !cover && log.style.visibility !== 'hidden' && text === '',
      outgoingRows: shown && text.includes('answer a'),
      incomingRows: shown && text.includes('answer b'),
      cover,
    };
  };
  const record = (source, selected) => {
    if (recording) commits.push(snapshotOf(source, selected));
  };
  const handle = {};
  function Harness() {
    const [selected, setSelected] = React.useState('a');
    const [, setStrip] = React.useState('a');
    const [, setRequested] = React.useState('');
    const navigationEpoch = React.useRef(0);
    const { openSession } = useAppSessionOpen({
      navigationEpoch,
      closeSidebarForNavigation() {},
      setRequestedSessionId: setRequested,
      sessions: [],
      tabs: [],
      finishPendingConversationHandoff() {},
      activateSelection: (selection) => setSelected(selection.id),
      // The previous implementation's urgent tab announcement; ignored once removed.
      announceOpen: (selection) => setStrip(selection.id),
    });
    handle.openSession = openSession;
    handle.select = setSelected;
    React.useLayoutEffect(() => record('harness', selected));
    // Every commit inside the pane, including its own state updates, not only
    // the ones the harness drives.
    return React.createElement(
      React.Profiler,
      { id: 'pane', onRender: () => record('pane', selected) },
      React.createElement(pane.PaneConversation, pane.props(selected))
    );
  }
  await act(async () => pane.root.render(React.createElement(Harness)));
  assert.ok(doc.querySelector('.transcript')?.textContent.includes('answer a'), 'the outgoing session is painted');
  if (warm) {
    // A warm session was shown before: visit it, then come back to the outgoing one.
    const settle = async (expected) => {
      for (let round = 0; round < 30; round += 1) {
        await new Promise((resolve) => setImmediate(resolve));
        await runFrames();
        const log = doc.querySelector('.transcript');
        const painted =
          Boolean(log) &&
          !doc.querySelector('.pane-surface-cover') &&
          log.style.visibility !== 'hidden' &&
          (log.textContent ?? '').includes(expected);
        if (painted && pane.frames.size === 0) break;
      }
    };
    await act(async () => handle.select('b'));
    await settle('answer b');
    await act(async () => handle.select('a'));
    await settle('answer a');
    assert.ok(doc.querySelector('.transcript')?.textContent.includes('answer a'), 'back on the outgoing session');
  }
  recording = true;
  await act(async () => {
    flushSync(() => {
      void handle.openSession('b');
    });
  });
  // The first frame: the animation-frame work that runs before the first paint.
  await runFrames();
  return Object.assign(commits, { firstFrame: snapshotOf('frame', 'b') });
}

for (const mobile of [false, true]) {
  const surface = mobile ? 'phone' : 'PC';
  test(`${surface}: a warm sidebar click paints the incoming rows in its first commit and never the outgoing ones`, async (t) => {
    const commits = await clickScenario(t, { mobile, warm: true });
    assert.ok(commits.length > 0, 'the click committed');
    assert.ok(
      commits.some((entry) => entry.source === 'pane'),
      "the pane's own commits are observed"
    );
    // A session shown before is never covered, never paints the outgoing rows
    // and never paints an empty transcript: its rows are either shown or the
    // transcript is held hidden until its frame reveals them.
    assert.ok(
      commits.every((entry) => !entry.cover),
      `no commit covers it: ${JSON.stringify(commits)}`
    );
    assert.ok(
      commits.every((entry) => !entry.outgoingRows),
      `commits: ${JSON.stringify(commits)}`
    );
    assert.ok(
      commits.every((entry) => !entry.empty),
      `no visible empty transcript: ${JSON.stringify(commits)}`
    );
    assert.ok(
      commits.every((entry) => entry.incomingRows || entry.hidden),
      `every commit shows the incoming rows or holds the transcript hidden: ${JSON.stringify(commits)}`
    );
    // And the first frame paints the incoming rows, uncovered.
    assert.ok(
      commits.firstFrame.incomingRows && !commits.firstFrame.cover,
      `first frame: ${JSON.stringify(commits.firstFrame)}`
    );
  });
  test(`${surface}: a cold sidebar click covers the incoming shell in its first commit, never showing the outgoing rows`, async (t) => {
    const commits = await clickScenario(t, { mobile, warm: false });
    assert.ok(commits.length > 0, 'the click committed');
    assert.ok(commits[0].cover, `first commit: ${JSON.stringify(commits[0])}`);
    assert.ok(
      commits.every((entry) => !entry.outgoingRows),
      `commits: ${JSON.stringify(commits)}`
    );
  });
}

test('a reused pane lets the outgoing full snapshot go once its cold handoff ends', {
  skip: typeof globalThis.gc !== 'function' && 'requires node --expose-gc (globalThis.gc is not exposed)',
}, async (t) => {
  const pane = await installPhonePaneDom(t, { mobile: false });
  const store = pane.defaultSessionLaneStore;
  const doc = pane.dom.window.document;
  pane.dom.window.mixdogDesktop = { prefetchSession: () => new Promise(() => {}) };
  t.after(() => {
    delete pane.dom.window.mixdogDesktop;
  });
  const settle = async () => {
    for (let round = 0; round < 10; round += 1) {
      await act(async () => {
        await new Promise((resolve) => setTimeout(resolve, 0));
        for (const [id, callback] of [...pane.frames]) {
          pane.frames.delete(id);
          callback(performance.now());
        }
      });
    }
  };
  const transcript = () => doc.querySelector('.transcript')?.textContent ?? '';
  store.apply(laneSnapshot('a'));
  // Work the renders left behind (a deferred update, a pending read) may hold the snapshot a while longer, so its
  // release is what V8 reports once it collects it, not what a fixed number of collections happened to find.
  let released = false;
  const finalized = new FinalizationRegistry(() => {
    released = true;
  });
  const registration = {};
  finalized.register(store.get('a'), 'outgoing', registration);
  await act(async () => pane.root.render(pane.element('a')));
  await settle();
  assert.ok(transcript().includes('answer a'), 'the outgoing session is painted');
  // The incoming lane is cold: the pane keeps presenting the outgoing session.
  await act(async () => pane.root.render(pane.element('b')));
  await settle();
  assert.ok(transcript().includes('answer a'), 'the outgoing view stays while the incoming lane is cold');
  await act(async () => store.apply(laneSnapshot('b')));
  await settle();
  assert.ok(transcript().includes('answer b'), 'the handoff ended on the incoming session');
  // The pane re-renders twice more so neither React tree still carries the
  // outgoing props; the lane cache gives up the unsubscribed outgoing lane.
  await act(async () => pane.root.render(pane.element('b')));
  await act(async () => pane.root.render(pane.element('b')));
  store.evictInactive();
  assert.equal(store.get('a'), null, 'only the pane can still hold the outgoing snapshot');
  const deadline = Date.now() + 30_000;
  while (!released) {
    assert.ok(Date.now() < deadline, 'the finished handoff no longer holds the outgoing snapshot');
    await new Promise((resolve) => setTimeout(resolve, 0));
    globalThis.gc();
  }
  // Keeps the registry reachable through the wait: one collected first would never report the release.
  finalized.unregister(registration);
});

test('PC: a pane switching to a session whose lane is not read keeps the conversation it shows until the lane lands', async (t) => {
  const pane = await installPhonePaneDom(t, { mobile: false });
  const { PanePresentationContext } = await import('./pane-presentation.ts');
  pane.dom.window.mixdogDesktop = { prefetchSession: () => new Promise(() => {}) };
  t.after(() => {
    delete pane.dom.window.mixdogDesktop;
  });
  const sessionId = 'cold-lane-hold';
  pane.defaultSessionLaneStore.setShownSessionIds([sessionId]);
  t.after(() => pane.defaultSessionLaneStore.setShownSessionIds([]));
  let ready = 0;
  const presentation = { preparing: true, visit: 1, ready: () => (ready += 1), keep: () => {} };
  await act(async () =>
    pane.root.render(
      React.createElement(
        PanePresentationContext.Provider,
        { value: presentation },
        React.createElement(pane.PaneConversation, pane.props(sessionId))
      )
    )
  );
  await act(async () => {
    for (const [id, callback] of [...pane.frames]) {
      pane.frames.delete(id);
      callback(performance.now());
    }
  });
  assert.equal(ready, 0, 'the pane is not handed over while the lane is read');
  assert.ok(
    pane.dom.window.document.querySelector('.pane-surface-cover[data-lane-pending]'),
    'the conversation laid out behind the pane is covered whole'
  );
  await act(async () => pane.defaultSessionLaneStore.apply({ ...laneSnapshot(sessionId), frameSource: 'live' }));
  assert.equal(ready, 1, 'the pane is handed over in the commit the lane lands');
});

test('PC: a cold handover is not held for contextStatus; the real rail portal paints the prefetched breakdown once it settles, through split leases and compaction retargets, and no handover timer is armed', async (t) => {
  const pane = await installPhonePaneDom(t, { mobile: false });
  const { flushSync } = await import('react-dom');
  const { PanePresentationContext } = await import('./pane-presentation.ts');
  const { SurfaceActiveContext } = await import('./surface-activity.ts');
  const { PaneHandOverContext, publishSessionRailSlot } = await import('./session-rail-layout.ts');
  const { SESSION_RAIL_FOLDS_KEY } = await import('./session-rail-folds.ts');
  const { SessionRailCard } = await import('./SessionRailCard.tsx');
  await import('./SessionRail.tsx');
  await (await import('./markdown-body-loader.ts')).preloadMarkdownBody();

  const noop = () => {};
  const win = pane.dom.window;
  win.HTMLElement.prototype.scrollIntoView ??= noop;
  win.HTMLElement.prototype.attachEvent ??= noop;
  win.HTMLElement.prototype.detachEvent ??= noop;
  const origComputedStyle = globalThis.getComputedStyle;
  globalThis.getComputedStyle = win.getComputedStyle.bind(win);
  t.after(() => {
    globalThis.getComputedStyle = origComputedStyle;
  });

  const contextRequests = [];
  const resolversBySession = new Map();
  win.mixdogDesktop = {
    rendererDiagnostic: noop,
    listProviderModels: async () => [],
    sessionStreamPosition: async () => ({ epoch: 'unfed', seq: 1, order: 1 }),
    prefetchSession: () => new Promise(() => {}),
    invokeCapability: (request) => {
      if (request.capability === 'contextStatus') {
        contextRequests.push(request.sessionId);
        return new Promise((resolve) => {
          const queue = resolversBySession.get(request.sessionId) ?? [];
          queue.push(resolve);
          resolversBySession.set(request.sessionId, queue);
        });
      }
      return Promise.resolve({
        value: { supported: true, authoritative: true, snapshotKind: 'worktree', patch: '', files: [], agents: [] },
      });
    },
  };
  t.after(() => {
    delete win.mixdogDesktop;
  });

  const resolveNextContext = async (sessionId, value) => {
    const queue = resolversBySession.get(sessionId);
    assert.ok(queue?.length, `expected pending contextStatus IPC for ${sessionId}`);
    await act(async () => {
      queue.shift()({ value });
      await Promise.resolve();
    });
  };

  const runFrames = () =>
    act(async () => {
      for (let round = 0; round < 6 && pane.frames.size; round += 1) {
        const due = [...pane.frames.values()];
        pane.frames.clear();
        for (const cb of due) cb(performance.now());
      }
    });

  const laneOf = (sessionId, tokens = 40000, source = 'last_api_request', extra = {}) => ({
    sessionId,
    frameSource: 'live',
    snapshot: {
      sessionId,
      contextTokens: 200000,
      stats: { currentContextTokens: tokens, currentContextSource: source },
      items: [
        { kind: 'user', id: 'u', text: `question ${sessionId}` },
        { kind: 'assistant', id: 'r', text: `answer ${sessionId}` },
      ],
      ...extra,
    },
  });

  // 1. Real portal handover: PaneConversation stays mounted beside SessionRailCard; handover commit paints filled Context with 1 IPC.
  const leafA = 'pane-ctx-real-a';
  const sidA = 'cold-ctx-portal-a';
  pane.defaultSessionLaneStore.setShownSessionIds([sidA]);
  t.after(() => pane.defaultSessionLaneStore.setShownSessionIds([]));
  pane.defaultSessionLaneStore.apply(laneOf(sidA, 40000));
  let readyA = 0;
  const renderPortalPane = (leafId, sessionId, preparing, onReady, visit = 1) =>
    React.createElement(
      'div',
      { key: leafId, 'data-pane': leafId },
      React.createElement(SessionRailCard, { leafId, sessionId, draftId: '', width: 400, reserve: 0 }),
      React.createElement(
        SurfaceActiveContext.Provider,
        { value: true },
        React.createElement(
          PanePresentationContext.Provider,
          { value: { preparing, visit, ready: onReady, keep: noop } },
          React.createElement(
            PaneHandOverContext.Provider,
            { value: preparing ? 'incoming' : null },
            React.createElement(pane.PaneConversation, {
              ...pane.props(sessionId),
              paneLeafId: leafId,
              surfaceVisible: true,
            })
          )
        )
      )
    );

  await act(async () => pane.root.render(renderPortalPane(leafA, sidA, true, () => (readyA += 1))));
  await runFrames();
  assert.equal(contextRequests.filter((id) => id === sidA).length, 1, 'prefetch fired once');
  assert.equal(readyA, 1, 'handover is not held while the cold contextStatus prefetch is in flight');
  assert.equal(
    win.document.querySelector(`[data-pane="${leafA}"] .session-rail-body [data-category="context"]`),
    null,
    'rail stays unmounted while incoming pane is preparing'
  );

  await resolveNextContext(sidA, {
    usedTokens: 40000,
    usedSource: 'last_api_request',
    messages: { semantic: { system: { tokens: 10000 }, chat: { tokens: 30000 } } },
  });
  assert.equal(readyA, 1, 'its settling hands nothing over again');

  // Handover commit flips preparing -> false and incoming -> null in place: inspect immediately after flushSync.
  let firstCommitParts = 0;
  let firstCommitHeldBar = false;
  await act(async () => {
    flushSync(() => {
      pane.root.render(renderPortalPane(leafA, sidA, false, () => (readyA += 1)));
    });
    const rail = win.document.querySelector(`[data-pane="${leafA}"] .session-rail-body`);
    firstCommitParts = rail?.querySelectorAll('[data-category="context"] .session-rail-part').length ?? 0;
    firstCommitHeldBar = Boolean(rail?.querySelector('[data-category="context"] .session-rail-meter-held'));
  });
  assert.equal(firstCommitParts, 2, 'first visible handover commit paints all breakdown rows');
  assert.equal(firstCommitHeldBar, true, 'first visible handover commit paints colored meter segments');
  assert.equal(
    contextRequests.filter((id) => id === sidA).length,
    1,
    'real rail mount consumes prefetched breakdown with 1 IPC total'
  );

  // 2. Warm revisit after background compaction (reading -> null): old cache cannot draw null reading, so handover waits for fresh post-compaction IPC.
  await act(async () => pane.root.render(null));
  pane.defaultSessionLaneStore.apply(laneOf(sidA, null, 'pending'));
  let compactReady = 0;
  await act(async () => pane.root.render(renderPortalPane(leafA, sidA, true, () => (compactReady += 1), 2)));
  await runFrames();
  assert.equal(contextRequests.filter((id) => id === sidA).length, 2, 'compaction revisit dispatches fresh prefetch');
  assert.equal(compactReady, 1, 'handover is not held for post-compaction contextStatus');
  await resolveNextContext(sidA, {
    usedTokens: 12000,
    usedSource: 'post_compact',
    messages: { semantic: { chat: { tokens: 12000 } } },
  });
  assert.equal(compactReady, 1);
  let postCompactText = '';
  await act(async () => {
    flushSync(() => {
      pane.root.render(renderPortalPane(leafA, sidA, false, () => (compactReady += 1), 2));
    });
    postCompactText =
      win.document.querySelector(
        `[data-pane="${leafA}"] .session-rail-body [data-category="context"] .session-rail-part[data-context-key="messages"] .session-rail-num`
      )?.textContent ?? '';
  });
  assert.equal(postCompactText, '~12k', 'first commit after compaction revisit paints post-compaction estimate');

  // 2b. Compaction revisit where a live numeric reading arrives mid-wait: handover retargets to the
  // replacement 25k prefetch (never releasing early on cancellation or resurrecting pre-compaction 60k).
  await act(async () => pane.root.render(null));
  pane.defaultSessionLaneStore.apply(laneOf(sidA, 60000));
  await act(async () => pane.root.render(renderPortalPane(leafA, sidA, false, noop, 3)));
  await resolveNextContext(sidA, {
    usedTokens: 60000,
    usedSource: 'last_api_request',
    messages: { semantic: { chat: { tokens: 60000 } } },
  });
  await act(async () => pane.root.render(null));
  pane.defaultSessionLaneStore.apply(laneOf(sidA, null, 'pending'));
  let midWaitReady = 0;
  await act(async () => pane.root.render(renderPortalPane(leafA, sidA, true, () => (midWaitReady += 1), 4)));
  await runFrames();
  assert.equal(midWaitReady, 1, 'compaction revisit is not held on the null-reading prefetch');
  // A stats-only live update (no transcript item change!) arrives while waiting: old null prefetch is superseded
  // and handover retargets onto the replacement 25k prefetch instead of releasing prematurely.
  await act(async () => {
    pane.defaultSessionLaneStore.apply(laneOf(sidA, 25000, 'last_api_request'));
  });
  await runFrames();
  assert.equal(midWaitReady, 1, 'stats-only pending -> 25k update retargets the prefetch without another handover');
  // First pending IPC is the abandoned null-reading prefetch; resolving it late must NOT release handover.
  await resolveNextContext(sidA, {
    usedTokens: 12000,
    usedSource: 'post_compact',
    messages: { semantic: { chat: { tokens: 12000 } } },
  });
  assert.equal(midWaitReady, 1, 'abandoned null-reading IPC settling late hands nothing over again');
  // Second pending IPC is the replacement 25k prefetch; settling it releases handover and paints filled on first commit.
  await resolveNextContext(sidA, {
    usedTokens: 25000,
    usedSource: 'last_api_request',
    messages: { semantic: { system: { tokens: 5000 }, chat: { tokens: 20000 } } },
  });
  assert.equal(midWaitReady, 1, 'replacement 25k prefetch settling hands nothing over again');
  const midWaitRequestsBeforeCommit = contextRequests.filter((id) => id === sidA).length;
  let midWaitFirstParts = -1;
  await act(async () => {
    flushSync(() => {
      pane.root.render(renderPortalPane(leafA, sidA, false, noop, 4));
    });
    midWaitFirstParts = win.document.querySelectorAll(
      `[data-pane="${leafA}"] .session-rail-body [data-category="context"] .session-rail-part`
    ).length;
  });
  assert.equal(
    midWaitFirstParts,
    2,
    'first visible commit after retargeted handover paints fresh 25k rows without blanking or resurrecting 60k'
  );
  const midWaitPostEffectKeys = [
    ...win.document.querySelectorAll(
      `[data-pane="${leafA}"] .session-rail-body [data-category="context"] .session-rail-part`
    ),
  ]
    .map((row) => row.getAttribute('data-context-key'))
    .sort();
  assert.deepEqual(
    midWaitPostEffectKeys,
    ['messages', 'system'],
    'post-effect commit after stats-only pending -> 25k handover keeps 25k rows without flipping back'
  );
  assert.equal(
    contextRequests.filter((id) => id === sidA).length,
    midWaitRequestsBeforeCommit,
    'post-effect commit after stats-only pending -> 25k handover keeps targeted prefetch lease with no extra IPC'
  );

  // 2b2. Cold numeric -> null retargeting while preparing: null target starts its own IPC and does NOT
  // release handover when the superseded numeric IPC settles.
  const sidColdNumNull = 'cold-numeric-to-null-retarget';
  pane.defaultSessionLaneStore.setShownSessionIds([sidA, sidColdNumNull]);
  pane.defaultSessionLaneStore.apply(laneOf(sidColdNumNull, 40000, 'last_api_request'));
  let coldNumNullReady = 0;
  await act(async () =>
    pane.root.render(renderPortalPane(leafA, sidColdNumNull, true, () => (coldNumNullReady += 1), 8))
  );
  await runFrames();
  assert.equal(coldNumNullReady, 1);
  // Stats-only compaction arrives while preparing: 40k -> null (pending).
  await act(async () => {
    pane.defaultSessionLaneStore.apply(laneOf(sidColdNumNull, null, 'pending'));
  });
  await runFrames();
  assert.equal(
    contextRequests.filter((id) => id === sidColdNumNull).length,
    2,
    'cold numeric -> null retarget starts a dedicated null-reading IPC instead of reusing the numeric IPC'
  );
  // Resolving the old numeric 40k IPC must NOT release the null-reading handover.
  await resolveNextContext(sidColdNumNull, {
    usedTokens: 40000,
    usedSource: 'last_api_request',
    messages: { semantic: { system: { tokens: 40000 } } },
  });
  assert.equal(coldNumNullReady, 1, 'superseded numeric IPC settling hands nothing over again');
  // Resolving the new post-compact IPC releases handover and paints post-compact rows.
  await resolveNextContext(sidColdNumNull, {
    usedTokens: 9000,
    usedSource: 'post_compact',
    messages: { semantic: { chat: { tokens: 9000 } } },
  });
  assert.equal(coldNumNullReady, 1, 'null-reading replacement IPC hands nothing over again');
  const coldNullRequestsBeforeCommit = contextRequests.filter((id) => id === sidColdNumNull).length;
  let coldNullKeys = [];
  await act(async () => {
    flushSync(() => {
      pane.root.render(renderPortalPane(leafA, sidColdNumNull, false, noop, 8));
    });
    coldNullKeys = [
      ...win.document.querySelectorAll(
        `[data-pane="${leafA}"] .session-rail-body [data-category="context"] .session-rail-part`
      ),
    ].map((row) => row.getAttribute('data-context-key'));
  });
  assert.deepEqual(coldNullKeys, ['messages'], 'first commit paints post-compact breakdown');
  const coldNullPostEffectKeys = [
    ...win.document.querySelectorAll(
      `[data-pane="${leafA}"] .session-rail-body [data-category="context"] .session-rail-part`
    ),
  ].map((row) => row.getAttribute('data-context-key'));
  assert.deepEqual(
    coldNullPostEffectKeys,
    ['messages'],
    'post-effect commit after stats-only 40k -> pending handover keeps post-compact rows without blanking'
  );
  assert.equal(
    contextRequests.filter((id) => id === sidColdNumNull).length,
    coldNullRequestsBeforeCommit,
    'post-effect commit after stats-only 40k -> pending handover keeps targeted prefetch lease with no extra IPC'
  );

  // 2d. Catalog compaction epoch advancing mid-wait cancels the stale prefetch and retargets handover
  // onto the new-epoch prefetch instead of releasing before the replacement IPC completes.
  const { publishSessionGlances } = await import('./session-glance-store.ts');
  t.after(() => publishSessionGlances([]));
  const sidEpochWait = 'handover-epoch-retarget';
  pane.defaultSessionLaneStore.setShownSessionIds([sidA, sidEpochWait]);
  publishSessionGlances([{ id: sidEpochWait, title: 'E', preview: '', working: false, compactCount: 0 }]);
  pane.defaultSessionLaneStore.apply(laneOf(sidEpochWait, 40000));
  let epochReady = 0;
  await act(async () => pane.root.render(renderPortalPane(leafA, sidEpochWait, true, () => (epochReady += 1), 7)));
  await runFrames();
  assert.equal(epochReady, 1, 'cold entry is not held for the epoch-0 prefetch');
  // Catalog advances compactCount while epoch-0 prefetch is still in flight.
  await act(async () => {
    publishSessionGlances([{ id: sidEpochWait, title: 'E', preview: '', working: false, compactCount: 1 }]);
  });
  await runFrames();
  assert.equal(epochReady, 1, 'catalog epoch invalidation hands nothing over again');
  // Resolve abandoned epoch-0 IPC (ignored), then resolve replacement epoch-1 IPC (releases handover).
  await resolveNextContext(sidEpochWait, {
    usedTokens: 40000,
    usedSource: 'last_api_request',
    compaction: { compactCount: 0 },
    messages: { semantic: { system: { tokens: 40000 } } },
  });
  assert.equal(epochReady, 1, 'abandoned epoch-0 IPC hands nothing over again');
  await resolveNextContext(sidEpochWait, {
    usedTokens: 40000,
    usedSource: 'last_api_request',
    compaction: { compactCount: 1 },
    messages: { semantic: { chat: { tokens: 40000 } } },
  });
  assert.equal(epochReady, 1, 'replacement epoch-1 IPC settling hands nothing over again');
  let epochCommitKeys = [];
  await act(async () => {
    flushSync(() => {
      pane.root.render(renderPortalPane(leafA, sidEpochWait, false, noop, 7));
    });
    epochCommitKeys = [
      ...win.document.querySelectorAll(
        `[data-pane="${leafA}"] .session-rail-body [data-category="context"] .session-rail-part`
      ),
    ].map((row) => row.getAttribute('data-context-key'));
  });
  assert.deepEqual(epochCommitKeys, ['messages'], 'first commit after epoch retarget paints epoch-1 breakdown');

  // 2c. Warm revisit after a route change at the same reading: handover waits for targeted route prefetch
  // instead of releasing immediately on the old route's cache entry.
  const sidRoute = 'warm-route-change-handover';
  pane.defaultSessionLaneStore.setShownSessionIds([sidA, sidRoute]);
  const laneWithRoute = (sessionId, tokens, provider, model) => ({
    ...laneOf(sessionId, tokens),
    snapshot: {
      ...laneOf(sessionId, tokens).snapshot,
      sessionProvider: provider,
      sessionModel: model,
    },
  });
  pane.defaultSessionLaneStore.apply(laneWithRoute(sidRoute, 40000, 'openai', 'gpt-5'));
  await act(async () => pane.root.render(renderPortalPane(leafA, sidRoute, false, noop, 5)));
  await resolveNextContext(sidRoute, {
    sessionId: sidRoute,
    provider: 'openai',
    model: 'gpt-5',
    usedTokens: 40000,
    usedSource: 'last_api_request',
    messages: { semantic: { system: { tokens: 10000 }, chat: { tokens: 30000 } } },
  });
  await act(async () => pane.root.render(null));
  pane.defaultSessionLaneStore.apply(laneWithRoute(sidRoute, 40000, 'anthropic', 'claude-4'));
  let routeReady = 0;
  const routeRequestsBefore = contextRequests.filter((id) => id === sidRoute).length;
  await act(async () => pane.root.render(renderPortalPane(leafA, sidRoute, true, () => (routeReady += 1), 6)));
  await runFrames();
  assert.equal(
    contextRequests.filter((id) => id === sidRoute).length,
    routeRequestsBefore + 1,
    'warm route change dispatches a targeted prefetch for the new route'
  );
  assert.equal(routeReady, 1, 'handover is not held for the new route prefetch');
  await resolveNextContext(sidRoute, {
    sessionId: sidRoute,
    provider: 'anthropic',
    model: 'claude-4',
    usedTokens: 40000,
    usedSource: 'last_api_request',
    messages: { semantic: { chat: { tokens: 40000 } } },
  });
  assert.equal(routeReady, 1, 'the new route prefetch settling hands nothing over again');
  let newRouteParts = 0;
  await act(async () => {
    flushSync(() => {
      pane.root.render(renderPortalPane(leafA, sidRoute, false, () => (routeReady += 1), 6));
    });
    newRouteParts = win.document.querySelectorAll(
      `[data-pane="${leafA}"] .session-rail-body [data-category="context"] .session-rail-part`
    ).length;
  });
  assert.equal(newRouteParts, 1, 'first visible commit after warm route change paints the new route breakdown');
  assert.equal(
    contextRequests.filter((id) => id === sidRoute).length,
    routeRequestsBefore + 1,
    'warm route change mounts with 1 IPC for the new route'
  );

  // 3. Split-pane lease isolation: two keyed panes open the same cold session; pane 1 leaves while IPC is in flight, pane 2 stays mounted, held, and paints filled on first commit.
  const sidSplit = 'cold-ctx-split';
  pane.defaultSessionLaneStore.setShownSessionIds([sidSplit]);
  pane.defaultSessionLaneStore.apply(laneOf(sidSplit, 50000));
  let splitReady1 = 0;
  let splitReady2 = 0;
  await act(async () =>
    pane.root.render(
      React.createElement(
        React.Fragment,
        null,
        renderPortalPane('pane-split-1', sidSplit, true, () => (splitReady1 += 1)),
        renderPortalPane('pane-split-2', sidSplit, true, () => (splitReady2 += 1))
      )
    )
  );
  await runFrames();
  assert.equal(contextRequests.filter((id) => id === sidSplit).length, 1, 'two panes share one contextStatus IPC');
  assert.deepEqual([splitReady1, splitReady2], [1, 1]);
  // Pane 1 unmounts while pane 2 stays mounted under the same Fragment and key.
  await act(async () =>
    pane.root.render(
      React.createElement(
        React.Fragment,
        null,
        null,
        renderPortalPane('pane-split-2', sidSplit, true, () => (splitReady2 += 1))
      )
    )
  );
  // Pane 2 is put up again still preparing (a new presentation): it is handed over again, at once.
  assert.equal(splitReady2, 2, 'pane 2 is handed over at once, whatever pane 1 does');
  const split2Handed = splitReady2;
  assert.equal(
    contextRequests.filter((id) => id === sidSplit).length,
    1,
    'keeping pane 2 mounted does not re-fire IPC'
  );
  await resolveNextContext(sidSplit, {
    usedTokens: 50000,
    usedSource: 'last_api_request',
    messages: { semantic: { system: { tokens: 10000 }, chat: { tokens: 40000 } } },
  });
  assert.equal(splitReady2, split2Handed, 'the shared prefetch resolving hands pane 2 over no more');
  let split2FirstParts = 0;
  let split2FirstHeld = false;
  await act(async () => {
    flushSync(() => {
      pane.root.render(
        React.createElement(
          React.Fragment,
          null,
          null,
          renderPortalPane('pane-split-2', sidSplit, false, () => (splitReady2 += 1))
        )
      );
    });
    const rail = win.document.querySelector('[data-pane="pane-split-2"] .session-rail-body');
    split2FirstParts = rail?.querySelectorAll('[data-category="context"] .session-rail-part').length ?? 0;
    split2FirstHeld = Boolean(rail?.querySelector('[data-category="context"] .session-rail-meter-held'));
  });
  assert.equal(split2FirstParts, 2, 'pane 2 first commit paints prefetched rows');
  assert.equal(split2FirstHeld, true, 'pane 2 first commit paints colored meter segments');
  assert.equal(
    contextRequests.filter((id) => id === sidSplit).length,
    1,
    'pane 2 consumes shared prefetch with 1 IPC total'
  );

  // 3b. Both split panes stay open and commit handover together: both paint filled on first commit with 1 IPC total.
  const sidSplitBoth = 'cold-ctx-split-both';
  pane.defaultSessionLaneStore.setShownSessionIds([sidSplitBoth]);
  pane.defaultSessionLaneStore.apply(laneOf(sidSplitBoth, 55000));
  let bothReady1 = 0;
  let bothReady2 = 0;
  await act(async () =>
    pane.root.render(
      React.createElement(
        React.Fragment,
        null,
        renderPortalPane('pane-both-1', sidSplitBoth, true, () => (bothReady1 += 1)),
        renderPortalPane('pane-both-2', sidSplitBoth, true, () => (bothReady2 += 1))
      )
    )
  );
  await runFrames();
  assert.equal(contextRequests.filter((id) => id === sidSplitBoth).length, 1);
  assert.deepEqual([bothReady1, bothReady2], [1, 1]);
  await resolveNextContext(sidSplitBoth, {
    usedTokens: 55000,
    usedSource: 'last_api_request',
    messages: { semantic: { system: { tokens: 15000 }, chat: { tokens: 40000 } } },
  });
  assert.deepEqual([bothReady1, bothReady2], [1, 1]);
  let bothParts1 = 0;
  let bothParts2 = 0;
  await act(async () => {
    flushSync(() => {
      pane.root.render(
        React.createElement(
          React.Fragment,
          null,
          renderPortalPane('pane-both-1', sidSplitBoth, false, () => (bothReady1 += 1)),
          renderPortalPane('pane-both-2', sidSplitBoth, false, () => (bothReady2 += 1))
        )
      );
    });
    bothParts1 = win.document.querySelectorAll(
      '[data-pane="pane-both-1"] .session-rail-body [data-category="context"] .session-rail-part'
    ).length;
    bothParts2 = win.document.querySelectorAll(
      '[data-pane="pane-both-2"] .session-rail-body [data-category="context"] .session-rail-part'
    ).length;
  });
  assert.deepEqual([bothParts1, bothParts2], [2, 2], 'both split panes paint rows on first commit');
  assert.equal(
    contextRequests.filter((id) => id === sidSplitBoth).length,
    1,
    'both split panes adopt shared prefetched status without a duplicate IPC'
  );

  // 4. No-wait cases: closed rail, covered rail, room session, and folded Context with a reading release immediately.
  const closedSid = 'cold-ctx-closed-rail';
  pane.defaultSessionLaneStore.setShownSessionIds([closedSid]);
  pane.defaultSessionLaneStore.apply(laneOf(closedSid, 40000));
  let closedReady = 0;
  await act(async () =>
    pane.root.render(
      React.createElement(
        PanePresentationContext.Provider,
        { value: { preparing: true, visit: 1, ready: () => (closedReady += 1), keep: noop } },
        React.createElement(
          PaneHandOverContext.Provider,
          { value: 'incoming' },
          React.createElement(pane.PaneConversation, {
            ...pane.props(closedSid),
            paneLeafId: 'pane-no-rail',
            surfaceVisible: true,
          })
        )
      )
    )
  );
  await runFrames();
  assert.equal(closedReady, 1, 'closed rail releases handover immediately');
  assert.equal(contextRequests.filter((id) => id === closedSid).length, 0);

  const coveredLeaf = 'pane-covered-rail';
  const coveredSid = 'cold-ctx-covered';
  publishSessionRailSlot(coveredLeaf, {
    element: win.document.createElement('div'),
    sessionId: coveredSid,
    draftId: '',
    covered: true,
  });
  t.after(() => publishSessionRailSlot(coveredLeaf, null));
  pane.defaultSessionLaneStore.setShownSessionIds([coveredSid]);
  pane.defaultSessionLaneStore.apply(laneOf(coveredSid, 40000));
  let coveredReady = 0;
  await act(async () =>
    pane.root.render(
      React.createElement(
        PanePresentationContext.Provider,
        { value: { preparing: true, visit: 1, ready: () => (coveredReady += 1), keep: noop } },
        React.createElement(
          PaneHandOverContext.Provider,
          { value: 'incoming' },
          React.createElement(pane.PaneConversation, {
            ...pane.props(coveredSid),
            paneLeafId: coveredLeaf,
            surfaceVisible: true,
          })
        )
      )
    )
  );
  await runFrames();
  assert.equal(coveredReady, 1, 'covered rail releases handover immediately');
  assert.equal(contextRequests.filter((id) => id === coveredSid).length, 0);

  const roomSid = 'sess_room_alpha1';
  pane.defaultSessionLaneStore.setShownSessionIds([roomSid]);
  pane.defaultSessionLaneStore.apply(laneOf(roomSid, 40000));
  let roomReady = 0;
  await act(async () => pane.root.render(renderPortalPane('pane-room', roomSid, true, () => (roomReady += 1))));
  await runFrames();
  assert.equal(roomReady, 1, 'room session releases handover immediately');
  assert.equal(contextRequests.filter((id) => id === roomSid).length, 0);

  const foldedSid = 'cold-ctx-folded';
  win.localStorage.setItem(
    SESSION_RAIL_FOLDS_KEY,
    JSON.stringify({ [foldedSid]: { opened: [], closed: ['context'], groups: {} } })
  );
  pane.defaultSessionLaneStore.setShownSessionIds([foldedSid]);
  pane.defaultSessionLaneStore.apply(laneOf(foldedSid, 40000));
  let foldedReady = 0;
  await act(async () => pane.root.render(renderPortalPane('pane-folded', foldedSid, true, () => (foldedReady += 1))));
  await runFrames();
  win.localStorage.removeItem(SESSION_RAIL_FOLDS_KEY);
  assert.equal(foldedReady, 1, 'folded Context with a known reading does not delay handover');

  // 5. A stalled IPC holds nothing and arms no timer, and a pane unmounted while it is out takes no late ready().
  const scheduled = [];
  const origSetTimeout = win.setTimeout;
  const origClearTimeout = win.clearTimeout;
  win.setTimeout = (fn, delay) => {
    const id = scheduled.length + 1;
    scheduled.push({ id, fn, delay, cleared: false });
    return id;
  };
  win.clearTimeout = (id) => {
    const entry = scheduled.find((item) => item.id === id);
    if (entry) entry.cleared = true;
  };
  t.after(() => {
    win.setTimeout = origSetTimeout;
    win.clearTimeout = origClearTimeout;
  });

  const capSid = 'cold-ctx-cap';
  pane.defaultSessionLaneStore.setShownSessionIds([capSid]);
  pane.defaultSessionLaneStore.apply(laneOf(capSid, 40000));
  let capReady = 0;
  await act(async () => pane.root.render(renderPortalPane('pane-cap', capSid, true, () => (capReady += 1))));
  await runFrames();
  assert.equal(capReady, 1, 'a stalled prefetch does not hold handover');
  assert.equal(
    scheduled.some((entry) => entry.delay === 250),
    false,
    'no handover cap timer is armed'
  );

  const unmountSid = 'cold-ctx-unmount';
  pane.defaultSessionLaneStore.setShownSessionIds([unmountSid]);
  pane.defaultSessionLaneStore.apply(laneOf(unmountSid, 40000));
  let unmountReady = 0;
  await act(async () =>
    pane.root.render(renderPortalPane('pane-unmount', unmountSid, true, () => (unmountReady += 1)))
  );
  await runFrames();
  await act(async () => pane.root.render(null));
  await resolveNextContext(unmountSid, { usedTokens: 40000, usedSource: 'last_api_request' });
  assert.equal(unmountReady, 1, 'a late settlement after unmount calls no ready()');

  // 6. Lagging catalog epoch: a prefetch reply carrying a newer compactCount settles handover in 1 IPC without self-evicting.
  const lagSid = 'cold-ctx-lagging-catalog-epoch';
  pane.defaultSessionLaneStore.setShownSessionIds([lagSid]);
  publishSessionGlances([{ id: lagSid, title: 'L', preview: '', working: false, compactCount: 0 }]);
  pane.defaultSessionLaneStore.apply(laneOf(lagSid, 40000));
  let lagReady = 0;
  await act(async () => pane.root.render(renderPortalPane(leafA, lagSid, true, () => (lagReady += 1), 9)));
  await runFrames();
  assert.equal(contextRequests.filter((id) => id === lagSid).length, 1);
  assert.equal(lagReady, 1);
  await resolveNextContext(lagSid, {
    sessionId: lagSid,
    usedTokens: 40000,
    usedSource: 'last_api_request',
    compaction: { compactCount: 1 },
    messages: { semantic: { chat: { tokens: 40000 } } },
  });
  assert.equal(lagReady, 1, 'the newer-epoch reply hands nothing over again');
  let lagKeys = [];
  await act(async () => {
    flushSync(() => {
      pane.root.render(renderPortalPane(leafA, lagSid, false, () => (lagReady += 1), 9));
    });
    lagKeys = [
      ...win.document.querySelectorAll(
        `[data-pane="${leafA}"] .session-rail-body [data-category="context"] .session-rail-part`
      ),
    ].map((row) => row.getAttribute('data-context-key'));
  });
  assert.deepEqual(lagKeys, ['messages'], 'first visible commit paints newer-epoch breakdown');
  assert.equal(
    contextRequests.filter((id) => id === lagSid).length,
    1,
    'newer-epoch handover completes in 1 IPC total'
  );

  // 7. 40k -> pending -> 40k during handover: pre-boundary 40k request settling during pending never resurrects
  // pre-compaction rows for the post-boundary 40k without a fresh post-boundary reply.
  const bounceSid = 'cold-ctx-40k-pending-40k';
  pane.defaultSessionLaneStore.setShownSessionIds([bounceSid]);
  pane.defaultSessionLaneStore.apply(laneOf(bounceSid, 40000));
  let bounceReady = 0;
  await act(async () => pane.root.render(renderPortalPane(leafA, bounceSid, true, () => (bounceReady += 1), 10)));
  await runFrames();
  assert.equal(contextRequests.filter((id) => id === bounceSid).length, 1);
  // Enter pending (compaction boundary) while initial 40k IPC is still in flight.
  await act(async () => {
    pane.defaultSessionLaneStore.apply(laneOf(bounceSid, null, 'pending'));
  });
  await runFrames();
  assert.equal(
    contextRequests.filter((id) => id === bounceSid).length,
    2,
    'entering pending dispatches null-reading IPC'
  );
  // Original pre-boundary 40k IPC resolves while in pending; it must be discarded.
  await resolveNextContext(bounceSid, {
    sessionId: bounceSid,
    usedTokens: 40000,
    usedSource: 'last_api_request',
    messages: { semantic: { system: { tokens: 40000 } } },
  });
  assert.equal(bounceReady, 1, 'cancelled pre-boundary 40k settling during pending hands nothing over again');
  // Post-boundary reading returns to 40k before null IPC finishes: must dispatch a fresh post-boundary 40k IPC.
  await act(async () => {
    pane.defaultSessionLaneStore.apply(laneOf(bounceSid, 40000, 'last_api_request'));
  });
  await runFrames();
  assert.equal(
    contextRequests.filter((id) => id === bounceSid).length,
    3,
    'returning to 40k after pending dispatches a fresh post-boundary IPC instead of reusing pre-boundary 40k'
  );
  assert.equal(bounceReady, 1, 'the fresh post-boundary 40k IPC holds nothing');
  // Resolve abandoned pending IPC, then resolve fresh post-boundary 40k IPC.
  await resolveNextContext(bounceSid, {
    sessionId: bounceSid,
    usedTokens: 9000,
    usedSource: 'post_compact',
    messages: { semantic: { system: { tokens: 9000 } } },
  });
  assert.equal(bounceReady, 1);
  await resolveNextContext(bounceSid, {
    sessionId: bounceSid,
    usedTokens: 40000,
    usedSource: 'last_api_request',
    messages: { semantic: { chat: { tokens: 40000 } } },
  });
  assert.equal(bounceReady, 1, 'fresh post-boundary 40k IPC hands nothing over again');
  let bounceKeys = [];
  await act(async () => {
    flushSync(() => {
      pane.root.render(renderPortalPane(leafA, bounceSid, false, () => (bounceReady += 1), 10));
    });
    bounceKeys = [
      ...win.document.querySelectorAll(
        `[data-pane="${leafA}"] .session-rail-body [data-category="context"] .session-rail-part`
      ),
    ].map((row) => row.getAttribute('data-context-key'));
  });
  assert.deepEqual(
    bounceKeys,
    ['messages'],
    'first commit paints post-boundary 40k breakdown, never pre-boundary System'
  );

  // 8. pending -> 40k -> pending during preparing: second pending must advance the owner boundary floor
  // before drawability/handover checks so it starts a 3rd IPC instead of releasing with the 1st pending reply.
  const doublePendingSid = 'cold-ctx-pending-40k-pending';
  pane.defaultSessionLaneStore.setShownSessionIds([doublePendingSid]);
  pane.defaultSessionLaneStore.apply(laneOf(doublePendingSid, null, 'pending'));
  let doublePendingReady = 0;
  await act(async () =>
    pane.root.render(renderPortalPane(leafA, doublePendingSid, true, () => (doublePendingReady += 1), 11))
  );
  await runFrames();
  assert.equal(contextRequests.filter((id) => id === doublePendingSid).length, 1);
  // Move to 40k: starts IPC #2 while IPC #1 is still in flight (and still leased by untargeted entry).
  await act(async () => {
    pane.defaultSessionLaneStore.apply(laneOf(doublePendingSid, 40000, 'last_api_request'));
  });
  await runFrames();
  assert.equal(contextRequests.filter((id) => id === doublePendingSid).length, 2);
  // First pending IPC settles with ~9k System while 40k IPC is still in flight.
  await resolveNextContext(doublePendingSid, {
    sessionId: doublePendingSid,
    usedTokens: 9000,
    usedSource: 'post_compact',
    messages: { semantic: { system: { tokens: 9000 } } },
  });
  assert.equal(doublePendingReady, 1);
  // Second pending transition: must NOT release handover with the first pending reply and must dispatch IPC #3.
  await act(async () => {
    pane.defaultSessionLaneStore.apply(laneOf(doublePendingSid, null, 'pending'));
  });
  await runFrames();
  assert.equal(
    contextRequests.filter((id) => id === doublePendingSid).length,
    3,
    'second pending transition dispatches a fresh 3rd IPC instead of reusing the 1st pending reply'
  );
  assert.equal(doublePendingReady, 1, 'second pending transition holds nothing');
  // Resolving superseded 40k IPC #2 does not release handover.
  await resolveNextContext(doublePendingSid, {
    sessionId: doublePendingSid,
    usedTokens: 40000,
    usedSource: 'last_api_request',
    messages: { semantic: { system: { tokens: 40000 } } },
  });
  assert.equal(doublePendingReady, 1);
  // Resolving 3rd IPC releases handover and paints fresh Messages breakdown.
  await resolveNextContext(doublePendingSid, {
    sessionId: doublePendingSid,
    usedTokens: 9000,
    usedSource: 'post_compact',
    messages: { semantic: { chat: { tokens: 9000 } } },
  });
  assert.equal(doublePendingReady, 1, '3rd IPC settling hands nothing over again');
  let doublePendingFirstKeys = [];
  await act(async () => {
    flushSync(() => {
      pane.root.render(renderPortalPane(leafA, doublePendingSid, false, noop, 11));
    });
    doublePendingFirstKeys = [
      ...win.document.querySelectorAll(
        `[data-pane="${leafA}"] .session-rail-body [data-category="context"] .session-rail-part`
      ),
    ].map((row) => row.getAttribute('data-context-key'));
  });
  assert.deepEqual(
    doublePendingFirstKeys,
    ['messages'],
    'first visible commit paints 3rd IPC Messages, never 1st pending System'
  );
  const doublePendingPostKeys = [
    ...win.document.querySelectorAll(
      `[data-pane="${leafA}"] .session-rail-body [data-category="context"] .session-rail-part`
    ),
  ].map((row) => row.getAttribute('data-context-key'));
  assert.deepEqual(doublePendingPostKeys, ['messages'], 'post-effect commit keeps 3rd IPC Messages');
  assert.equal(contextRequests.filter((id) => id === doublePendingSid).length, 3, 'no extra 4th IPC after handover');
});
