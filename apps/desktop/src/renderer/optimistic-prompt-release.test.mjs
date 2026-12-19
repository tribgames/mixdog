import assert from 'node:assert/strict';
import test, { after } from 'node:test';
import {
  baseRunning,
  mountPendingHarness,
  pendingPromptTranscriptItems,
  restoreBootstrapDom,
} from './optimistic-prompt-release-fixtures.mjs';

after(restoreBootstrapDom);

test('queued prompt seen in queued then removed without settling (cross-device cancel) releases with no steerLocal zombie', async (t) => {
  const pane = await mountPendingHarness(t, { queuedAtSubmit: true });
  await pane.show({ settledItems: baseRunning, busy: true, queued: [] });

  const sending = await pane.submit('follow up', 'sub-cancel');
  await pane.accept(sending, true);
  assert.equal(pane.view.steerItems.length, 1);
  assert.equal(pane.view.steerItems[0].steerLocal, true);

  // Server publishes the item in session.queued.
  await pane.show({
    settledItems: baseRunning,
    busy: true,
    queued: [{ id: 'sub-cancel', displayText: 'follow up', submittedAt: 10 }],
  });
  assert.equal(pane.view.steerItems.length, 1);
  assert.equal(pane.view.steerItems[0].steerLocal, undefined);

  // Another device cancels the queued prompt while the turn is still running: an empty queue reads the same as a
  // prompt the turn took, whose row lands behind the reply that was streaming. The bubble stands while the turn runs,
  // a reply settling included, and leaves when the turn ends (or changes, or the session restores).
  await pane.show({ settledItems: baseRunning, busy: true, queued: [] });
  assert.equal(pane.view.optimisticPrompts.length, 1);

  const movedOn = [...baseRunning, { kind: 'assistant', id: 'a2', text: 'continuing without cancelled prompt' }];
  await pane.show({ settledItems: movedOn, busy: true, queued: [] });
  assert.equal(pane.view.optimisticPrompts.length, 1, 'a reply settling is not the prompt leaving');
  await pane.show({ settledItems: movedOn, busy: false, queued: [] });
  assert.deepEqual(pane.view.optimisticPrompts, []);
  assert.deepEqual(pane.view.steerItems, []);

  // Cancelling as the turn goes idle releases immediately on that frame.
  const sendingIdle = await pane.submit('follow up idle cancel', 'sub-cancel-idle');
  await pane.accept(sendingIdle, true);
  await pane.show({
    settledItems: baseRunning,
    busy: true,
    queued: [{ id: 'sub-cancel-idle', displayText: 'follow up idle cancel', submittedAt: 20 }],
  });
  await pane.show({ settledItems: baseRunning, busy: false, queued: [] });
  assert.deepEqual(pane.view.optimisticPrompts, []);
  assert.deepEqual(pane.view.steerItems, []);
});

test('queued prompt seen in queued then dequeued and compacted/trimmed off the tail releases immediately', async (t) => {
  const pane = await mountPendingHarness(t, { queuedAtSubmit: true });
  await pane.show({ settledItems: baseRunning, busy: true, queued: [] });

  const sending = await pane.submit('trimmed follow up', 'sub-trim');
  await pane.accept(sending, true);

  await pane.show({
    settledItems: baseRunning,
    busy: true,
    queued: [{ id: 'sub-trim', displayText: 'trimmed follow up', submittedAt: 10 }],
  });

  // Mobile reconnects after compaction/trim: item left queued and is older than the new tail window.
  await pane.show({
    settledItems: [
      { kind: 'user', id: 'u50', text: 'much later' },
      { kind: 'assistant', id: 'a50', text: 'done' },
    ],
    busy: true,
    hasOlder: true,
    queued: [],
  });
  assert.deepEqual(pane.view.optimisticPrompts, []);
  assert.deepEqual(pane.view.steerItems, []);
});

