import assert from 'node:assert/strict';
import test, { after } from 'node:test';
import React, { act } from 'react';
import {
  MockNetwork,
  baseRunning,
  connect,
  defaultSessionLaneStore,
  followSessionStates,
  mountDom,
  mountPendingHarness,
  protocolOptions,
  restoreBootstrapDom,
  sessionReducer,
  sessionStateOf,
  useConversationSubmission,
} from './optimistic-prompt-release-fixtures.mjs';

after(restoreBootstrapDom);

test('useConversationSubmission releases accepted queued prompt once session lane restoreOwed completes', async (t) => {
  const { root } = mountDom(t);
  const sessionId = 's-restore-test';
  defaultSessionLaneStore.clear();
  t.after(() => defaultSessionLaneStore.clear());

  let hostResolve = null;
  let latestSubmission = null;

  function Pane({ snapshot }) {
    latestSubmission = useConversationSubmission(
      {
        snapshot,
        routeSnapshot: snapshot,
        sessionAddress: null,
        selectedSessionId: sessionId,
        submit: () =>
          new Promise((resolve) => {
            hostResolve = resolve;
          }),
        invokeResult: (action) => action(),
        applySnapshot: () => {},
        onNewTask: () => {},
        onResumeSession: () => {},
        onOpenSessions: () => {},
        onOpenProjects: () => {},
        onOpenSettings: () => {},
        onOpenCommandSurface: () => {},
        onClearToNewTask: () => {},
        onInheritSession: async () => false,
      },
      {
        draftMode: false,
        settledItems: snapshot.items ?? [],
        transcriptSessionKey: sessionId,
        promotedOwnDraft: { current: false },
        routeSessionIdRef: { current: sessionId },
        armFollow: () => {},
        resetTranscriptToLive: () => {},
        suppressDraftSubmitPaintHandoff: { current: false },
      }
    );
    return null;
  }

  const initialSnapshot = {
    sessionId,
    items: baseRunning,
    busy: true,
    queued: [],
  };
  defaultSessionLaneStore.apply({
    sessionId,
    frameSource: 'live',
    snapshot: initialSnapshot,
    streamPosition: { epoch: 'e1', seq: 10, order: 1 },
  });

  await act(async () => root.render(React.createElement(Pane, { snapshot: initialSnapshot })));

  let sending;
  await act(async () => {
    sending = latestSubmission.actions.composerSubmit('reconnect check', { id: 'sub-lane-restore' });
  });
  await act(async () => {
    hostResolve(true);
    await sending;
  });
  assert.equal(latestSubmission.steerItems.length, 1);
  assert.equal(latestSubmission.steerItems[0].steerLocal, true);

  const flushLane = async (update) => {
    await act(async () => {
      defaultSessionLaneStore.apply(update);
      await new Promise((resolve) => setTimeout(resolve, 25));
    });
  };

  // Reconnect begins: lane marks restoreOwed: true -> prompt stays until restore finishes.
  await flushLane({
    sessionId,
    frameSource: 'replay',
    snapshot: { ...initialSnapshot, restoreOwed: true },
    streamPosition: { epoch: 'e1', seq: 10, order: 1 },
  });
  assert.equal(latestSubmission.steerItems.length, 1);

  // Restore completes with authoritative live snapshot (restoreOwed cleared, prompt absent from queued & items).
  const restoredSnapshot = {
    sessionId,
    items: baseRunning,
    busy: true,
    queued: [],
  };
  await flushLane({
    sessionId,
    frameSource: 'live',
    snapshot: restoredSnapshot,
    streamPosition: { epoch: 'e1', seq: 25, order: 1 },
  });
  await act(async () => root.render(React.createElement(Pane, { snapshot: restoredSnapshot })));
  assert.deepEqual(latestSubmission.steerItems, []);
});