test('accepted prompt never seen in queued releases on fresh authoritative trimmed tail after reconnect', async (t) => {
  const pane = await mountPendingHarness(t, { queuedAtSubmit: true });
  await pane.show({ settledItems: baseRunning, busy: true, hasOlder: false, queued: [], snapshotRevision: 1 });

  const sending = await pane.submit('sent before background', 'sub-bg-trim');
  await pane.accept(sending, true);

  // Still on the pre-accept snapshot: must stay visible as steerLocal until a post-accept snapshot arrives.
  assert.equal(pane.view.optimisticPrompts.length, 1);
  assert.equal(pane.view.steerItems.length, 1);
  assert.equal(pane.view.steerItems[0].steerLocal, true);

  // Reconnect lands with a newer trimmed tail (even while another turn is busy and without snapshotRevision change).
  await pane.show({
    settledItems: [
      { kind: 'user', id: 'u90', text: 'later turn' },
      { kind: 'assistant', id: 'a90', text: 'later reply' },
    ],
    busy: true,
    hasOlder: true,
    queued: [],
    snapshotRevision: 1,
  });
  assert.deepEqual(pane.view.optimisticPrompts, []);
  assert.deepEqual(pane.view.steerItems, []);
});

test('accepted queued prompt never seen in queued releases when session becomes idle with empty queued after accept', async (t) => {
  const pane = await mountPendingHarness(t, { queuedAtSubmit: true });
  await pane.show({ settledItems: baseRunning, busy: true, queued: [] });

  const sending = await pane.submit('sent before idle', 'sub-bg-idle');
  await pane.accept(sending, true);
  assert.equal(pane.view.steerItems.length, 1);

  // Reconnect snapshot: running turn finished and queue is empty (cancelled or compacted away).
  await pane.show({
    settledItems: [...baseRunning, { kind: 'turndone', id: 'd1' }],
    busy: false,
    queued: [],
  });
  assert.deepEqual(pane.view.optimisticPrompts, []);
  assert.deepEqual(pane.view.steerItems, []);
});

test('accepted prompt never seen in queued releases when authoritative snapshotRevision advances after accept', async (t) => {
  const pane = await mountPendingHarness(t, { queuedAtSubmit: true });
  await pane.show({ settledItems: baseRunning, busy: true, queued: [], snapshotRevision: 1 });

  const sending = await pane.submit('cancelled during disconnect', 'sub-rev');
  await pane.accept(sending, true);
  assert.equal(pane.view.steerItems.length, 1);

  // Same turn still running, same settled items, but fresh authoritative reconnect snapshot (rev 2) has empty queue.
  await pane.show({ settledItems: baseRunning, busy: true, queued: [], snapshotRevision: 2 });
  assert.deepEqual(pane.view.optimisticPrompts, []);
  assert.deepEqual(pane.view.steerItems, []);
});

test('accepted queued prompt never seen in queued releases when a different turnId is active with empty queued', async (t) => {
  const pane = await mountPendingHarness(t, { queuedAtSubmit: true });
  await pane.show({ settledItems: baseRunning, busy: true, queued: [], turnId: 'turn-1' });

  const sending = await pane.submit('missed during turn-1', 'sub-turn');
  await pane.accept(sending, true);
  assert.equal(pane.view.steerItems.length, 1);

  await pane.show({ settledItems: baseRunning, busy: true, queued: [], turnId: 'turn-2' });
  assert.deepEqual(pane.view.optimisticPrompts, []);
  assert.deepEqual(pane.view.steerItems, []);
});