test('phone follower authoritative snapshot and replay restores release zombie without restoreOwed or epoch change', async (t) => {
  const { root } = mountDom(t);
  const threadId = 't-phone-zombie';
  defaultSessionLaneStore.clear();
  t.after(() => defaultSessionLaneStore.clear());

  const row = (id) => ({
    id,
    preview: '',
    title: 'Phone test',
    updatedAt: 1,
    messageCount: 1,
    cwd: '/w',
    classification: {},
    projectPath: null,
  });
  const baseWireItems = [{ id: 'u1', type: 'userMessage', content: [{ type: 'text', text: 'first prompt' }] }];
  const net = new MockNetwork();
  let conn = null;
  let resumeCount = 0;
  let resumeMode = 'snapshot';
  const serve = (request, activeConn) => {
    if (request.method === 'thread/resume') {
      resumeCount += 1;
      if (resumeMode === 'snapshot') {
        // Same epoch, same busy turn, same transcriptGeneration (0), overlapping tail, NO restoreOwed.
        const seq = resumeCount === 1 ? 1 : 20;
        activeConn.serverSend({
          id: request.id,
          result: {
            thread: row(threadId),
            subscription: { id: `sub-${resumeCount}`, mode: 'snapshot', epoch: 'e1', startSeq: seq },
          },
        });
        activeConn.serverSend({
          method: 'thread/snapshot',
          params: {
            thread: row(threadId),
            items: baseWireItems,
            state: { title: 'Phone test', runtime: { busy: true, turnId: 'turn-1' }, queued: [] },
            hasOlder: false,
          },
          feed: { id: threadId, epoch: 'e1', seq },
        });
        return;
      }
      // Replay mode on the exact same epoch and same fold origin: enqueue + cancel folded inside the replay.
      // `liveSeq: 24` sets the replay boundary at seq 23 (`liveSeq - 1`), emitting `replayComplete: true` on seq 23.
      activeConn.serverSend({
        id: request.id,
        result: {
          thread: row(threadId),
          subscription: { id: `sub-${resumeCount}`, mode: 'replay', epoch: 'e1', startSeq: 21, liveSeq: 24 },
        },
      });
      activeConn.serverSend({
        method: 'thread/queue/changed',
        params: {
          threadId,
          queued: [{ id: 'q-replay', clientSubmissionId: 'sub-phone-replay', text: 'replay cancel', enqueuedAt: 10 }],
        },
        feed: { id: threadId, epoch: 'e1', seq: 21 },
      });
      activeConn.serverSend({
        method: 'thread/queue/changed',
        params: { threadId, queued: [] },
        feed: { id: threadId, epoch: 'e1', seq: 22 },
      });
      activeConn.serverSend({
        method: 'thread/frame',
        params: { threadId, structureChanged: false },
        feed: { id: threadId, epoch: 'e1', seq: 23 },
      });
      return;
    }
    if (request.id !== undefined) activeConn.serverSend({ id: request.id, result: {} });
  };
  const acceptNext = async () => {
    const nextConn = await net.accept();
    const init = JSON.parse(await nextConn.nextSent());
    nextConn.serverSend({ id: init.id, result: { ...protocolOptions.initializeResult, serverInstanceId: 's1' } });
    await nextConn.nextSent();
    void (async () => {
      for (;;) {
        let raw;
        try {
          raw = await nextConn.nextSent();
        } catch {
          return;
        }
        serve(JSON.parse(raw), nextConn);
      }
    })();
    return nextConn;
  };
  const connecting = connect({
    target: { id: 'local' },
    connector: net,
    clientInfo: protocolOptions.clientInfo,
    capabilities: protocolOptions.capabilities,
    threadReducer: sessionReducer,
    clock: { sleep: () => Promise.resolve() },
    random: () => 0,
  });
  conn = await acceptNext();
  const client = await connecting;
  t.after(() => client.close());

  const updates = [];
  const follower = followSessionStates(client, {
    publish: (update) => {
      updates.push(update);
      defaultSessionLaneStore.apply(update);
    },
    decorate: (state) => state,
    stateOf: (id) => sessionStateOf(client, id),
  });
  t.after(() => follower.stop());

  let hostResolve = null;
  let latestSubmission = null;
  function Pane({ snapshot }) {
    latestSubmission = useConversationSubmission(
      {
        snapshot,
        routeSnapshot: snapshot,
        sessionAddress: null,
        selectedSessionId: threadId,
        submit: () =>
          new Promise((resolve) => {
            hostResolve = resolve;
          }),
        invokeResult: (action) => action(),
        applySnapshot: () => {},
        onNewTask: () => {},
        onResumeSession: () => {},
        onOpenSessions: () => {},
        onOpenProjects: () => {},
        onOpenSettings: () => {},
        onOpenCommandSurface: () => {},
        onClearToNewTask: () => {},
        onInheritSession: async () => false,
      },
      {
        draftMode: false,
        settledItems: snapshot.items ?? [],
        transcriptSessionKey: threadId,
        promotedOwnDraft: { current: false },
        routeSessionIdRef: { current: threadId },
        armFollow: () => {},
        resetTranscriptToLive: () => {},
        suppressDraftSubmitPaintHandoff: { current: false },
      }
    );
    return null;
  }

  const waitForUpdates = async (count) => {
    await act(async () => {
      for (let i = 0; i < 100 && updates.length < count; i += 1) {
        await new Promise((resolve) => setTimeout(resolve, 10));
      }
    });
    assert.ok(updates.length >= count, `expected at least ${count} updates, got ${updates.length}`);
  };

  await act(async () => {
    await client.resumeThread(threadId, { lastItems: 40 });
  });
  await waitForUpdates(1);
  const snap1 = updates.at(-1).snapshot;
  assert.equal(typeof snap1.snapshotRevision, 'number');
  await act(async () => root.render(React.createElement(Pane, { snapshot: snap1 })));

  // Submit & accept a steer; queue echo is never observed.
  let sending;
  await act(async () => {
    sending = latestSubmission.actions.composerSubmit('cancelled on PC', { id: 'sub-phone-snap' });
  });
  await act(async () => {
    hostResolve(true);
    await sending;
  });
  assert.equal(latestSubmission.steerItems.length, 1);
  assert.equal(latestSubmission.steerItems[0].steerLocal, true);

  // Ordinary incremental frame on the same fold origin must NOT drop the accepted prompt.
  await act(async () => {
    conn.serverSend({
      method: 'thread/frame',
      params: { threadId, structureChanged: false },
      feed: { id: threadId, epoch: 'e1', seq: 2 },
    });
  });
  await waitForUpdates(2);
  const snapIncremental = updates.at(-1).snapshot;
  assert.equal(snapIncremental.snapshotRevision, snap1.snapshotRevision);
  await act(async () => root.render(React.createElement(Pane, { snapshot: snapIncremental })));
  assert.equal(latestSubmission.steerItems.length, 1, 'normal streaming frame does not drop accepted prompt');

  follower.catchUp(true);
  const buffered = new Promise((resolve) => {
    const off = client.store.subscribe(() => {
      if (client.store.thread(threadId)?.feed.seq !== 3) return;
      off();
      resolve();
    });
  });
  await act(async () => {
    conn.serverSend({
      method: 'thread/frame',
      params: { threadId, structureChanged: false },
      feed: { id: threadId, epoch: 'e1', seq: 3 },
    });
    await buffered;
    follower.catchUp(false);
    root.render(React.createElement(Pane, { snapshot: updates.at(-1).snapshot }));
  });
  assert.ok(updates.at(-1).snapshot.catchUpRevision > 0);
  assert.equal(updates.at(-1).snapshot.snapshotRevision, snap1.snapshotRevision);
  assert.equal(latestSubmission.steerItems.length, 1, 'buffered busy frames cannot reconcile an absent steer');

  // Reconnect delivers fresh authoritative thread/snapshot on same epoch, same busy turn, same transcriptGeneration (0), no restoreOwed.
  const countBeforeSnapReconnect = updates.length;
  await act(async () => {
    conn.serverClose(1006);
    conn = await acceptNext();
  });
  await waitForUpdates(countBeforeSnapReconnect + 1);
  const snap2 = updates.at(-1).snapshot;
  assert.ok(snap2.snapshotRevision > snap1.snapshotRevision, 'fresh snapshot advances snapshotRevision');
  assert.equal(snap2.restoreOwed, undefined);
  assert.equal(snap2.transcriptGeneration, 0);
  await act(async () => root.render(React.createElement(Pane, { snapshot: snap2 })));
  assert.deepEqual(latestSubmission.steerItems, [], 'fresh authoritative snapshot releases zombie');

  // Now verify reconnect via replay mode (same fold origin, same epoch, enqueue + cancel folded inside replay).
  let sendingReplay;
  await act(async () => {
    sendingReplay = latestSubmission.actions.composerSubmit('replay cancel', { id: 'sub-phone-replay' });
  });
  await act(async () => {
    hostResolve(true);
    await sendingReplay;
  });
  assert.equal(latestSubmission.steerItems.length, 1);

  resumeMode = 'replay';
  const countBeforeReplayReconnect = updates.length;
  await act(async () => {
    conn.serverClose(1006);
    conn = await acceptNext();
  });
  await waitForUpdates(countBeforeReplayReconnect + 1);
  const snap3 = updates.at(-1).snapshot;
  assert.ok(snap3.snapshotRevision > snap2.snapshotRevision, 'replayComplete advances snapshotRevision');
  await act(async () => root.render(React.createElement(Pane, { snapshot: snap3 })));
  assert.deepEqual(latestSubmission.steerItems, [], 'post-replay authoritative sync releases zombie');
});