test('in-flight submit (accepted: false) and accepted: true on pre-accept revision are NOT dropped prematurely', async (t) => {
  const pane = await mountPendingHarness(t, { queuedAtSubmit: true });
  await pane.show({ settledItems: baseRunning, busy: true, hasOlder: false, queued: [], snapshotRevision: 1 });

  const sending = await pane.submit('still in flight', 'sub-inflight');
  assert.equal(pane.view.optimisticPrompts[0].accepted, false);

  // Even if state progresses while RPC is still in flight (accepted: false), keep the bubble.
  await pane.show({
    settledItems: [{ kind: 'user', id: 'u20', text: 'newer' }],
    busy: false,
    hasOlder: true,
    queued: [],
    snapshotRevision: 2,
  });
  assert.equal(pane.view.optimisticPrompts.length, 1);
  assert.equal(pane.view.steerItems.length, 1);

  // RPC resolves accepted: true while still viewing snapshotRevision 2: baseline is captured on rev 2, NOT dropped!
  await pane.accept(sending, true);
  assert.equal(pane.view.optimisticPrompts.length, 1);
  assert.equal(pane.view.optimisticPrompts[0].accepted, true);
  assert.equal(pane.view.steerItems.length, 1);

  // Re-render on the exact same pre-accept snapshot revision 2: still NOT dropped.
  await pane.show({
    settledItems: [{ kind: 'user', id: 'u20', text: 'newer' }],
    busy: false,
    hasOlder: true,
    queued: [],
    snapshotRevision: 2,
  });
  assert.equal(pane.view.optimisticPrompts.length, 1);

  // Next revision arrives with the durable row -> settles cleanly.
  await pane.show({
    settledItems: [
      { kind: 'user', id: 'u20', text: 'newer' },
      { kind: 'user', id: 'sub-inflight', text: 'still in flight' },
    ],
    busy: true,
    hasOlder: true,
    queued: [],
    snapshotRevision: 3,
  });
  assert.deepEqual(pane.view.optimisticPrompts, []);
  assert.deepEqual(pane.view.steerItems, []);
});

test('accepted queued prompt is NOT dropped while running turn appends rows on a non-trimmed window or during restoreOwed/preview', async (t) => {
  const pane = await mountPendingHarness(t, { queuedAtSubmit: true });
  await pane.show({
    settledItems: baseRunning,
    busy: true,
    hasOlder: false,
    queued: [],
    turnId: 'turn-1',
    snapshotRevision: 1,
  });

  const sending = await pane.submit('waiting for queue echo', 'sub-wait');
  await pane.accept(sending, true);

  // Running turn appends another row on the same turn while queue echo has not arrived yet.
  const grown = [...baseRunning, { kind: 'assistant', id: 'a2', text: 'still working' }];
  await pane.show({
    settledItems: grown,
    busy: true,
    hasOlder: false,
    queued: [],
    turnId: 'turn-1',
    snapshotRevision: 1,
  });
  assert.equal(pane.view.optimisticPrompts.length, 1);
  assert.equal(pane.view.steerItems.length, 1);

  // Provisional preview or in-progress restore does not drop the prompt before the live snapshot arrives.
  await pane.show({
    settledItems: [],
    busy: false,
    hasOlder: true,
    queued: [],
    turnId: '',
    snapshotRevision: 2,
    restoring: true,
  });
  assert.equal(pane.view.optimisticPrompts.length, 1);

  await pane.show({
    settledItems: [],
    busy: false,
    hasOlder: true,
    queued: [],
    turnId: '',
    snapshotRevision: 2,
    snapshotPreview: true,
  });
  assert.equal(pane.view.optimisticPrompts.length, 1);
});

test('failed steer (steer: "failed") is NEVER dropped so user keeps "Send again"', async (t) => {
  const pane = await mountPendingHarness(t, { queuedAtSubmit: true });
  await pane.show({ settledItems: baseRunning, busy: true, queued: [], snapshotRevision: 1 });

  const sending = await pane.submit('retry me', 'sub-failed');
  await pane.accept(sending, false);
  assert.equal(pane.view.optimisticPrompts.length, 1);
  assert.equal(pane.view.optimisticPrompts[0].steer, 'failed');

  // Even across idle transition, trimmed tail, and snapshotRevision advance, failed steer stays.
  await pane.show({
    settledItems: [{ kind: 'user', id: 'u99', text: 'unrelated' }],
    busy: false,
    hasOlder: true,
    queued: [],
    snapshotRevision: 5,
  });
  assert.equal(pane.view.optimisticPrompts.length, 1);
  assert.equal(pane.view.steerItems.length, 1);
  assert.equal(pane.view.steerItems[0].steer, 'failed');
});