test('accepting during restore releases cleanly when restore finishes idle with prompt absent', async (t) => {
  const pane = await mountPendingHarness(t, { queuedAtSubmit: true });
  await pane.show({ settledItems: baseRunning, busy: true, queued: [], restoring: true });

  // Submit starts and becomes accepted: true WHILE restoring is still true.
  const sending = await pane.submit('accepted during restore', 'sub-during-restore');
  await pane.accept(sending, true);
  assert.equal(pane.view.optimisticPrompts.length, 1);
  assert.equal(pane.view.optimisticPrompts[0].accepted, true);
  assert.equal(pane.view.steerItems.length, 1);

  // Restore finishes idle with prompt absent (no snapshotRevision bump needed): must release immediately!
  await pane.show({ settledItems: baseRunning, busy: false, queued: [], restoring: false });
  assert.deepEqual(pane.view.optimisticPrompts, []);
  assert.deepEqual(pane.view.steerItems, []);
});

test('accepting during restore keeps prompt when post-restore snapshot contains it in queued', async (t) => {
  const pane = await mountPendingHarness(t, { queuedAtSubmit: true });
  await pane.show({ settledItems: baseRunning, busy: true, queued: [], restoring: true });

  const sending = await pane.submit('still queued after restore', 'sub-restore-queued');
  await pane.accept(sending, true);
  assert.equal(pane.view.optimisticPrompts.length, 1);

  await pane.show({
    settledItems: baseRunning,
    busy: true,
    queued: [{ id: 'sub-restore-queued', displayText: 'still queued after restore', submittedAt: 10 }],
    restoring: false,
  });
  assert.equal(pane.view.optimisticPrompts.length, 1);
  assert.equal(pane.view.steerItems.length, 1);
  assert.equal(pane.view.steerItems[0].steerLocal, undefined);
});

test('acceptance during restore batched with restore completion in one commit releases zombie (and keeps if queued)', async (t) => {
  // Case A: harness — accept resolves while restoring: true, and restore completion (restoring: false, idle, empty queued)
  // lands in the exact same React commit with NO intermediate accepted: true && restoring: true render.
  const pane = await mountPendingHarness(t, { queuedAtSubmit: true });
  await pane.show({ settledItems: baseRunning, busy: true, queued: [], restoring: true, snapshotRevision: 1 });

  const sending = await pane.submit('batched cancel during restore', 'sub-r2-batch-cancel');
  assert.equal(pane.view.optimisticPrompts[0].accepted, false);

  await pane.acceptAndShow(sending, true, {
    settledItems: baseRunning,
    busy: false,
    queued: [],
    restoring: false,
    snapshotRevision: 1,
  });
  assert.deepEqual(
    pane.view.optimisticPrompts,
    [],
    'batched restore completion releases absent prompt on first commit'
  );
  assert.deepEqual(pane.view.steerItems, []);

  // Case B: same single-commit batch, but post-restore snapshot DOES include the prompt in queued -> kept,
  // and later normal mid-turn dequeue still enters draining cleanly instead of flashing away.
  await pane.show({ settledItems: baseRunning, busy: true, queued: [], restoring: true, snapshotRevision: 2 });
  const sendingKept = await pane.submit('batched kept in queued', 'sub-r2-batch-keep');
  await pane.acceptAndShow(sendingKept, true, {
    settledItems: baseRunning,
    busy: true,
    queued: [{ id: 'sub-r2-batch-keep', displayText: 'batched kept in queued', submittedAt: 10 }],
    restoring: false,
    snapshotRevision: 2,
  });
  assert.equal(pane.view.optimisticPrompts.length, 1);
  assert.equal(pane.view.steerItems.length, 1);
  assert.equal(pane.view.steerItems[0].steerLocal, undefined);

  // Dequeue on the live busy turn before durable row arrives -> enters draining cleanly.
  await pane.show({ settledItems: baseRunning, busy: true, queued: [], restoring: false, snapshotRevision: 2 });
  assert.equal(pane.view.optimisticPrompts.length, 1, 'later live-turn dequeue holds during drain');
  await pane.show({
    settledItems: [...baseRunning, { kind: 'user', id: 'sub-r2-batch-keep', text: 'batched kept in queued' }],
    busy: true,
    queued: [],
    restoring: false,
    snapshotRevision: 2,
  });
  assert.deepEqual(pane.view.optimisticPrompts, []);
  assert.deepEqual(pane.view.steerItems, []);

  // Case C: full useConversationSubmission wiring with restoreOwed clearing in the same commit as hostResolve(true).
  const { root } = mountDom(t);
  const sessionId = 's-r2-batch-sub';
  defaultSessionLaneStore.clear();
  t.after(() => defaultSessionLaneStore.clear());

  let hostResolve = null;
  let latestSubmission = null;
  function Pane({ snapshot }) {
    latestSubmission = useConversationSubmission(
      {
        snapshot,
        routeSnapshot: snapshot,
        sessionAddress: null,
        selectedSessionId: sessionId,
        submit: () =>
          new Promise((resolve) => {
            hostResolve = resolve;
          }),
        invokeResult: (action) => action(),
        applySnapshot: () => {},
        onNewTask: () => {},
        onResumeSession: () => {},
        onOpenSessions: () => {},
        onOpenProjects: () => {},
        onOpenSettings: () => {},
        onOpenCommandSurface: () => {},
        onClearToNewTask: () => {},
        onInheritSession: async () => false,
      },
      {
        draftMode: false,
        settledItems: snapshot.items ?? [],
        transcriptSessionKey: sessionId,
        promotedOwnDraft: { current: false },
        routeSessionIdRef: { current: sessionId },
        armFollow: () => {},
        resetTranscriptToLive: () => {},
        suppressDraftSubmitPaintHandoff: { current: false },
      }
    );
    return null;
  }

  const restoringSnap = {
    sessionId,
    items: baseRunning,
    busy: true,
    queued: [],
    restoreOwed: true,
    snapshotRevision: 1,
  };
  defaultSessionLaneStore.apply({
    sessionId,
    frameSource: 'replay',
    snapshot: restoringSnap,
    streamPosition: { epoch: 'e1', seq: 10, order: 1 },
  });
  await act(async () => root.render(React.createElement(Pane, { snapshot: restoringSnap })));

  let subSending;
  await act(async () => {
    subSending = latestSubmission.actions.composerSubmit('batched in submission', { id: 'sub-r2-sub-batch' });
  });

  // Resolve submit acceptance AND deliver restored idle snapshot in ONE act() commit.
  const idleRestoredSnap = { sessionId, items: baseRunning, busy: false, queued: [], snapshotRevision: 1 };
  await act(async () => {
    hostResolve(true);
    await subSending;
    defaultSessionLaneStore.apply({
      sessionId,
      frameSource: 'live',
      snapshot: idleRestoredSnap,
      streamPosition: { epoch: 'e1', seq: 20, order: 1 },
    });
    root.render(React.createElement(Pane, { snapshot: idleRestoredSnap }));
  });
  assert.deepEqual(latestSubmission.steerItems, [], 'useConversationSubmission releases batched restore zombie');
});