test('in-flight submit (accepted: false) seen in queued then dequeued is NOT dropped before RPC reply resolves', async (t) => {
  const pane = await mountPendingHarness(t, { queuedAtSubmit: true });
  await pane.show({ settledItems: baseRunning, busy: true, queued: [] });

  const sending = await pane.submit('in flight', 'sub-inflight-dequeue');
  assert.equal(pane.view.optimisticPrompts[0].accepted, false);

  // Queue echoes the item before the submit RPC reply arrives, then dequeues it.
  await pane.show({
    settledItems: baseRunning,
    busy: true,
    queued: [{ id: 'sub-inflight-dequeue', displayText: 'in flight', submittedAt: 10 }],
  });
  await pane.show({ settledItems: baseRunning, busy: true, queued: [] });
  assert.equal(pane.view.optimisticPrompts.length, 1, 'in-flight card stays until its RPC reply resolves');
  assert.equal(pane.view.optimisticPrompts[0].accepted, false);

  // Once the RPC resolves accepted: true on the same live busy turn, the prompt enters draining (not dropped prematurely mid-drain)
  // and releases cleanly once the turn finishes idle.
  await pane.accept(sending, true);
  assert.equal(pane.view.optimisticPrompts.length, 1);

  const replied = [...baseRunning, { kind: 'assistant', id: 'a2', text: 'reply without queued prompt' }];
  await pane.show({ settledItems: replied, busy: true, queued: [] });
  assert.equal(pane.view.optimisticPrompts.length, 1);
  await pane.show({ settledItems: replied, busy: false, queued: [] });
  assert.deepEqual(pane.view.optimisticPrompts, []);
  assert.deepEqual(pane.view.steerItems, []);
});

test('prompt dequeued before idle auto-clear compaction stays visible during compaction, then settles or releases', async (t) => {
  const pane = await mountPendingHarness(t, { queuedAtSubmit: true });
  await pane.show({ settledItems: baseRunning, busy: true, compacting: false, queued: [] });

  const sending = await pane.submit('after auto clear', 'sub-compact');
  await pane.accept(sending, true);
  await pane.show({
    settledItems: baseRunning,
    busy: true,
    compacting: false,
    queued: [{ id: 'sub-compact', displayText: 'after auto clear', submittedAt: 10 }],
  });

  // Turn ends, core dequeues the prompt on its own and runs idle auto-clear compaction (commandBusy/compacting: true).
  const ended = [...baseRunning, { kind: 'turndone', id: 'd1' }];
  await pane.show({ settledItems: ended, busy: false, compacting: true, queued: [] });
  assert.equal(pane.view.optimisticPrompts.length, 1, 'bubble stays visible while compaction runs');
  assert.equal(pane.view.steerItems.length, 1);

  // Compaction finishes and the prompt starts its turn with its durable row: settles seamlessly.
  await pane.show({
    settledItems: [...ended, { kind: 'user', id: 'sub-compact', text: 'after auto clear', fromQueue: true }],
    busy: true,
    compacting: false,
    queued: [],
  });
  assert.deepEqual(pane.view.optimisticPrompts, []);
  assert.deepEqual(pane.view.steerItems, []);

  // Second case: compaction ends idle without ever starting the prompt (refused/cancelled):
  // stays held across the brief post-compaction with_facts idle frame, then releases cleanly once a non-user row / turn / restore lands.
  const sending2 = await pane.submit('aborted in compact', 'sub-compact-abort');
  await pane.accept(sending2, true);
  await pane.show({
    settledItems: ended,
    busy: true,
    compacting: false,
    queued: [{ id: 'sub-compact-abort', displayText: 'aborted in compact', submittedAt: 20 }],
    snapshotRevision: 1,
  });
  await pane.show({ settledItems: ended, busy: false, compacting: true, queued: [], snapshotRevision: 1 });
  assert.equal(pane.view.optimisticPrompts.length, 1, 'held during compaction');
  await pane.show({ settledItems: ended, busy: false, compacting: false, queued: [], snapshotRevision: 1 });
  assert.equal(pane.view.optimisticPrompts.length, 1, 'held during post-compaction with_facts window');
  await pane.show({
    settledItems: [...ended, { kind: 'notice', id: 'n-abort', text: 'Compaction aborted' }],
    busy: false,
    compacting: false,
    queued: [],
    snapshotRevision: 1,
  });
  assert.deepEqual(pane.view.optimisticPrompts, [], 'released once non-user row lands after compaction');
  assert.deepEqual(pane.view.steerItems, []);
});

test('prompts read while a reply streams keep their bubbles through that reply settling until their rows land', async (t) => {
  const pane = await mountPendingHarness(t, { queuedAtSubmit: true });
  await pane.show({ settledItems: baseRunning, busy: true, turnId: 'turn-1', queued: [] });
  const first = await pane.submit('first steer', 'sub-s1');
  await pane.accept(first, true);
  const second = await pane.submit('second steer', 'sub-s2');
  await pane.accept(second, true);
  const queued = [
    { id: 'sub-s1', displayText: 'first steer', submittedAt: 10 },
    { id: 'sub-s2', displayText: 'second steer', submittedAt: 11 },
  ];
  await pane.show({ settledItems: baseRunning, busy: true, turnId: 'turn-1', queued });

  // The core's order: the queue empties, the reply that was streaming is stored, then the prompts' rows.
  await pane.show({ settledItems: baseRunning, busy: true, turnId: 'turn-1', queued: [] });
  const replied = [...baseRunning, { kind: 'assistant', id: 'a2', text: 'the reply that was streaming' }];
  await pane.show({ settledItems: replied, busy: true, turnId: 'turn-1', queued: [] });
  assert.deepEqual(
    pane.view.steerItems.map((item) => item.id),
    ['sub-s1', 'sub-s2'],
    'neither bubble leaves the transcript before its row is there'
  );

  await pane.show({
    settledItems: [
      ...replied,
      { kind: 'user', id: 'sub-s1', text: 'first steer', steered: true },
      { kind: 'user', id: 'sub-s2', text: 'second steer', steered: true },
    ],
    busy: true,
    turnId: 'turn-1',
    queued: [],
  });
  assert.deepEqual(pane.view.optimisticPrompts, []);
  assert.deepEqual(pane.view.steerItems, []);
});

test('two-prompt drain holds second bubble while first settles, and releases if second never lands', async (t) => {
  const pane = await mountPendingHarness(t, { queuedAtSubmit: true });
  await pane.show({ settledItems: baseRunning, busy: true, queued: [] });

  const sending = await pane.submit('second in drain', 'sub-drain-2');
  await pane.accept(sending, true);
  await pane.show({
    settledItems: baseRunning,
    busy: true,
    queued: [
      { id: 'sub-drain-1', displayText: 'first in drain', submittedAt: 5 },
      { id: 'sub-drain-2', displayText: 'second in drain', submittedAt: 6 },
    ],
  });

  // Both leave queued together; first durable row lands first.
  const withFirst = [...baseRunning, { kind: 'user', id: 'sub-drain-1', text: 'first in drain', steered: true }];
  await pane.show({ settledItems: withFirst, busy: true, queued: [] });
  assert.equal(pane.view.optimisticPrompts.length, 1, 'second stays while cohort drains');

  // If the turn ends without the second row ever landing, release cleanly (no zombie).
  const withoutSecond = [...withFirst, { kind: 'assistant', id: 'a2', text: 'reply without second' }];
  await pane.show({ settledItems: withoutSecond, busy: true, queued: [] });
  assert.equal(pane.view.optimisticPrompts.length, 1);
  await pane.show({ settledItems: withoutSecond, busy: false, queued: [] });
  assert.deepEqual(pane.view.optimisticPrompts, []);
  assert.deepEqual(pane.view.steerItems, []);
});