test('phone follower replayPending intermediate idle frame does not prematurely drop un-echoed accepted steer', async (t) => {
  const { root } = mountDom(t);
  const threadId = 't-phone-replay-pending';
  defaultSessionLaneStore.clear();
  t.after(() => defaultSessionLaneStore.clear());

  const row = (id) => ({
    id,
    preview: '',
    title: 'Phone replay pending',
    updatedAt: 1,
    messageCount: 1,
    cwd: '/w',
    classification: {},
    projectPath: null,
  });
  const baseWireItems = [{ id: 'u1', type: 'userMessage', content: [{ type: 'text', text: 'first prompt' }] }];
  const net = new MockNetwork();
  let conn = null;
  let resumeCount = 0;
  let resumeMode = 'snapshot';
  const serve = (request, activeConn) => {
    if (request.method === 'thread/resume') {
      resumeCount += 1;
      if (resumeMode === 'snapshot') {
        activeConn.serverSend({
          id: request.id,
          result: {
            thread: row(threadId),
            subscription: { id: `sub-${resumeCount}`, mode: 'snapshot', epoch: 'e1', startSeq: 1 },
          },
        });
        activeConn.serverSend({
          method: 'thread/snapshot',
          params: {
            thread: row(threadId),
            items: baseWireItems,
            state: { title: 'Phone replay pending', runtime: { busy: true, turnId: 'turn-1' }, queued: [] },
            hasOlder: false,
          },
          feed: { id: threadId, epoch: 'e1', seq: 1 },
        });
        return;
      }
      if (resumeMode === 'replay-keep') {
        // Boundary is seq 24 (liveSeq - 1). Send only seq 21..22 first (historical idle frame while replayPending === true).
        activeConn.serverSend({
          id: request.id,
          result: {
            thread: row(threadId),
            subscription: { id: `sub-${resumeCount}`, mode: 'replay', epoch: 'e1', startSeq: 21, liveSeq: 25 },
          },
        });
        activeConn.serverSend({
          method: 'thread/runtime/updated',
          params: { threadId, value: { busy: false, turnId: '' } },
          feed: { id: threadId, epoch: 'e1', seq: 21 },
        });
        activeConn.serverSend({
          method: 'thread/frame',
          params: { threadId, structureChanged: false },
          feed: { id: threadId, epoch: 'e1', seq: 22 },
        });
        return;
      }
      // Second replay: completes without the prompt in queued or items -> must release zombie at replayComplete.
      activeConn.serverSend({
        id: request.id,
        result: {
          thread: row(threadId),
          subscription: { id: `sub-${resumeCount}`, mode: 'replay', epoch: 'e1', startSeq: 26, liveSeq: 28 },
        },
      });
      activeConn.serverSend({
        method: 'thread/queue/changed',
        params: { threadId, queued: [] },
        feed: { id: threadId, epoch: 'e1', seq: 26 },
      });
      activeConn.serverSend({
        method: 'thread/frame',
        params: { threadId, structureChanged: false },
        feed: { id: threadId, epoch: 'e1', seq: 27 },
      });
      return;
    }
    if (request.id !== undefined) activeConn.serverSend({ id: request.id, result: {} });
  };
  const acceptNext = async () => {
    const nextConn = await net.accept();
    const init = JSON.parse(await nextConn.nextSent());
    nextConn.serverSend({ id: init.id, result: { ...protocolOptions.initializeResult, serverInstanceId: 's1' } });
    await nextConn.nextSent();
    void (async () => {
      for (;;) {
        let raw;
        try {
          raw = await nextConn.nextSent();
        } catch {
          return;
        }
        serve(JSON.parse(raw), nextConn);
      }
    })();
    return nextConn;
  };
  const connecting = connect({
    target: { id: 'local' },
    connector: net,
    clientInfo: protocolOptions.clientInfo,
    capabilities: protocolOptions.capabilities,
    threadReducer: sessionReducer,
    clock: { sleep: () => Promise.resolve() },
    random: () => 0,
  });
  conn = await acceptNext();
  const client = await connecting;
  t.after(() => client.close());

  const updates = [];
  const follower = followSessionStates(client, {
    publish: (update) => {
      updates.push(update);
      defaultSessionLaneStore.apply(update);
    },
    decorate: (state) => state,
    stateOf: (id) => sessionStateOf(client, id),
  });
  t.after(() => follower.stop());

  let hostResolve = null;
  let latestSubmission = null;
  function Pane({ snapshot }) {
    latestSubmission = useConversationSubmission(
      {
        snapshot,
        routeSnapshot: snapshot,
        sessionAddress: null,
        selectedSessionId: threadId,
        submit: () =>
          new Promise((resolve) => {
            hostResolve = resolve;
          }),
        invokeResult: (action) => action(),
        applySnapshot: () => {},
        onNewTask: () => {},
        onResumeSession: () => {},
        onOpenSessions: () => {},
        onOpenProjects: () => {},
        onOpenSettings: () => {},
        onOpenCommandSurface: () => {},
        onClearToNewTask: () => {},
        onInheritSession: async () => false,
      },
      {
        draftMode: false,
        settledItems: snapshot.items ?? [],
        transcriptSessionKey: threadId,
        promotedOwnDraft: { current: false },
        routeSessionIdRef: { current: threadId },
        armFollow: () => {},
        resetTranscriptToLive: () => {},
        suppressDraftSubmitPaintHandoff: { current: false },
      }
    );
    return null;
  }

  const waitForUpdates = async (count) => {
    await act(async () => {
      for (let i = 0; i < 100 && updates.length < count; i += 1) {
        await new Promise((resolve) => setTimeout(resolve, 10));
      }
    });
    assert.ok(updates.length >= count, `expected at least ${count} updates, got ${updates.length}`);
  };

  await act(async () => {
    await client.resumeThread(threadId, { lastItems: 40 });
  });
  await waitForUpdates(1);
  const snap1 = updates.at(-1).snapshot;
  await act(async () => root.render(React.createElement(Pane, { snapshot: snap1 })));

  // Submit & accept a steer; queue echo has not arrived yet before disconnect.
  let sending;
  await act(async () => {
    sending = latestSubmission.actions.composerSubmit('survives replay idle frame', { id: 'sub-replay-keep' });
  });
  await act(async () => {
    hostResolve(true);
    await sending;
  });
  assert.equal(latestSubmission.steerItems.length, 1);
  assert.equal(latestSubmission.steerItems[0].steerLocal, true);

  // The historical idle frame must fold without reaching the pane, even if it asks for the held state.
  resumeMode = 'replay-keep';
  const countBeforeReplay = updates.length;
  const idle = new Promise((resolve) => {
    const off = client.store.subscribe(() => {
      if (client.store.thread(threadId)?.feed.seq !== 22) return;
      off();
      resolve();
    });
  });
  await act(async () => {
    conn.serverClose(1006);
    conn = await acceptNext();
    await idle;
  });
  assert.equal(sessionStateOf(client, threadId).busy, false);
  assert.equal(client.threadSubscription(threadId).replayPending, true);
  assert.equal(follower.republish(threadId), true);
  assert.equal(updates.length, countBeforeReplay, 'historical idle stays behind the replay boundary');
  assert.equal(latestSubmission.steerItems.length, 1);

  // Replay finishes with seq 23 (queue echo for our steer) and seq 24 (replayComplete: true).
  const countBeforeFinish = updates.length;
  await act(async () => {
    conn.serverSend({
      method: 'thread/queue/changed',
      params: {
        threadId,
        queued: [
          { id: 'q-keep', clientSubmissionId: 'sub-replay-keep', text: 'survives replay idle frame', enqueuedAt: 10 },
        ],
      },
      feed: { id: threadId, epoch: 'e1', seq: 23 },
    });
    conn.serverSend({
      method: 'thread/frame',
      params: { threadId, structureChanged: false },
      feed: { id: threadId, epoch: 'e1', seq: 24 },
    });
  });
  await waitForUpdates(countBeforeFinish + 1);
  assert.equal(updates.length, countBeforeFinish + 1);
  const snapAfterReplay = updates.at(-1).snapshot;
  assert.equal(snapAfterReplay.replayPending, undefined, 'replayPending clears on replayComplete');
  assert.ok(snapAfterReplay.snapshotRevision > snap1.snapshotRevision, 'snapshotRevision advances on replayComplete');
  await act(async () => root.render(React.createElement(Pane, { snapshot: snapAfterReplay })));
  assert.equal(latestSubmission.steerItems.length, 1);
  assert.equal(latestSubmission.steerItems[0].id, 'sub-replay-keep');
  assert.equal(latestSubmission.steerItems[0].steerLocal, undefined);

  // Verify a cancelled prompt that is still absent when replayComplete fires IS released cleanly.
  await act(async () => {
    conn.serverSend({
      method: 'thread/runtime/updated',
      params: { threadId, value: { busy: true, turnId: 'turn-2' } },
      feed: { id: threadId, epoch: 'e1', seq: 25 },
    });
  });
  const busySnap = {
    ...snapAfterReplay,
    items: [
      ...(snapAfterReplay.items ?? []),
      { kind: 'user', id: 'sub-replay-keep', text: 'survives replay idle frame' },
    ],
    busy: true,
    turnId: 'turn-2',
    queued: [],
  };
  await act(async () => root.render(React.createElement(Pane, { snapshot: busySnap })));
  assert.deepEqual(latestSubmission.steerItems, []);

  let sendingGone;
  await act(async () => {
    sendingGone = latestSubmission.actions.composerSubmit('cancelled before replay end', { id: 'sub-replay-gone' });
  });
  await act(async () => {
    hostResolve(true);
    await sendingGone;
  });
  assert.equal(latestSubmission.steerItems.length, 1);

  resumeMode = 'replay-gone';
  const countBeforeGoneReplay = updates.length;
  await act(async () => {
    conn.serverClose(1006);
    conn = await acceptNext();
  });
  await waitForUpdates(countBeforeGoneReplay + 1);
  const snapGone = updates.at(-1).snapshot;
  assert.equal(snapGone.replayPending, undefined);
  assert.ok(snapGone.snapshotRevision > snapAfterReplay.snapshotRevision);
  await act(async () => root.render(React.createElement(Pane, { snapshot: snapGone })));
  assert.deepEqual(latestSubmission.steerItems, [], 'absent prompt releases once replayComplete clears replayPending');
});