test('failed steer (lost submit reply) releases when matching durable row settles or appears in queued', async (t) => {
  // Synchronous render-level projection drops a failed steer as soon as its settled row exists.
  const failedItem = {
    id: 'sub-lost-reply',
    kind: 'user',
    text: 'delivered anyway',
    pending: true,
    accepted: false,
    submittedAt: 10,
    queuedBehindTurn: true,
    steer: 'failed',
  };
  assert.deepEqual(
    pendingPromptTranscriptItems(
      [failedItem],
      [...baseRunning, { kind: 'user', id: 'sub-lost-reply', text: 'delivered anyway' }]
    ),
    [],
    'pendingPromptTranscriptItems hides failed steer once durable row exists'
  );

  // Hook-level release when durable row arrives after lost reply.
  const pane = await mountPendingHarness(t, { queuedAtSubmit: true });
  await pane.show({ settledItems: baseRunning, busy: true, queued: [] });
  const sending = await pane.submit('delivered anyway', 'sub-lost-reply');
  await pane.accept(sending, false);
  assert.equal(pane.view.optimisticPrompts[0].steer, 'failed');

  await pane.show({
    settledItems: [...baseRunning, { kind: 'user', id: 'sub-lost-reply', text: 'delivered anyway', steered: true }],
    busy: true,
    queued: [],
  });
  assert.deepEqual(pane.view.optimisticPrompts, []);
  assert.deepEqual(pane.view.steerItems, []);

  // Hook-level release when matching entry appears in queued after lost reply, so later cancel leaves no stale "Send again".
  const sendingQueued = await pane.submit('queued anyway', 'sub-lost-queued');
  await pane.accept(sendingQueued, false);
  assert.equal(pane.view.optimisticPrompts[0].steer, 'failed');

  await pane.show({
    settledItems: baseRunning,
    busy: true,
    queued: [{ id: 'sub-lost-queued', displayText: 'queued anyway', submittedAt: 20 }],
  });
  assert.deepEqual(pane.view.optimisticPrompts, [], 'stale failed twin removed once real queued entry appears');
  assert.equal(pane.view.steerItems.length, 1);
  assert.equal(pane.view.steerItems[0].steer, 'pending');

  await pane.show({ settledItems: baseRunning, busy: true, queued: [] });
  assert.deepEqual(pane.view.steerItems, [], 'cancelling real queued entry leaves no revived Send again card');
});

test('real multi-prompt drain keeps both bubbles visible when queued: [] arrives before first durable user row', async (t) => {
  const pane = await mountPendingHarness(t, { queuedAtSubmit: true });
  await pane.show({ settledItems: baseRunning, busy: true, queued: [], turnId: 'turn-1' });

  const sending1 = await pane.submit('first steer', 'sub-m1');
  await pane.accept(sending1, true);
  const sending2 = await pane.submit('second steer', 'sub-m2');
  await pane.accept(sending2, true);

  await pane.show({
    settledItems: baseRunning,
    busy: true,
    turnId: 'turn-1',
    queued: [
      { id: 'sub-m1', displayText: 'first steer', submittedAt: 10 },
      { id: 'sub-m2', displayText: 'second steer', submittedAt: 11 },
    ],
  });
  assert.equal(pane.view.steerItems.length, 2);

  const order = () => pane.view.steerItems.map((item) => item.id);
  const [first, second] = pane.view.steerItems.map((item) => item.queueEntry);
  const publish = (queued) => pane.show({ settledItems: baseRunning, busy: true, turnId: 'turn-1', queued });
  const third = { id: 'other', displayText: 'another device', priority: 'later' };
  await publish([first, second, third]);
  await publish([first, third]);
  assert.deepEqual(order(), ['sub-m1', 'sub-m2', 'other'], 'removing a later item does not displace the head');
  await publish([{ ...third, priority: 'now' }, first]);
  assert.deepEqual(order(), ['other', 'sub-m1', 'sub-m2'], 'the retained entry stays behind its predecessor');
  await publish([first, second]);
  await pane.show({
    settledItems: baseRunning,
    busy: true,
    turnId: 'turn-1',
    queued: [{ id: 'sub-m2', displayText: 'second steer', submittedAt: 11 }],
  });
  assert.deepEqual(order(), ['sub-m1', 'sub-m2'], 'the first dequeue does not reverse the bubbles');
  assert.equal(pane.view.steerItems[0].steerLocal, true, 'the drained prompt no longer offers queue actions');

  // Core dequeues both prompts (queued: []) BEFORE the agent commits the first durable user row.
  await pane.show({ settledItems: baseRunning, busy: true, turnId: 'turn-1', queued: [] });
  assert.equal(pane.view.optimisticPrompts.length, 2, 'both bubbles stay visible across empty-queue handoff');
  assert.deepEqual(order(), ['sub-m1', 'sub-m2']);

  // First durable user row lands: sub-m1 settles cleanly, sub-m2 stays visible.
  const withFirst = [...baseRunning, { kind: 'user', id: 'sub-m1', text: 'first steer', steered: true }];
  await pane.show({ settledItems: withFirst, busy: true, turnId: 'turn-1', queued: [] });
  assert.deepEqual(
    pane.view.optimisticPrompts.map((item) => item.id),
    ['sub-m2']
  );
  assert.deepEqual(
    pane.view.steerItems.map((item) => item.id),
    ['sub-m2']
  );

  // Second durable user row lands: sub-m2 settles cleanly with zero flicker.
  await pane.show({
    settledItems: [...withFirst, { kind: 'user', id: 'sub-m2', text: 'second steer', steered: true }],
    busy: true,
    turnId: 'turn-1',
    queued: [],
  });
  assert.deepEqual(pane.view.optimisticPrompts, []);
  assert.deepEqual(pane.view.steerItems, []);
});

test('queue echo before RPC reply records baseline so hasOlder drain keeps bubbles and skipped-idle turn change releases zombie', async (t) => {
  // Case A: hasOlder: true — two prompts seen in queued before RPC replies resolve, both leave queued before replies arrive,
  // then replies resolve accepted: true before first durable user row. Both must stay visible (not misclassified as trimmed).
  const pane = await mountPendingHarness(t, { queuedAtSubmit: true });
  await pane.show({
    settledItems: baseRunning,
    busy: true,
    hasOlder: true,
    turnId: 'turn-1',
    queued: [],
    snapshotRevision: 1,
  });

  const sending1 = await pane.submit('pre-ack 1', 'sub-r3-pre1');
  const sending2 = await pane.submit('pre-ack 2', 'sub-r3-pre2');
  assert.equal(pane.view.optimisticPrompts[0].accepted, false);
  assert.equal(pane.view.optimisticPrompts[1].accepted, false);

  // Queue echoes both prompts while RPC replies are still pending.
  await pane.show({
    settledItems: baseRunning,
    busy: true,
    hasOlder: true,
    turnId: 'turn-1',
    queued: [
      { id: 'sub-r3-pre1', displayText: 'pre-ack 1', submittedAt: 10 },
      { id: 'sub-r3-pre2', displayText: 'pre-ack 2', submittedAt: 11 },
    ],
    snapshotRevision: 1,
  });

  // Both leave queued before either RPC reply arrives.
  await pane.show({
    settledItems: baseRunning,
    busy: true,
    hasOlder: true,
    turnId: 'turn-1',
    queued: [],
    snapshotRevision: 1,
  });
  assert.equal(pane.view.optimisticPrompts.length, 2);

  // Both RPC replies resolve accepted: true before the first durable user row lands.
  await pane.accept(sending1, true);
  await pane.accept(sending2, true);
  assert.deepEqual(
    pane.view.optimisticPrompts.map((item) => item.id),
    ['sub-r3-pre1', 'sub-r3-pre2'],
    'recorded pre-accept baseline prevents false trimmedPastBaseline drop on hasOlder: true'
  );

  // Durable rows land one by one.
  const withFirst = [...baseRunning, { kind: 'user', id: 'sub-r3-pre1', text: 'pre-ack 1', steered: true }];
  await pane.show({
    settledItems: withFirst,
    busy: true,
    hasOlder: true,
    turnId: 'turn-1',
    queued: [],
    snapshotRevision: 1,
  });
  assert.deepEqual(
    pane.view.optimisticPrompts.map((item) => item.id),
    ['sub-r3-pre2']
  );

  await pane.show({
    settledItems: [...withFirst, { kind: 'user', id: 'sub-r3-pre2', text: 'pre-ack 2', steered: true }],
    busy: true,
    hasOlder: true,
    turnId: 'turn-1',
    queued: [],
    snapshotRevision: 1,
  });
  assert.deepEqual(pane.view.optimisticPrompts, []);
  assert.deepEqual(pane.view.steerItems, []);

  // Case B: untrimmed transcript (hasOlder: false) — prompt seen in queued on turn-1 before RPC reply,
  // leaves queued and React skips the intervening idle frame directly to turn-2 -> recorded turnId baseline detects turnChanged.
  await pane.show({
    settledItems: baseRunning,
    busy: true,
    hasOlder: false,
    turnId: 'turn-1',
    queued: [],
    snapshotRevision: 2,
  });
  const sendingTurnSkip = await pane.submit('turn skip pre-ack', 'sub-r3-turn-skip');
  await pane.show({
    settledItems: baseRunning,
    busy: true,
    hasOlder: false,
    turnId: 'turn-1',
    queued: [{ id: 'sub-r3-turn-skip', displayText: 'turn skip pre-ack', submittedAt: 20 }],
    snapshotRevision: 2,
  });
  await pane.show({
    settledItems: baseRunning,
    busy: true,
    hasOlder: false,
    turnId: 'turn-2',
    queued: [],
    snapshotRevision: 2,
  });
  assert.equal(pane.view.optimisticPrompts.length, 1, 'still in flight until RPC reply resolves');

  await pane.accept(sendingTurnSkip, true);
  assert.deepEqual(
    pane.view.optimisticPrompts,
    [],
    'pre-accept baseline turnId detects turnChanged and releases zombie'
  );
  assert.deepEqual(pane.view.steerItems, []);
});