test('post-compaction idle frames (with_facts) keep prompt visible until durable row or subsequent progress/restore', async (t) => {
  const pane = await mountPendingHarness(t, { queuedAtSubmit: true });
  await pane.show({
    settledItems: baseRunning,
    busy: true,
    compacting: false,
    queued: [],
    turnId: 'turn-1',
    snapshotRevision: 1,
  });

  // Case A: compaction clears commandBusy while core still reads input facts across multiple idle frames,
  // including a compaction boundary row appended while compacting: true -> bubble must NOT flicker away before durable row lands.
  const sending = await pane.submit('deferred after compact', 'sub-r3-compact-ok');
  await pane.accept(sending, true);
  await pane.show({
    settledItems: baseRunning,
    busy: true,
    compacting: false,
    turnId: 'turn-1',
    queued: [{ id: 'sub-r3-compact-ok', displayText: 'deferred after compact', submittedAt: 10 }],
    snapshotRevision: 1,
  });

  const ended = [...baseRunning, { kind: 'turndone', id: 'd1' }];
  await pane.show({ settledItems: ended, busy: false, compacting: true, turnId: '', queued: [], snapshotRevision: 1 });
  const withBoundary = [...ended, { kind: 'notice', id: 'compact-1', text: 'Compacted context' }];
  await pane.show({
    settledItems: withBoundary,
    busy: false,
    compacting: true,
    turnId: '',
    queued: [],
    snapshotRevision: 1,
  });
  assert.equal(pane.view.optimisticPrompts.length, 1);

  // Compaction finishes (compacting: false), two intervening idle frames arrive while core runs with_facts.
  await pane.show({
    settledItems: withBoundary,
    busy: false,
    compacting: false,
    turnId: '',
    queued: [],
    snapshotRevision: 1,
  });
  assert.equal(pane.view.optimisticPrompts.length, 1, 'held on first idle frame after compaction');
  assert.equal(pane.view.steerItems.length, 1);

  await pane.show({
    settledItems: withBoundary,
    busy: false,
    compacting: false,
    turnId: '',
    queued: [],
    snapshotRevision: 1,
  });
  assert.equal(pane.view.optimisticPrompts.length, 1, 'held on repeated idle frames during with_facts');

  // Durable user row + turn start land -> settles seamlessly.
  await pane.show({
    settledItems: [
      ...withBoundary,
      { kind: 'user', id: 'sub-r3-compact-ok', text: 'deferred after compact', fromQueue: true },
    ],
    busy: true,
    compacting: false,
    turnId: 'turn-2',
    queued: [],
    snapshotRevision: 1,
  });
  assert.deepEqual(pane.view.optimisticPrompts, []);
  assert.deepEqual(pane.view.steerItems, []);

  // Case B: post-compaction drain releases cleanly when a turn starts and finishes without the prompt (busy: true -> false).
  const sendingTurnEnd = await pane.submit('compact then turn ends', 'sub-r3-compact-turn-end');
  await pane.accept(sendingTurnEnd, true);
  await pane.show({
    settledItems: withBoundary,
    busy: true,
    compacting: false,
    turnId: '',
    queued: [{ id: 'sub-r3-compact-turn-end', displayText: 'compact then turn ends', submittedAt: 20 }],
    snapshotRevision: 2,
  });
  await pane.show({
    settledItems: withBoundary,
    busy: false,
    compacting: true,
    turnId: '',
    queued: [],
    snapshotRevision: 2,
  });
  await pane.show({
    settledItems: withBoundary,
    busy: false,
    compacting: false,
    turnId: '',
    queued: [],
    snapshotRevision: 2,
  });
  assert.equal(pane.view.optimisticPrompts.length, 1, 'held during post-compaction with_facts');
  await pane.show({
    settledItems: withBoundary,
    busy: true,
    compacting: false,
    turnId: '',
    queued: [],
    snapshotRevision: 2,
  });
  assert.equal(pane.view.optimisticPrompts.length, 1, 'held while started turn runs before user row');
  await pane.show({
    settledItems: withBoundary,
    busy: false,
    compacting: false,
    turnId: '',
    queued: [],
    snapshotRevision: 2,
  });
  assert.deepEqual(pane.view.optimisticPrompts, [], 'released once started turn ends without prompt');

  // Case C: post-compaction drain releases cleanly on authoritative snapshotRevision advance.
  const sendingRev = await pane.submit('compact then restore', 'sub-r3-compact-rev');
  await pane.accept(sendingRev, true);
  await pane.show({
    settledItems: withBoundary,
    busy: true,
    compacting: false,
    turnId: 'turn-3',
    queued: [{ id: 'sub-r3-compact-rev', displayText: 'compact then restore', submittedAt: 30 }],
    snapshotRevision: 3,
  });
  await pane.show({
    settledItems: withBoundary,
    busy: false,
    compacting: true,
    turnId: '',
    queued: [],
    snapshotRevision: 3,
  });
  await pane.show({
    settledItems: withBoundary,
    busy: false,
    compacting: false,
    turnId: '',
    queued: [],
    snapshotRevision: 3,
  });
  assert.equal(pane.view.optimisticPrompts.length, 1);
  await pane.show({
    settledItems: withBoundary,
    busy: false,
    compacting: false,
    turnId: '',
    queued: [],
    snapshotRevision: 4,
  });
  assert.deepEqual(pane.view.optimisticPrompts, [], 'released on authoritative snapshotRevision advance');
});