test('lost RPC reply after queue echo + remote cancel releases instead of sticking as Send again', async (t) => {
  const pane = await mountPendingHarness(t, { queuedAtSubmit: true });
  await pane.show({ settledItems: baseRunning, busy: true, turnId: 'turn-1', queued: [], snapshotRevision: 1 });

  // Case A: prompt observed in queued while RPC is in flight, cancelled remotely before RPC fails with opOutcomeUnknown (false).
  const sending = await pane.submit('cancelled before lost reply', 'sub-r3-lost-cancel');
  await pane.show({
    settledItems: baseRunning,
    busy: true,
    turnId: 'turn-1',
    queued: [{ id: 'sub-r3-lost-cancel', displayText: 'cancelled before lost reply', submittedAt: 10 }],
    snapshotRevision: 1,
  });

  // Remote device cancels it while RPC is still in flight.
  await pane.show({ settledItems: baseRunning, busy: true, turnId: 'turn-1', queued: [], snapshotRevision: 1 });
  assert.equal(pane.view.optimisticPrompts.length, 1);

  // RPC reply fails -> keepFailedSteer sets steer: 'failed'.
  await pane.accept(sending, false);
  assert.equal(pane.view.optimisticPrompts.length, 1, 'holds briefly during live busy-turn drain window');

  // Once the turn finishes idle / restores, the already-seen prompt releases cleanly (NOT permanent Send again).
  await pane.show({
    settledItems: [...baseRunning, { kind: 'assistant', id: 'a2', text: 'turn moved on' }],
    busy: false,
    turnId: 'turn-1',
    queued: [],
    snapshotRevision: 1,
  });
  assert.deepEqual(pane.view.optimisticPrompts, [], 'seen-in-queue failed steer releases when the turn ends');
  assert.deepEqual(pane.view.steerItems, []);

  // Case B: seen in queued, cancelled remotely, authoritative restore arrives before/after RPC failure -> releases immediately.
  const sendingRestore = await pane.submit('cancelled then restored', 'sub-r3-lost-restore');
  await pane.show({
    settledItems: baseRunning,
    busy: true,
    turnId: 'turn-1',
    queued: [{ id: 'sub-r3-lost-restore', displayText: 'cancelled then restored', submittedAt: 20 }],
    snapshotRevision: 2,
  });
  await pane.show({ settledItems: baseRunning, busy: true, turnId: 'turn-1', queued: [], snapshotRevision: 3 });
  await pane.accept(sendingRestore, false);
  assert.deepEqual(
    pane.view.optimisticPrompts,
    [],
    'seen-in-queue failed steer releases immediately after authoritative snapshot advance'
  );
  assert.deepEqual(pane.view.steerItems, []);

  // Case C: genuinely failed steer NEVER seen in queued or settledIds STILL stays as Send again across idle & restore.
  const sendingRealFail = await pane.submit('genuinely failed', 'sub-r3-real-fail');
  await pane.accept(sendingRealFail, false);
  await pane.show({ settledItems: baseRunning, busy: false, turnId: '', queued: [], snapshotRevision: 5 });
  assert.equal(pane.view.optimisticPrompts.length, 1);
  assert.equal(pane.view.optimisticPrompts[0].steer, 'failed');
  assert.equal(pane.view.steerItems.length, 1);
  assert.equal(pane.view.steerItems[0].steer, 'failed');
});
