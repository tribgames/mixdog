import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test, { after } from 'node:test';
import React, { act, useState } from 'react';
import { installTestDom } from './test-support/test-dom.mjs';

// Transitive component imports load react-dom before a test mounts; give its
// one-time DOM detection a window. Each test still owns a fresh one.
const { restore: restoreBootstrapDom } = installTestDom(null);
after(restoreBootstrapDom);
const [
  { steerPromptItems, pendingPromptTranscriptItems, promptWaitsBehindActiveTurn },
  { appendLiveTranscriptRows, projectSettledTranscriptRows },
  { transcriptTurnKeys },
  { SteerStatus },
  { SteerContext, useSteerActions },
  { useConversationComposerActions },
  { createSlashExecutor },
  { stashComposerDraft, takeRejectedComposerSubmissionRecoveries },
  { renumberRestoredAttachments, restoreAttachmentsFromRecord },
  { useConversationPendingPrompts },
  { useTranscriptRows },
  { useConversationSteering },
  { noteCarried },
] = await Promise.all([
  import('./conversation-prompt-items.ts'),
  import('./transcript-rows.ts'),
  import('./renderer-logic.mjs'),
  import('./transcript-steer-status.tsx'),
  import('./steer-actions.ts'),
  import('./conversation-support.tsx'),
  import('./composer-slash-executor.ts'),
  import('./composer-draft.ts'),
  import('./composer-attachment-restore.ts'),
  import('./use-conversation-pending-prompts.ts'),
  import('./use-conversation-rows.ts'),
  import('./use-conversation-steering.ts'),
  import('./list-carry.ts'),
]);

function mount(t) {
  const { document, root } = installTestDom(t, {
    expose: ['HTMLElement', 'Element', 'Node', 'MouseEvent', 'Event'],
    rootId: 'root',
  });
  return { document, root };
}

function rowsFor(items, { steerItems = [], liveItem = null, thinking = true } = {}) {
  const settled = projectSettledTranscriptRows({
    sessionKey: 's',
    items,
    turnKeys: transcriptTurnKeys(items),
    failedTurns: new Set(),
  });
  return appendLiveTranscriptRows({ sessionKey: 's', settled, steerItems, liveItem, thinking });
}

const prompt = { kind: 'user', id: 'p1', text: 'explain the change' };
const streaming = { kind: 'assistant', id: 'a1', text: 'The change moves the queue', streaming: true };

test('a message sent while the reply streams is a bubble right away, below the reply and above the working row', () => {
  // The composer's submit, behind the running turn, before the runtime
  // publishes it in its queue.
  const optimistic = {
    id: 'sub-1',
    kind: 'user',
    text: 'add a one-line summary',
    pending: true,
    accepted: false,
    submittedAt: 10,
    queuedBehindTurn: true,
  };
  const local = steerPromptItems([], pendingPromptTranscriptItems([optimistic], [prompt]));
  assert.equal(local.length, 1);
  assert.equal(local[0].steer, 'pending');
  assert.equal(local[0].steerLocal, true, 'not in the session queue yet');
  // Published: the queue entry replaces its local twin under the same id.
  const queued = steerPromptItems(
    [{ id: 'sub-1', displayText: 'add a one-line summary', submittedAt: 10 }],
    pendingPromptTranscriptItems([optimistic], [prompt])
  );
  assert.equal(queued.length, 1);
  assert.equal(queued[0].steerLocal, undefined);
  assert.equal(queued[0].steer, 'pending');

  const rows = rowsFor([prompt], { steerItems: queued, liveItem: streaming });
  assert.deepEqual(
    rows.map((row) => row._tag),
    ['UserMessage', 'AssistantPart', 'TurnGap', 'UserMessage', 'Thinking']
  );
  assert.equal(rows[3].item.text, 'add a one-line summary');
  assert.equal(rows.at(-1)._tag, 'Thinking', 'the working row stays last');

  // The model reads it after the streamed message ends and continues the same
  // turn: the durable row lands where the bubble stood, under the same keys.
  const delivered = rowsFor(
    [
      prompt,
      { ...streaming, streaming: false },
      { kind: 'user', id: 'sub-1', text: 'add a one-line summary', steered: true },
    ],
    { liveItem: { kind: 'assistant', id: 'a2', text: 'Summary:', streaming: true } }
  );
  const bubble = delivered.find((row) => row._tag === 'UserMessage' && row.item.id === 'sub-1');
  assert.equal(bubble.key, rows[3].key, 'no remount when the bubble settles');
  assert.equal(bubble.item.steered, true);
  assert.equal(delivered.at(-1).key, rows.at(-1).key, 'the working row keeps its identity');
});

async function mountSendPane(t, { queuedAtSubmit = false } = {}) {
  const { root } = mount(t);
  const view = { rows: [], actions: null, followed: 0 };
  const host = { reply: null };
  const refs = {
    armFollowOnSubmitRef: {
      current: () => {
        view.followed += 1;
      },
    },
    composerActions: {
      current: {
        invokeResult: (action) => action(),
        submit: () =>
          new Promise((resolve) => {
            host.reply = resolve;
          }),
      },
    },
    draftModeRef: { current: false },
    goalSubmission: { current: null },
    goalSubmitScopeRef: { current: 's' },
    queuedBehindTurnAtSubmit: { current: queuedAtSubmit },
    routeSessionIdRef: { current: 's' },
    suppressDraftSubmitPaintHandoff: { current: false },
  };
  function Pane({ settledItems, busy, queued, liveItem }) {
    const [optimisticPrompts, setOptimisticPrompts] = useState([]);
    const pending = useConversationPendingPrompts({
      optimisticPrompts,
      setOptimisticPrompts,
      settledItems,
      queued,
      transcriptSessionKey: 's',
      promotedOwnDraft: { current: false },
    });
    view.actions = useConversationComposerActions({
      ...refs,
      goalSubmission: pending.goalSubmission,
      goalSubmitScopeRef: pending.goalSubmitScopeRef,
      setOptimisticPrompts,
    });
    view.clock = pending.optimisticActivityStartedAt;
    view.rows = useTranscriptRows({
      identity: 's',
      sessionKey: 's',
      settledItems,
      settledRowItems: settledItems,
      failedTurnKeys: [],
      precomputedTurnKeys: null,
      pendingItems: pending.transcriptPendingPromptItems,
      steerItems: pending.steerItems,
      liveItem,
      busy,
      commandBusy: false,
      commandActivityVisible: false,
      optimisticActivityStartedAt: pending.optimisticActivityStartedAt,
    }).transcriptRows;
    return null;
  }
  const show = ({ settledItems, busy = false, queued = [], liveItem = null }) =>
    act(async () => root.render(React.createElement(Pane, { settledItems, busy, queued, liveItem })));
  const shape = () => view.rows.map((row) => `${row._tag}:${row.key}`);
  const banded = () => view.rows.at(-1)?._tag === 'Thinking';
  const bubble = (id) => view.rows.find((row) => row._tag === 'UserMessage' && String(row.item.id) === id);
  return { view, host, show, shape, banded, bubble };
}

test('continuing a failed response follows the live tail without an optimistic prompt', async (t) => {
  const pane = await mountSendPane(t);
  await pane.show({ settledItems: [] });
  window.mixdogDesktop = { invokeCapability: async () => ({ value: true }) };
  await act(async () => {
    await pane.view.actions.composerResumeTurn('attempt:failed');
  });
  assert.equal(pane.view.followed, 1);
  assert.deepEqual(pane.shape(), []);
});

const finished = [prompt, { kind: 'assistant', id: 'a0', text: 'Done.' }];
const sentRow = { kind: 'user', id: 'sub-1', text: 'next step' };

test("a New task draft's follow-up the new session queues shows once, as its steering bubble below the running reply", async (t) => {
  // A draft's submit never waits behind a turn: the session it joins does not exist yet.
  const pane = await mountSendPane(t, { queuedAtSubmit: promptWaitsBehindActiveTurn(true, { busy: true }) });
  await pane.show({ settledItems: [] });
  let sending;
  await act(async () => {
    sending = pane.view.actions.composerSubmit('add a one-line summary', { id: 'sub-2', submittedAt: 10 });
  });
  await act(async () => {
    pane.host.reply(true);
    await sending;
  });
  // The draft became the session: its first prompt's turn streams and the follow-up waits in its queue.
  await pane.show({
    settledItems: [prompt],
    busy: true,
    queued: [{ id: 'sub-2', displayText: 'add a one-line summary', submittedAt: 10 }],
    liveItem: streaming,
  });
  assert.deepEqual(
    pane.view.rows.map((row) => row._tag),
    ['UserMessage', 'AssistantPart', 'TurnGap', 'UserMessage', 'Thinking']
  );
  assert.equal(pane.view.rows[1].item.id, 'a1', 'the running reply stays under its own prompt');
  assert.equal(pane.bubble('sub-2').item.steer, 'pending', 'the follow-up is the queued message, with its actions');
  assert.equal(pane.view.clock, 0, 'the follow-up does not run a submit clock of its own');
});

test('an idle send: the bubble holds the band until the core states the running turn, in the state that brings its row', async (t) => {
  const pane = await mountSendPane(t);
  await pane.show({ settledItems: finished });
  let sending;
  await act(async () => {
    sending = pane.view.actions.composerSubmit('next step', { id: 'sub-1' });
  });
  const submitted = pane.shape();
  assert.ok(pane.bubble('sub-1')?.item.pending, 'the bubble shows at the submit');
  assert.ok(pane.banded(), 'the pending bubble brings the band');
  // The core's reply: the start is accepted; nothing it states has changed yet.
  await act(async () => {
    pane.host.reply(true);
    await sending;
  });
  assert.deepEqual(pane.shape(), submitted, 'the reply moves nothing');
  // One state: the row and the turn's start. The rows are the submit's, keys
  // and all — the running turn takes the band over in the same commit.
  await pane.show({ settledItems: [...finished, sentRow], busy: true });
  assert.deepEqual(pane.shape(), submitted);
  assert.equal(pane.bubble('sub-1').item.pending, undefined, 'the durable row stands in the bubble');
  // The turn ends: the band goes with the core's busy, nothing else holds it.
  const next = [...finished, sentRow, { kind: 'assistant', id: 'a1', text: 'Next.' }, { kind: 'turndone', id: 'd1' }];
  await pane.show({ settledItems: next });
  assert.equal(pane.banded(), false);
});

test('a row that arrives without busy ends the bubble and its activity clock in that same state, no timer involved', async (t) => {
  // Mocked timers that are never advanced: nothing may wait on one.
  t.mock.timers.enable({ apis: ['setTimeout', 'setInterval', 'Date'], now: 1_000 });
  const pane = await mountSendPane(t);
  await pane.show({ settledItems: finished });
  let sending;
  await act(async () => {
    sending = pane.view.actions.composerSubmit('next step', { id: 'sub-1' });
  });
  assert.ok(pane.view.clock > 0, 'the pending bubble runs the activity clock');
  assert.ok(pane.banded());
  await act(async () => {
    pane.host.reply(true);
    await sending;
  });
  // The pane's own durable row, and the core states no running turn (a
  // prompt that starts none): the bubble and its band end here.
  await pane.show({ settledItems: [...finished, sentRow] });
  assert.equal(pane.bubble('sub-1').item.pending, undefined, 'the durable row stands in the bubble');
  assert.equal(pane.view.clock, 0, 'the activity clock is cleared');
  assert.equal(pane.banded(), false, 'no band without the core stating a running turn');
});

test('a refused start takes the bubble and its band back out; the transcript is as before the send', async (t) => {
  const pane = await mountSendPane(t);
  await pane.show({ settledItems: finished });
  const before = pane.shape();
  let sending;
  await act(async () => {
    sending = pane.view.actions.composerSubmit('next step', { id: 'sub-1' });
  });
  assert.ok(pane.banded());
  await act(async () => {
    pane.host.reply(false);
    await sending;
  });
  assert.deepEqual(pane.shape(), before, 'no bubble, no band: the core shows no row for a refused start');
});

test('a queued send stays one bubble through its drain, and the band keeps its room from the turn it waited for to its own', async (t) => {
  const running = [prompt, { kind: 'assistant', id: 'a0', text: 'Working on it' }];
  const pane = await mountSendPane(t, { queuedAtSubmit: true });
  await pane.show({ settledItems: running, busy: true });
  let sending;
  await act(async () => {
    sending = pane.view.actions.composerSubmit('next step', { id: 'sub-1' });
  });
  const key = pane.bubble('sub-1')?.key;
  assert.ok(key, 'the queued bubble shows at the submit');
  await act(async () => {
    pane.host.reply(true);
    await sending;
  });
  const entry = { id: 'sub-1', displayText: 'next step', submittedAt: 5 };
  await pane.show({ settledItems: running, busy: true, queued: [entry] });
  assert.equal(pane.bubble('sub-1')?.key, key, "the queue entry takes its twin's place");
  // The running turn ends with the entry still queued.
  const ended = [...running, { kind: 'turndone', id: 'd0' }];
  await pane.show({ settledItems: ended, queued: [entry] });
  assert.equal(pane.bubble('sub-1')?.key, key);
  assert.equal(pane.banded(), true, 'the core starts the waiting message next: the band keeps its room');
  assert.equal(pane.view.rows.at(-1).active, false, 'nothing runs meanwhile: no line stands in it');
  // The drain publishes dequeue, durable row, and turn start in one state.
  await pane.show({ settledItems: [...ended, sentRow], busy: true });
  assert.equal(pane.bubble('sub-1')?.key, key, 'the durable row lands where the bubble stood');
  assert.equal(pane.bubble('sub-1').item.pending, undefined);
  assert.equal(pane.view.rows.at(-1).active, true, 'the running turn brings the band');
});

test('a waiting message no turn takes (an update holds the queue, the core is gone) keeps the band its room for two seconds, without a line', async (t) => {
  t.mock.timers.enable({ apis: ['setTimeout'] });
  const running = [prompt, { kind: 'assistant', id: 'a0', text: 'Working on it' }];
  const ended = [...running, { kind: 'turndone', id: 'd0' }];
  const entry = { id: 'sub-1', displayText: 'next step', submittedAt: 5 };
  const pane = await mountSendPane(t);
  const band = () => (pane.banded() ? pane.view.rows.at(-1).active : null);
  for (const run of ['first', 'second']) {
    await pane.show({ settledItems: running, busy: true, queued: [entry] });
    assert.equal(band(), true, `${run} run: the turn runs`);
    await pane.show({ settledItems: ended, queued: [entry] });
    assert.equal(band(), false, `${run} run: room, no line`);
    await act(async () => t.mock.timers.tick(1_900));
    await pane.show({ settledItems: ended, queued: [entry] });
    assert.equal(band(), false, `${run} run: a state told again does not prolong it`);
    await act(async () => t.mock.timers.tick(100));
    assert.equal(band(), null, `${run} run: the room is let go`);
    await pane.show({ settledItems: ended, queued: [entry] });
    assert.equal(band(), null, `${run} run: and stays gone`);
  }
});

test('a message waiting in an idle session brings no band of its own, and one taken back takes the band that stood', async (t) => {
  const running = [prompt, { kind: 'assistant', id: 'a0', text: 'Working on it' }];
  const ended = [...running, { kind: 'turndone', id: 'd0' }];
  const entry = { id: 'sub-1', displayText: 'next step', submittedAt: 5 };
  const opened = await mountSendPane(t);
  await opened.show({ settledItems: ended, queued: [entry] });
  assert.ok(opened.bubble('sub-1'), 'the waiting message shows');
  assert.equal(opened.banded(), false, 'no turn ran here');
  await opened.show({ settledItems: running, busy: true, queued: [entry] });
  await opened.show({ settledItems: ended, queued: [entry] });
  assert.equal(opened.banded(), true);
  await opened.show({ settledItems: ended });
  assert.equal(opened.banded(), false, 'nothing runs next');
});

test('a message the running turn took in stops waiting with the row that carries its submission id', async (t) => {
  const running = [prompt, { kind: 'assistant', id: 'a0', text: 'Working on it' }];
  const pane = await mountSendPane(t, { queuedAtSubmit: true });
  await pane.show({ settledItems: running, busy: true });
  let sending;
  await act(async () => {
    sending = pane.view.actions.composerSubmit('next step', { id: 'sub-1' });
  });
  await act(async () => {
    pane.host.reply(true);
    await sending;
  });
  await pane.show({
    settledItems: running,
    busy: true,
    queued: [{ id: 'sub-1', displayText: 'next step', submittedAt: 5 }],
  });
  // The turn reads it at a step boundary: the entry leaves the queue and its
  // row lands under the submission id. The bounded live window has dropped the
  // first prompt meanwhile: where the row lies among the user rows says nothing.
  const steered = { kind: 'user', id: 'sub-1', text: 'next step', steered: true };
  await pane.show({ settledItems: [running[1], steered], busy: true });
  const waiting = () => pane.view.rows.filter((row) => row._tag === 'UserMessage' && row.item.steer);
  assert.deepEqual(waiting(), [], 'no bubble offers "Send now" for a message the model read');
  assert.equal(pane.bubble('sub-1').item.steered, true, 'its durable row stands in the transcript');
  // The reply and the turn's end change nothing about it.
  await pane.show({
    settledItems: [running[1], steered, { kind: 'assistant', id: 'a1', text: 'Next.' }, { kind: 'turndone', id: 'd1' }],
  });
  assert.deepEqual(waiting(), []);
});

test("a queued message keeps its bubble when another device's row lands, until its own row", async (t) => {
  const running = [prompt, { kind: 'assistant', id: 'a0', text: 'Working on it' }];
  const pane = await mountSendPane(t, { queuedAtSubmit: true });
  await pane.show({ settledItems: running, busy: true });
  let sending;
  await act(async () => {
    sending = pane.view.actions.composerSubmit('next step', { id: 'sub-1' });
  });
  await act(async () => {
    pane.host.reply(true);
    await sending;
  });
  // Another device's row lands before this pane's entry appears in the queue.
  const other = { kind: 'user', id: 'pc-1', text: 'sent on the PC', steered: true };
  await pane.show({ settledItems: [...running, other], busy: true });
  assert.ok(pane.bubble('sub-1')?.item.pending, "the other device's row does not take the bubble away");
  // Published in the queue; the other device's turn ends while this pane's entry still waits.
  const entry = { id: 'sub-1', displayText: 'next step', submittedAt: 5 };
  await pane.show({ settledItems: [...running, other], busy: true, queued: [entry] });
  const key = pane.bubble('sub-1')?.key;
  assert.ok(key, 'the queued bubble shows');
  const ended = [...running, other, { kind: 'assistant', id: 'a1', text: 'Ok.' }, { kind: 'turndone', id: 'd1' }];
  await pane.show({ settledItems: ended, queued: [entry] });
  assert.ok(pane.bubble('sub-1')?.item.pending, 'nor does the end of the turn while still queued');
  await pane.show({ settledItems: [...ended, sentRow], busy: true });
  assert.equal(pane.bubble('sub-1').item.pending, undefined, 'its own row stands in the bubble');
  assert.equal(
    pane.view.rows.filter((row) => row._tag === 'UserMessage' && String(row.item.id) === 'sub-1').length,
    1,
    'once'
  );
});

test('a delivered message does not come back as a queued bubble when the settled rows later shrink', async (t) => {
  const running = [prompt, { kind: 'assistant', id: 'a0', text: 'Working on it' }];
  const pane = await mountSendPane(t, { queuedAtSubmit: true });
  await pane.show({ settledItems: running, busy: true });
  let sending;
  await act(async () => {
    sending = pane.view.actions.composerSubmit('next step', { id: 'sub-1' });
  });
  await act(async () => {
    pane.host.reply(true);
    await sending;
  });
  await pane.show({
    settledItems: running,
    busy: true,
    queued: [{ id: 'sub-1', displayText: 'next step', submittedAt: 5 }],
  });
  const waiting = () => pane.view.rows.filter((row) => row._tag === 'UserMessage' && row.item.steer);
  // Read: the entry left the queue and its row landed under the submission id.
  const steered = { kind: 'user', id: 'sub-1', text: 'next step', steered: true };
  const read = [...running, steered];
  await pane.show({ settledItems: read, busy: true });
  assert.deepEqual(waiting(), []);
  assert.equal(pane.bubble('sub-1').item.pending, undefined, 'the durable row, no optimistic twin beside it');
  // A compaction folds rows, or a bounded/reloaded window drops the oldest:
  // the row is no longer held. The twin must be gone for good.
  const shrunk = [
    { kind: 'assistant', id: 'a1', text: 'Next.' },
    { kind: 'turndone', id: 'd1' },
  ];
  await pane.show({ settledItems: shrunk });
  assert.deepEqual(waiting(), [], 'no "Send now" bubble after the count drops');
  assert.equal(pane.bubble('sub-1'), undefined);
  await pane.show({ settledItems: [], busy: false });
  assert.deepEqual(waiting(), []);
  assert.equal(pane.bubble('sub-1'), undefined);
});

test('of two messages sent behind a turn, the one still waiting keeps its bubble when the first is read', async (t) => {
  const running = [prompt, { kind: 'assistant', id: 'a0', text: 'Working on it' }];
  const pane = await mountSendPane(t, { queuedAtSubmit: true });
  await pane.show({ settledItems: running, busy: true });
  const send = async (text, id) => {
    let sending;
    await act(async () => {
      sending = pane.view.actions.composerSubmit(text, { id });
    });
    await act(async () => {
      pane.host.reply(true);
      await sending;
    });
  };
  const waiting = () =>
    pane.view.rows.filter((row) => row._tag === 'UserMessage' && row.item.steer).map((row) => row.item.text);
  await send('first', 'sub-1');
  const first = { id: 'sub-1', displayText: 'first', submittedAt: 5 };
  await pane.show({ settledItems: running, busy: true, queued: [first] });
  // The second is sent and the first is read before the queue publishes it.
  await send('second', 'sub-2');
  const firstRow = { kind: 'user', id: 'sub-1', text: 'first', steered: true };
  await pane.show({ settledItems: [...running, firstRow], busy: true });
  assert.deepEqual(waiting(), ['second'], "the first's row is not taken for the second's");
  // Both queued, one drain takes both: the rows land one by one.
  const second = { id: 'sub-2', displayText: 'second', submittedAt: 6 };
  await pane.show({ settledItems: [...running, firstRow], busy: true, queued: [second] });
  await send('third', 'sub-3');
  const third = { id: 'sub-3', displayText: 'third', submittedAt: 7 };
  await pane.show({ settledItems: [...running, firstRow], busy: true, queued: [second, third] });
  const secondRow = { kind: 'user', id: 'sub-2', text: 'second', steered: true };
  await pane.show({ settledItems: [...running, firstRow, secondRow], busy: true });
  assert.deepEqual(waiting(), ['third'], 'the third stands until its own row');
  const thirdRow = { kind: 'user', id: 'sub-3', text: 'third', steered: true };
  const read = [...running, firstRow, secondRow, thirdRow];
  await pane.show({ settledItems: read, busy: true });
  assert.deepEqual(waiting(), []);
  // A message from another device is queued ahead of this pane's; one drain
  // takes both and the other device's row lands first.
  const remote = { id: 'phone-1', displayText: 'from the phone', submittedAt: 8 };
  await pane.show({ settledItems: read, busy: true, queued: [remote] });
  await send('fourth', 'sub-4');
  const fourth = { id: 'sub-4', displayText: 'fourth', submittedAt: 9 };
  await pane.show({ settledItems: read, busy: true, queued: [remote, fourth] });
  const remoteRow = { kind: 'user', id: 'phone-1', text: 'from the phone', steered: true };
  await pane.show({ settledItems: [...read, remoteRow], busy: true });
  assert.deepEqual(waiting(), ['fourth'], "the other device's row is not taken for this pane's");
  await pane.show({
    settledItems: [...read, remoteRow, { kind: 'user', id: 'sub-4', text: 'fourth', steered: true }],
    busy: true,
  });
  assert.deepEqual(waiting(), []);
});

test('a queued bot message keeps its sending bot, like the delivered row', () => {
  const [row] = steerPromptItems(
    [{ id: 'bot-1', displayText: 'check the build', submittedAt: 10, sender: 'lead', fromAgent: 'alpha' }],
    []
  );
  assert.equal(row.fromAgent, 'alpha');
  assert.equal(row.sender, 'lead');
  assert.equal(row.text, 'check the build');
  const [plain] = steerPromptItems([{ id: 'u-1', displayText: 'hi', submittedAt: 11, sender: 'user' }], []);
  assert.equal(plain.fromAgent, undefined);
});

test('several waiting messages keep their order; a slash command is held for the turn end', () => {
  const items = steerPromptItems(
    [
      { id: 'q1', displayText: 'first' },
      { id: 'q2', displayText: '/compact' },
      { id: 'q3', displayText: '/compact', skipSlashCommands: true },
    ],
    []
  );
  assert.deepEqual(
    items.map((item) => [item.id, item.steer]),
    [
      ['q1', 'pending'],
      ['q2', 'held'],
      ['q3', 'pending'],
    ]
  );
});

test('a failed message stays a bubble until it is sent again or cancelled', () => {
  const failed = {
    id: 'f1',
    kind: 'user',
    text: 'retry me',
    pending: true,
    accepted: false,
    submittedAt: 5,
    queuedBehindTurn: true,
    steer: 'failed',
    retry: { content: 'retry me', options: { id: 'f1' } },
  };
  // Later user rows release nothing; a failed message stays.
  const settled = [prompt, { kind: 'user', id: 'other', text: 'other' }];
  const items = steerPromptItems([], pendingPromptTranscriptItems([failed], settled));
  assert.deepEqual(
    items.map((item) => [item.id, item.steer]),
    [['f1', 'failed']]
  );
});

function renderStatus(root, item, actions) {
  const status = React.createElement(SteerStatus, { item });
  return act(async () =>
    root.render(
      actions
        ? React.createElement(
            SteerContext.Provider,
            { value: { actions, draft: { current: null }, canSendNow: true } },
            status
          )
        : status
    )
  );
}

function mountSteerStatus(t, { coarse = false } = {}) {
  const { document, root } = mount(t);
  const style = document.createElement('style');
  style.textContent = readFileSync(new URL('./desktop/12-transcript.css', import.meta.url), 'utf8');
  document.head.append(style);
  const window = document.defaultView;
  window.matchMedia = (query) => ({ matches: query === '(pointer: coarse)' && coarse, media: query });
  const calls = [];
  const actions = { sendNow() {}, cancel: (id) => calls.push(['cancel', id]), retry() {} };
  const pending = { kind: 'user', id: 'q1', text: 'x', steer: 'pending' };
  const bubble = (item) =>
    React.createElement(
      'article',
      { className: 'message user' },
      React.createElement(
        SteerContext.Provider,
        { value: { actions, draft: { current: null }, canSendNow: true } },
        React.createElement(SteerStatus, { item })
      )
    );
  const render = (item = pending) => act(async () => root.render(bubble(item)));
  const cancel = () => document.querySelector('.message-steer-cancel');
  const shown = () => window.getComputedStyle(cancel()).opacity;
  return { document, window, pending, render, cancel, shown, calls };
}

test('✕ with a mouse is hidden until hover yet stays in the tab order', async (t) => {
  const { document, window, render, cancel, shown } = mountSteerStatus(t);
  await render();
  assert.equal(document.querySelector('.message-steer').hasAttribute('data-touch'), false);
  assert.equal(shown(), '0');
  assert.equal(cancel().tabIndex, 0);
  assert.notEqual(window.getComputedStyle(cancel()).visibility, 'hidden', 'focusable while transparent');
});

test('✕ on a coarse pointer is always shown beside Send now as a 28px target, and it cancels', async (t) => {
  const { document, window, render, cancel, shown, calls } = mountSteerStatus(t, { coarse: true });
  await render();
  const line = document.querySelector('.message-steer');
  assert.equal(line.hasAttribute('data-touch'), true);
  assert.equal(shown(), '1');
  assert.equal(window.getComputedStyle(cancel()).width, '28px');
  assert.equal(window.getComputedStyle(cancel()).height, '28px');
  // Its slot is no wider than the ✕: no empty tap box parts it from Copy.
  assert.equal(window.getComputedStyle(cancel().parentElement).width, '28px');
  assert.equal(window.getComputedStyle(line.querySelector('.message-steer-action')).minHeight, '44px');
  assert.equal(cancel().parentElement.nextElementSibling.textContent, 'Send now');
  // That the touch targets take no extra room is measured in a real layout (user-message-foot.slow.test.mjs).
  await act(async () => cancel().click());
  assert.deepEqual(calls, [['cancel', 'q1']]);
});

test('✕ on the phone client shows without a coarse pointer report', async (t) => {
  const { document, pending, render, shown } = mountSteerStatus(t);
  document.documentElement.setAttribute('data-mixdog-mobile-tabs', '');
  try {
    await render({ ...pending, steer: 'failed' });
    assert.equal(document.querySelector('.message-steer').hasAttribute('data-touch'), true);
    assert.equal(shown(), '1');
  } finally {
    document.documentElement.removeAttribute('data-mixdog-mobile-tabs');
  }
});

test('the steer line keeps one box through every state: waiting, failed, sending, read (no row shift)', async (t) => {
  const { document, root } = mount(t);
  const style = document.createElement('style');
  style.textContent = readFileSync(new URL('./desktop/12-transcript.css', import.meta.url), 'utf8');
  document.head.append(style);
  const window = document.defaultView;
  let coarse = false;
  window.matchMedia = (query) => ({ matches: query === '(pointer: coarse)' && coarse, media: query });
  const actions = { sendNow() {}, cancel() {}, retry() {} };
  const base = { kind: 'user', id: 'q1', text: 'x' };
  const states = [
    { ...base, steer: 'pending' },
    { ...base, steer: 'pending', steerLocal: true },
    { ...base, steer: 'failed' },
    { ...base, steer: 'sending' },
    { ...base, steered: true },
    // A prompt that waited in the queue keeps the line, read, once its turn starts.
    { ...base, fromQueue: true },
  ];
  for (const [height, isCoarse] of [
    ['24px', false],
    ['44px', true],
  ]) {
    coarse = isCoarse;
    for (const item of states) {
      await act(async () =>
        root.render(
          React.createElement(
            SteerContext.Provider,
            { value: { actions, draft: { current: null }, canSendNow: true } },
            React.createElement('article', { className: 'message user' }, React.createElement(SteerStatus, { item }))
          )
        )
      );
      const label = `${item.steer ?? 'read'} ${isCoarse ? 'touch' : 'mouse'}`;
      const line = document.querySelector('.message-steer');
      assert.ok(line, `${label}: the line is there`);
      const slot = line.firstElementChild;
      assert.equal(slot.className, 'message-steer-slot', `${label}: the control slot leads the line`);
      assert.equal(window.getComputedStyle(line).height, height, `${label}: line height`);
      // The read ✓ is no tap target: its slot is its 14px glyph, beside the row's actions. The ✕ takes the 24px
      // icon button, on touch the 28px tier.
      const read = line.dataset.steer === 'read';
      let width = isCoarse ? '28px' : '24px';
      if (read) width = '14px';
      assert.equal(window.getComputedStyle(slot).width, width, `${label}: slot width`);
      assert.equal(window.getComputedStyle(slot).height, height, `${label}: slot height`);
    }
  }
  // A plain prompt has no line at all.
  await renderStatus(root, base, actions);
  assert.equal(document.querySelector('.message-steer'), null);
});

test('an unread bubble offers Send now and ✕; a read one shows only a muted ✓', async (t) => {
  const { document, root } = mount(t);
  const calls = [];
  const actions = {
    sendNow: (id) => calls.push(['sendNow', id]),
    cancel: (id) => calls.push(['cancel', id]),
    retry: (id) => calls.push(['retry', id]),
  };
  await renderStatus(root, { kind: 'user', id: 'q1', text: 'x', steer: 'pending' }, actions);
  const send = document.querySelector('.message-steer-action');
  assert.equal(send.textContent, 'Send now');
  await act(async () => send.click());
  await act(async () => document.querySelector('.message-steer-cancel').click());
  assert.equal(document.querySelector('.message-steer-cancel').getAttribute('aria-label'), 'Cancel message');
  assert.deepEqual(calls, [
    ['sendNow', 'q1'],
    ['cancel', 'q1'],
  ]);

  // Not published yet: nothing to send or take back.
  await renderStatus(root, { kind: 'user', id: 'q1', text: 'x', steer: 'pending', steerLocal: true }, actions);
  assert.equal(document.querySelector('.message-steer-action').disabled, true);
  assert.equal(document.querySelector('.message-steer-cancel'), null);

  // Being sent now: the action row gives way.
  await renderStatus(root, { kind: 'user', id: 'q1', text: 'x', steer: 'sending' }, actions);
  assert.equal(document.querySelector('.message-steer-action'), null);
  assert.equal(document.querySelector('.message-steer-cancel'), null);

  await renderStatus(root, { kind: 'user', id: 'q1', text: 'x', steered: true }, actions);
  assert.equal(document.querySelector('.message-steer-action'), null, 'read: no action');
  assert.equal(document.querySelector('.message-steer-cancel'), null, 'read: no action');
  const read = document.querySelector('.message-steer-read');
  assert.equal(read.getAttribute('aria-label'), 'Read by the model');
  assert.ok(read.querySelector('svg'));
  assert.equal(read.textContent, '', 'the mark is the icon alone');

  // A prompt that opened its turn carries no mark at all.
  await renderStatus(root, { kind: 'user', id: 'p1', text: 'x' }, actions);
  assert.equal(document.body.textContent, '');
});

test('a failed bubble reads "Not sent · Send again"', async (t) => {
  const { document, root } = mount(t);
  const calls = [];
  const actions = {
    sendNow: (id) => calls.push(['sendNow', id]),
    cancel: (id) => calls.push(['cancel', id]),
    retry: (id) => calls.push(['retry', id]),
  };
  await renderStatus(root, { kind: 'user', id: 'f1', text: 'x', steer: 'failed', steerLocal: true }, actions);
  const line = document.querySelector('.message-steer[data-steer="failed"]');
  assert.equal(line.querySelector('.message-steer-note').textContent, 'Not sent');
  const again = line.querySelector('.message-steer-action');
  assert.equal(again.textContent, 'Send again');
  await act(async () => again.click());
  assert.ok(line.querySelector('.message-steer-cancel'), 'a failed message can be cancelled');
  assert.deepEqual(calls, [['retry', 'f1']]);

  // A read-only view acts on nothing.
  await renderStatus(root, { kind: 'user', id: 'q1', text: 'x', steer: 'pending' }, null);
  assert.equal(document.querySelector('button'), null);
});

/** The pane's steering actions over a stubbed host. */
async function mountSteer(
  t,
  { steerItems, turnId = 'turn-a', answer = null, capability, takeover = acceptedTakeover, submit = async () => true }
) {
  const { root } = mount(t);
  const calls = [];
  const view = { steer: null, taken: [], restored: [], values: [], takeovers: [], submits: [] };
  window.mixdogDesktop = {
    invokeCapability: async (request) => {
      calls.push([request.capability, ...request.args]);
      return { value: capability(request.capability, request.args) };
    },
    takeOverTurn: async (sessionId, sent) => {
      view.takeovers.push([sessionId, sent]);
      return takeover(sessionId, sent);
    },
  };
  const draft = {
    scope: () => 's1',
    recoveryScope: () => 'rec:s1',
    restore: (value, options) => {
      view.values.push(value);
      view.restored.push([value.text, options ?? {}]);
      return true;
    },
  };
  function Harness() {
    view.steer = useSteerActions({
      steerItems,
      turnId,
      sessionId: 's1',
      invokeResult: (action) => Promise.resolve().then(action),
      applySnapshot() {},
      submit: async (content, options) => {
        view.submits.push([content, options]);
        return submit(content, options);
      },
      answerQuestion: { current: answer },
      onTaken: (ids) => view.taken.push(...ids),
    });
    view.steer.context.draft.current = draft;
    return null;
  }
  await act(async () => root.render(React.createElement(Harness)));
  const flush = () => act(async () => new Promise((resolve) => setTimeout(resolve, 0)));
  return { view, calls, flush };
}

const queuedItem = (id, extra = {}) => ({
  id,
  kind: 'user',
  text: `message ${id}`,
  pending: true,
  accepted: true,
  submittedAt: 1,
  queuedBehindTurn: true,
  steer: 'pending',
  queueEntry: { id, text: `message ${id}`, displayText: `message ${id}` },
  ...extra,
});

/** The core's receipt of a takeover it accepted (`TurnTakeoverResponse`). */
const acceptedTakeover = (_sessionId, sent) => ({
  kind: 'accepted',
  turnId: sent.turnId,
  queuedId: sent.queuedId,
  submissionId: sent.queuedId,
  interruptRequested: true,
  message: 'successor',
});
const refusedTakeover = (reason, message) => (_sessionId, sent) => ({
  kind: 'refused',
  turnId: sent.turnId,
  queuedId: sent.queuedId,
  reason,
  message,
});

test('Send now is one command: the takeover of the turn the user saw, naming the message, under the press’s own id', async (t) => {
  const { view, calls, flush } = await mountSteer(t, { steerItems: [queuedItem('q1')], capability: () => null });
  await act(async () => view.steer.context.actions.sendNow('q1'));
  await flush();
  assert.deepEqual(calls, [], 'no steer and no stop beside it');
  assert.equal(view.takeovers.length, 1);
  const [sessionId, sent] = view.takeovers[0];
  assert.equal(sessionId, 's1');
  assert.deepEqual({ ...sent, opId: '' }, { opId: '', turnId: 'turn-a', queuedId: 'q1' });
  // The core's op gate takes a lowercase UUIDv7 and nothing else (mixdog-core-base ops/uuid7.rs `op_time_ms`).
  assert.match(
    sent.opId,
    /^[0-9a-f]{8}-[0-9a-f]{4}-7[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/,
    'the press has an id of its own, one the core accepts as an operation’s'
  );
  assert.deepEqual(view.taken, ['q1']);
  assert.equal(view.steer.visibleSteerItems[0].steer, 'sending', 'the bubble stays; its actions give way');
});

test('Send now is offered only while a turn runs for the message to take over', async (t) => {
  const { root, document } = mount(t);
  const item = { kind: 'user', id: 'q1', text: 'x', steer: 'pending' };
  const pressed = [];
  const actions = { sendNow: (id) => pressed.push(id), cancel() {}, retry() {} };
  const show = (canSendNow) =>
    act(async () =>
      root.render(
        React.createElement(
          SteerContext.Provider,
          { value: { actions, draft: { current: null }, canSendNow } },
          React.createElement(SteerStatus, { item })
        )
      )
    );
  const button = () => document.querySelector('.message-steer-action');
  await show(false);
  assert.equal(button().disabled, true, 'no turn runs: a press could send nothing');
  await show(true);
  assert.equal(button().disabled, false);
  await act(async () => button().click());
  assert.deepEqual(pressed, ['q1']);
});

test('the steering context says Send now can be sent only while the session names a running turn', async (t) => {
  const running = await mountSteer(t, { steerItems: [queuedItem('q1')], capability: () => null });
  assert.equal(running.view.steer.context.canSendNow, true);
});

test('Send now with no turn running sends nothing: the queue starts the message as it stands', async (t) => {
  const { view, calls, flush } = await mountSteer(t, {
    steerItems: [queuedItem('q1')],
    turnId: '',
    capability: () => null,
  });
  assert.equal(view.steer.context.canSendNow, false, 'the action is not offered');
  await act(async () => view.steer.context.actions.sendNow('q1'));
  await flush();
  assert.deepEqual(view.takeovers, []);
  assert.deepEqual(calls, []);
  assert.equal(view.steer.visibleSteerItems[0].steer, 'pending');
});

/** The pane's steering as the conversation wires it (Conversation.tsx): the queue the core publishes and the session's
 *  rows give the messages shown; `host` answers the capabilities. */
function mountShownSteer(t, { host = () => null, takeover = acceptedTakeover, answer = null }) {
  const { root } = mount(t);
  window.mixdogDesktop = {
    invokeCapability: async (request) => ({ value: await host(request.capability, request.args) }),
    takeOverTurn: async (sessionId, sent) => takeover(sessionId, sent),
  };
  const view = { steer: null };
  function Harness({ sessionId, queued, items }) {
    const { steerItems } = useConversationSteering(NO_PROMPTS, items, queued);
    view.steer = useSteerActions({
      steerItems,
      turnId: 'turn-a',
      sessionId,
      // The pane's invocation handler announces a failure and answers nothing (conversation-support.tsx).
      invokeResult: (action) =>
        Promise.resolve()
          .then(action)
          .catch(() => undefined),
      applySnapshot() {},
      submit: async () => true,
      answerQuestion: { current: answer },
      onTaken() {},
    });
    return null;
  }
  return {
    view,
    /** `queued`: the core's queue entries, in the order it will deliver them. */
    show: (queued, items = NO_ROWS, sessionId = 's1') =>
      act(async () => root.render(React.createElement(Harness, { sessionId, queued, items }))),
    flush: () => act(async () => new Promise((resolve) => setImmediate(resolve))),
    shown: () => view.steer.visibleSteerItems.map((item) => `${item.id}:${item.steer}`),
  };
}
const NO_PROMPTS = [];
const NO_ROWS = [];
/** A queue entry as the core publishes it (protocol-client `queueOf`). */
const queueEntry = (id, priority = 'next') => ({
  id,
  text: `message ${id}`,
  displayText: `message ${id}`,
  mode: 'prompt',
  priority,
});
/** The session's rows as the live store hands them on: each list noted as carried from the one before
 *  (session-lane-store.ts), so what is derived from them is the same object, grown in place. */
function carriedRows(prior, ...added) {
  const next = [...prior, ...added];
  noteCarried(next, prior, prior.length);
  return next;
}

test('a message sent now gives way to its own row in a list carried on from the one before, and leaves no working row', async (t) => {
  const { view, show, flush, shown } = mountShownSteer(t, {});
  const rows = carriedRows([], { kind: 'user', id: 'u1', text: 'first' });
  await show([queueEntry('b')], rows);
  await act(async () => view.steer.context.actions.sendNow('b'));
  await flush();
  assert.deepEqual(shown(), ['b:sending']);
  // The turn took it from the queue; then its row lands in the rows carried on.
  const taken = carriedRows(rows, { kind: 'turndone', id: 'end', status: 'cancelled', cause: 'message' });
  await show([], taken);
  await show([], carriedRows(taken, { kind: 'user', id: 'b', text: 'message b' }));
  assert.deepEqual(shown(), [], 'its row stands for it: no bubble is drawn under it');
});

test('a message sent now stands first from the press, in the order the core delivers the queue', async (t) => {
  let respond;
  const { view, show, flush, shown } = mountShownSteer(t, {
    takeover: () => new Promise((resolve) => (respond = resolve)),
  });
  await show([queueEntry('a'), queueEntry('b'), queueEntry('c')]);
  await act(async () => view.steer.context.actions.sendNow('b'));
  await flush();
  assert.deepEqual(shown(), ['b:sending', 'a:pending', 'c:pending'], 'first from the press');
  // The core moves the entry to the front of the queue it publishes, and answers.
  await show([queueEntry('b', 'now'), queueEntry('a'), queueEntry('c')]);
  assert.deepEqual(shown(), ['b:sending', 'a:pending', 'c:pending'], 'nothing moves when the core says so');
  await act(async () => respond(acceptedTakeover('s1', { turnId: 'turn-a', queuedId: 'b' })));
  await flush();
  assert.deepEqual(shown(), ['b:sending', 'a:pending', 'c:pending']);
  await show([queueEntry('a'), queueEntry('c')], carriedRows([], { kind: 'user', id: 'b', text: 'message b' }));
  assert.deepEqual(shown(), ['a:pending', 'c:pending'], 'its row lands above the rest, which stand as they stood');
});

test('a message the core published at `now` reads as an insert first in line in a pane that never pressed it', async (t) => {
  const { show, shown } = mountShownSteer(t, {});
  await show([queueEntry('b', 'now'), queueEntry('a')]);
  assert.deepEqual(shown(), ['b:pending', 'a:pending']);
});

test('a message sent now is still sent after a switch to another session and back', async (t) => {
  const { view, show, flush, shown } = mountShownSteer(t, {});
  await show([queueEntry('b')]);
  await act(async () => view.steer.context.actions.sendNow('b'));
  await flush();
  assert.deepEqual(shown(), ['b:sending']);
  await show([queueEntry('x')], NO_ROWS, 's2');
  assert.deepEqual(shown(), ['x:pending'], 'the other session shows its own queue');
  // Back before the core's queue with the entry marked has reached this pane.
  await show([queueEntry('b')], NO_ROWS, 's1');
  assert.deepEqual(shown(), ['b:sending'], 'the press belongs to its session');
});

test('a message sent now that the queue drops with no row of its own leaves nothing behind', async (t) => {
  const { view, show, flush, shown } = mountShownSteer(t, {});
  await show([queueEntry('b')]);
  await act(async () => view.steer.context.actions.sendNow('b'));
  await flush();
  await show([]);
  assert.deepEqual(shown(), [], 'no bubble stands as sent for a message the core holds nowhere');
});

test('a takeover the core refuses with the message still queued leaves it waiting where the core has it', async (t) => {
  const { view, show, flush, shown } = mountShownSteer(t, { takeover: refusedTakeover('stopClaimed', 'queued') });
  await show([queueEntry('a'), queueEntry('b')]);
  await act(async () => view.steer.context.actions.sendNow('b'));
  await flush();
  assert.deepEqual(shown(), ['a:pending', 'b:pending'], 'nothing lost, nothing moved');
});

test('a takeover refused as consumed keeps the bubble until its durable row lands, then deduplicates to one', async (t) => {
  const { view, show, flush, shown } = mountShownSteer(t, { takeover: refusedTakeover('tooLate', 'consumed') });
  const rows = carriedRows([], { kind: 'user', id: 'u1', text: 'first' });
  // The receipt arrives before the durable row lands while the queue still lists the entry.
  await show([queueEntry('a'), queueEntry('b')], rows);
  await act(async () => view.steer.context.actions.sendNow('b'));
  await flush();
  assert.deepEqual(shown(), ['b:sending', 'a:pending'], 'stays visible as sending instead of flickering out');
  // Once the durable row lands, even before the stale queue entry drops, only the durable row stands.
  const settled = carriedRows(rows, { kind: 'user', id: 'b', text: 'message b', steered: true });
  await show([queueEntry('a'), queueEntry('b')], settled);
  assert.deepEqual(shown(), ['a:pending'], 'deduplicated while stale queue still lists b');
  await show([queueEntry('a')], settled);
  assert.deepEqual(shown(), ['a:pending']);
});

test('a consumed takeover keeps its optimistic twin across a dequeue frame ahead of the durable row', async (t) => {
  const { root } = mount(t);
  window.mixdogDesktop = {
    invokeCapability: async () => ({ value: null }),
    takeOverTurn: async (sessionId, sent) => refusedTakeover('tooLate', 'consumed')(sessionId, sent),
  };
  const view = { steer: null, taken: [] };
  function Harness({ queued, items, optimistic }) {
    const { steerItems } = useConversationSteering(optimistic, items, queued);
    view.steer = useSteerActions({
      steerItems,
      turnId: 'turn-a',
      sessionId: 's1',
      invokeResult: (action) => Promise.resolve().then(action),
      applySnapshot() {},
      submit: async () => true,
      answerQuestion: { current: null },
      onTaken: (ids) => view.taken.push(...ids),
    });
    return null;
  }
  const show = (queued, items, optimistic) =>
    act(async () => root.render(React.createElement(Harness, { queued, items, optimistic })));
  const flush = () => act(async () => new Promise((resolve) => setImmediate(resolve)));
  const countB = (items) =>
    items.filter((item) => item.id === 'b').length +
    view.steer.visibleSteerItems.filter((item) => item.id === 'b').length;

  const rows = carriedRows([], { kind: 'user', id: 'u1', text: 'first' });
  const optimistic = [queuedItem('b', { queueEntry: undefined })];
  await show([queueEntry('a'), queueEntry('b')], rows, optimistic);
  await act(async () => view.steer.context.actions.sendNow('b'));
  await flush();
  assert.deepEqual(view.taken, [], 'consumed receipt does not drop the optimistic twin prematurely');
  assert.equal(countB(rows), 1);

  // Queue drops b before its durable row arrives: optimistic twin prevents a 1 -> 0 -> 1 gap.
  await show([queueEntry('a')], rows, optimistic);
  assert.equal(countB(rows), 1);
  assert.equal(view.steer.visibleSteerItems[0]?.id, 'b');
  assert.equal(view.steer.visibleSteerItems[0]?.steer, 'sending');

  // Durable row lands: exactly one bubble remains (even before optimistic state is pruned by effect).
  const settled = carriedRows(rows, { kind: 'user', id: 'b', text: 'message b', steered: true });
  await show([queueEntry('a')], settled, optimistic);
  assert.equal(countB(settled), 1);
  assert.deepEqual(
    view.steer.visibleSteerItems.map((item) => item.id),
    ['a']
  );
});

test('a takeover that fails to reach the core leaves the message as the core has it', async (t) => {
  const { view, show, flush, shown } = mountShownSteer(t, {
    takeover: async () => {
      throw new Error('offline');
    },
  });
  await show([queueEntry('a'), queueEntry('b')]);
  await act(async () => view.steer.context.actions.sendNow('b'));
  await flush();
  assert.deepEqual(shown(), ['a:pending', 'b:pending']);
});

test('a message sent now that answered a waiting question leaves with the queue entry and never comes back', async (t) => {
  let answered;
  const { view, show, flush, shown } = mountShownSteer(t, {
    host: () => ({ count: 1, ids: ['q1'], text: 'message q1' }),
    answer: () => new Promise((resolve) => (answered = resolve)),
  });
  await show([queueEntry('q1')]);
  await act(async () => view.steer.context.actions.sendNow('q1'));
  await flush();
  assert.deepEqual(shown(), ['q1:sending'], 'sent, while the core still lists it');
  // The core handed the entry back; the answer is given.
  await show([]);
  assert.deepEqual(shown(), []);
  await act(async () => answered(true));
  await flush();
  assert.deepEqual(shown(), []);
  await show([], carriedRows([], { kind: 'tool', id: 'ask1', name: 'ask_user', result: 'User replied in chat' }));
  assert.deepEqual(shown(), [], 'no row of its own is coming, and nothing is left sending');
});

test('a message sent now that answered a question still listed in the queue stays gone when the queue drops it', async (t) => {
  const { view, show, flush, shown } = mountShownSteer(t, {
    host: () => ({ count: 1, ids: ['q1'], text: 'message q1' }),
    answer: async () => true,
  });
  await show([queueEntry('q1')]);
  await act(async () => view.steer.context.actions.sendNow('q1'));
  await flush();
  assert.deepEqual(shown(), [], 'gone after the answer');
  await show([]);
  assert.deepEqual(shown(), [], 'and not back after the dequeue');
});

test('Send now while a question waits answers it instead of interrupting the turn', async (t) => {
  const answers = [];
  const { view, calls, flush } = await mountSteer(t, {
    steerItems: [queuedItem('q1')],
    answer: async (reply) => {
      answers.push(reply);
      return true;
    },
    capability: () => ({ count: 1, ids: ['q1'], text: 'message q1' }),
  });
  await act(async () => view.steer.context.actions.sendNow('q1'));
  await flush();
  assert.deepEqual(calls, [['restoreQueued', '', 'q1']]);
  assert.deepEqual(answers, ['message q1']);
  assert.deepEqual(view.takeovers, [], 'an answer is no takeover');
  assert.deepEqual(view.steer.visibleSteerItems, []);
});

test('✕ takes the message back: it leaves the transcript and returns only to an empty editor', async (t) => {
  const { view, calls, flush } = await mountSteer(t, {
    steerItems: [queuedItem('q1'), queuedItem('q2')],
    capability: () => ({ count: 1, ids: ['q1'], text: 'message q1' }),
  });
  await act(async () => view.steer.context.actions.cancel('q1'));
  await flush();
  assert.deepEqual(calls, [['restoreQueued', '', 'q1']]);
  assert.deepEqual(view.taken, ['q1']);
  assert.deepEqual(view.restored, [['message q1', { ifEmpty: true }]]);
  assert.deepEqual(
    view.steer.visibleSteerItems.map((item) => item.id),
    ['q2'],
    'hidden at once, before the queue publication catches up'
  );
});

test('a message the runtime already read cannot be cancelled: the bubble comes back and settles', async (t) => {
  const { view, flush } = await mountSteer(t, {
    steerItems: [queuedItem('q1')],
    capability: () => ({ count: 0, ids: [], text: '' }),
  });
  await act(async () => view.steer.context.actions.cancel('q1'));
  await flush();
  assert.deepEqual(view.restored, []);
  assert.deepEqual(
    view.steer.visibleSteerItems.map((item) => item.id),
    ['q1']
  );
});

test('a cancel or failed retry that completes after a session switch restores into its own session, never the shown one', async (t) => {
  const { root } = mount(t);
  const parked = (scope) =>
    takeRejectedComposerSubmissionRecoveries(scope).map(({ text, attachments }) => [text, attachments.length]);
  t.after(() => {
    parked('rec:s1');
    parked('rec:s2');
  });
  // The pane is reused across sessions: the same hook instance, the same
  // composer, only the session (and the composer's scope) change.
  let releaseRestore;
  window.mixdogDesktop = {
    invokeCapability: async (request) => {
      await new Promise((resolve) => {
        releaseRestore = resolve;
      });
      const id = request.args[1];
      return { value: { count: 1, ids: [id], text: `message ${id}` } };
    },
  };
  let releaseSubmit;
  const editor = { scope: 's1', restored: [] };
  const draft = {
    scope: () => editor.scope,
    recoveryScope: () => `rec:${editor.scope}`,
    restore: (value, options) => {
      editor.restored.push([editor.scope, value.text, options ?? {}]);
      return true;
    },
  };
  const failed = queuedItem('f1', {
    steer: 'failed',
    steerLocal: true,
    queueEntry: undefined,
    retry: { content: 'message f1', options: { id: 'f1' } },
  });
  const view = { steer: null, taken: [] };
  function Harness({ sessionId, steerItems }) {
    view.steer = useSteerActions({
      steerItems,
      turnId: 'turn-a',
      sessionId,
      invokeResult: (action) => Promise.resolve().then(action),
      applySnapshot() {},
      submit: () =>
        new Promise((resolve) => {
          releaseSubmit = resolve;
        }),
      answerQuestion: { current: null },
      onTaken: (ids) => view.taken.push(...ids),
    });
    view.steer.context.draft.current = draft;
    return null;
  }
  const show = (sessionId, steerItems) =>
    act(async () => root.render(React.createElement(Harness, { sessionId, steerItems })));
  const flush = () => act(async () => new Promise((resolve) => setTimeout(resolve, 0)));

  await show('s1', [queuedItem('q1')]);
  await act(async () => view.steer.context.actions.cancel('q1'));
  // The user switches to session s2 while the take-back is in flight.
  editor.scope = 's2';
  await show('s2', []);
  await act(async () => releaseRestore());
  await flush();
  assert.deepEqual(editor.restored, [], "s2's editor is never written");
  assert.deepEqual(view.taken, ['q1']);
  assert.deepEqual(parked('rec:s1'), [['message q1', 0]], 's1 gets the message back when it is shown again');
  assert.deepEqual(parked('rec:s2'), []);

  // Same for a retry refused after the switch: the message goes home.
  editor.scope = 's1';
  await show('s1', [failed]);
  await act(async () => view.steer.context.actions.retry('f1'));
  editor.scope = 's2';
  await show('s2', []);
  await act(async () => releaseSubmit(false));
  await flush();
  assert.deepEqual(editor.restored, []);
  assert.deepEqual(parked('rec:s1'), [['message f1', 0]]);
  assert.deepEqual(parked('rec:s2'), []);

  // Back on s1 while it completes: the shown editor is its own, so it restores there.
  await show('s1', [queuedItem('q2')]);
  editor.scope = 's1';
  await act(async () => view.steer.context.actions.cancel('q2'));
  await act(async () => releaseRestore());
  await flush();
  assert.deepEqual(editor.restored, [['s1', 'message q2', { ifEmpty: true }]]);
});

test('Send again resubmits the failed message under its own id; ✕ on it returns its text', async (t) => {
  const failed = queuedItem('f1', {
    steer: 'failed',
    steerLocal: true,
    queueEntry: undefined,
    retry: { content: 'message f1', options: { id: 'f1', displayText: 'message f1' } },
  });
  const { view, calls, flush } = await mountSteer(t, { steerItems: [failed], capability: () => null });
  await act(async () => view.steer.context.actions.retry('f1'));
  await flush();
  assert.deepEqual(view.submits, [['message f1', { id: 'f1', displayText: 'message f1' }]]);
  assert.deepEqual(view.restored, []);
  await act(async () => view.steer.context.actions.cancel('f1'));
  await flush();
  assert.deepEqual(calls, [], 'a failed message is not in the session queue');
  assert.deepEqual(view.taken, ['f1']);
  assert.deepEqual(view.restored, [['message f1', { ifEmpty: true }]]);
});

const PNG_B64 = 'iVBORw0KGgo=';
const imagePrompt = (id, words) => ({
  content: [...(words ? [{ type: 'text', text: words }] : []), { type: 'image', data: PNG_B64, mimeType: 'image/png' }],
  options: {
    id,
    ...(words ? { displayText: words } : {}),
    pastedImages: { 1: { id: 1, type: 'image', mediaType: 'image/png', filename: 'shot.png', sizeBytes: 8 } },
  },
});
const failedImage = (id, words) =>
  queuedItem(id, {
    text: words,
    steer: 'failed',
    steerLocal: true,
    queueEntry: undefined,
    images: [{ id: 1, name: 'shot.png' }],
    retry: imagePrompt(id, words),
  });
/** What the editor rebuilds from a restore record. */
const editorView = (value) => {
  const restored = restoreAttachmentsFromRecord(value, String(value.text || ''), {
    reservedIds: new Set(),
    sequence: { current: 1 },
  });
  return [restored.text, restored.attachments.map((attachment) => [attachment.kind, attachment.data])];
};

test('✕ and a refused retry on a failed text-only bubble return its pasted text and text file', async (t) => {
  const pastedTexts = {
    1: { id: 1, text: 'pasted body', filename: 'Pasted text · 12 lines', source: 'paste' },
    2: { id: 2, text: 'export const a = 1;\n', filename: 'main.ts', mimeType: 'text/plain', source: 'file' },
  };
  const text = 'see [Pasted text #1 +12 lines]\n[File #2: main.ts]';
  const failedText = (id) =>
    queuedItem(id, {
      text,
      steer: 'failed',
      steerLocal: true,
      queueEntry: undefined,
      retry: { content: text, options: { id, displayText: text, pastedTexts } },
    });
  const { view, flush } = await mountSteer(t, {
    steerItems: [failedText('f1'), failedText('f2')],
    capability: () => null,
    submit: async () => false,
  });
  await act(async () => view.steer.context.actions.cancel('f1'));
  await flush();
  await act(async () => view.steer.context.actions.retry('f2'));
  await flush();
  const expected = [
    'see',
    [
      ['text', 'pasted body'],
      ['text', 'export const a = 1;\n'],
    ],
  ];
  const [cancelled, refused] = view.values.map(editorView);
  assert.deepEqual([cancelled[0].replace(/\s*\[[^\]]+\]/g, ''), cancelled[1]], expected);
  assert.deepEqual([refused[0].replace(/\s*\[[^\]]+\]/g, ''), refused[1]], expected);
});

test('restored chips join the composer’s ids: parked, then a new chip, then parked again stay distinct', () => {
  // The composer's own sequence; its live chips.
  const sequence = { current: 1 };
  let live = [];
  const parkedMessage = () => [
    [
      { id: 1, name: 'shot.png', kind: 'image', mimeType: 'image/png', data: 'A', token: '' },
      {
        id: 2,
        name: 'Pasted text · 12 lines',
        kind: 'text',
        mimeType: 'text/plain',
        data: 'pasted body',
        token: '[Pasted text #2 +12 lines]',
        source: 'paste',
      },
    ],
    'see [Pasted text #2 +12 lines]',
  ];
  const restore = () => {
    const [attachments, text] = parkedMessage();
    const merged = renumberRestoredAttachments(
      attachments,
      text,
      live.map((attachment) => attachment.id),
      sequence
    );
    live = [...live, ...merged.attachments];
    return merged;
  };
  const first = restore();
  assert.deepEqual(
    first.attachments.map((attachment) => attachment.id),
    [1, 2],
    'free ids are kept'
  );
  assert.equal(first.text, 'see [Pasted text #2 +12 lines]');
  // The user attaches one more chip: the next id of the composer's sequence.
  live.push({ id: sequence.current++, kind: 'image', token: '' });
  const second = restore();
  const ids = live.map((attachment) => attachment.id);
  assert.equal(new Set(ids).size, ids.length, `all distinct: ${ids}`);
  const paste = second.attachments.find((attachment) => attachment.kind === 'text');
  assert.equal(paste.token, `[Pasted text #${paste.id} +12 lines]`);
  assert.equal(second.text, `see ${paste.token}`, 'the words point at the renumbered chip');
  assert.ok(sequence.current > Math.max(...ids), 'the composer’s next id is past every chip');
});

test('two chips renumbered in one pass never land on each other’s token', () => {
  const swapped = renumberRestoredAttachments(
    [
      { id: 1, kind: 'text', token: '[File #1: a.ts]', data: 'a' },
      { id: 2, kind: 'text', token: '[File #2: b.ts]', data: 'b' },
    ],
    '[File #1: a.ts] [File #2: b.ts]',
    [1, 2],
    { current: 2 }
  );
  const [a, b] = swapped.attachments;
  assert.ok(a.id > 2 && b.id > 2 && a.id !== b.id);
  assert.deepEqual([a.token, b.token], [`[File #${a.id}: a.ts]`, `[File #${b.id}: b.ts]`]);
  assert.equal(swapped.text, `${a.token} ${b.token}`);
});

test('✕ on a failed image-only or image+text bubble returns its images, not just its words', async (t) => {
  const { view, flush } = await mountSteer(t, {
    steerItems: [failedImage('f1', ''), failedImage('f2', 'what is this?')],
    capability: () => null,
  });
  await act(async () => view.steer.context.actions.cancel('f1'));
  await flush();
  await act(async () => view.steer.context.actions.cancel('f2'));
  await flush();
  assert.deepEqual(view.taken, ['f1', 'f2']);
  assert.deepEqual(view.values.map(editorView), [
    ['', [['image', PNG_B64]]],
    ['what is this?', [['image', PNG_B64]]],
  ]);
  assert.deepEqual(
    view.restored.map(([, options]) => options),
    [{ ifEmpty: true }, { ifEmpty: true }]
  );
});

test('✕ on an unread image-only bubble: the runtime placeholder words never reach the editor', () => {
  // restoreQueued's text is the entry's display text, which spells an image as `[Image]`.
  assert.deepEqual(
    editorView({
      count: 1,
      ids: ['q1'],
      text: '[Image]\n[Image]',
      pastedImages: {
        1: { id: 1, content: PNG_B64, mediaType: 'image/png' },
        2: { id: 2, content: PNG_B64, mediaType: 'image/png' },
      },
    }),
    [
      '',
      [
        ['image', PNG_B64],
        ['image', PNG_B64],
      ],
    ]
  );
});

test('a cancel or refused retry after a session switch parks the whole message, attachments included', async (t) => {
  const { root } = mount(t);
  const parked = (scope) =>
    takeRejectedComposerSubmissionRecoveries(scope).map(({ text, attachments }) => ({
      text,
      attachments: attachments.map(({ id, kind, data, token }) => ({ id, kind, data, token })),
    }));
  t.after(() => {
    parked('rec:s1');
    parked('rec:s2');
    stashComposerDraft('s1', '');
  });
  let release;
  const restoredValue = {
    count: 1,
    ids: ['q1'],
    text: 'see [Pasted text #2 +12 lines]\n[Image]',
    pastedImages: { 1: { id: 1, content: PNG_B64, mediaType: 'image/png', filename: 'shot.png' } },
    pastedTexts: { 2: { id: 2, text: 'pasted body', source: 'paste' } },
  };
  window.mixdogDesktop = {
    invokeCapability: async () => {
      await new Promise((resolve) => {
        release = resolve;
      });
      return { value: restoredValue };
    },
  };
  const editor = { scope: 's1', restored: [] };
  const draft = {
    scope: () => editor.scope,
    recoveryScope: () => `rec:${editor.scope}`,
    restore: (value) => {
      editor.restored.push(value);
      return true;
    },
  };
  const view = { steer: null };
  let refuse;
  function Harness({ steerItems }) {
    view.steer = useSteerActions({
      steerItems,
      busy: true,
      sessionId: editor.scope,
      invokeResult: (action) => Promise.resolve().then(action),
      applySnapshot() {},
      abort: async () => {},
      submit: () =>
        new Promise((resolve) => {
          refuse = () => resolve(false);
        }),
      answerQuestion: { current: null },
      onTaken() {},
    });
    view.steer.context.draft.current = draft;
    return null;
  }
  const show = (scope, steerItems) => {
    editor.scope = scope;
    return act(async () => root.render(React.createElement(Harness, { steerItems })));
  };
  const flush = () => act(async () => new Promise((resolve) => setTimeout(resolve, 0)));

  // Unread bubble with an image and a pasted text, cancelled, then s2 is shown.
  await show('s1', [queuedItem('q1', { text: 'see', images: [{ id: 1 }] })]);
  await act(async () => view.steer.context.actions.cancel('q1'));
  await show('s2', []);
  await act(async () => release());
  await flush();
  assert.deepEqual(editor.restored, [], "s2's editor is never written");
  assert.deepEqual(parked('rec:s2'), []);
  const [home] = parked('rec:s1');
  assert.equal(home.attachments.length, 2);
  const image = home.attachments.find((attachment) => attachment.kind === 'image');
  const paste = home.attachments.find((attachment) => attachment.kind === 'text');
  assert.equal(image.data, PNG_B64);
  assert.equal(paste.data, 'pasted body');
  // Parked under the record's own ids; the composer renumbers them on the way in.
  assert.deepEqual([image.id, paste.id], [1, 2]);
  assert.equal(home.text, 'see [Pasted text #2 +12 lines]');
  assert.equal(paste.token, '[Pasted text #2 +12 lines]');

  // A refused retry of an image-only failed bubble after the switch.
  await show('s1', [failedImage('f1', '')]);
  await act(async () => view.steer.context.actions.retry('f1'));
  await show('s2', []);
  await act(async () => refuse());
  await flush();
  assert.deepEqual(
    parked('rec:s1').map(({ text, attachments }) => [text, attachments.map(({ kind, data }) => [kind, data])]),
    [['', [['image', PNG_B64]]]]
  );

  // ✕ honours "only into an empty editor" for the parked conversation too.
  await show('s1', [queuedItem('q1')]);
  await act(async () => view.steer.context.actions.cancel('q1'));
  await show('s2', []);
  // Leaving s1 stashed what was typed there.
  stashComposerDraft('s1', 'typed while away');
  await act(async () => release());
  await flush();
  assert.deepEqual(parked('rec:s1'), []);
  assert.deepEqual(editor.restored, []);
});

test('a send behind the running turn that fails stays in the transcript as a failed bubble', async (t) => {
  const { root } = mount(t);
  for (const outcome of ['refused', 'thrown']) {
    const state = { prompts: [], actions: null };
    const host = () => (outcome === 'refused' ? Promise.resolve(false) : Promise.reject(new Error('PC offline')));
    function Harness() {
      const [prompts, setPrompts] = useState([]);
      state.prompts = prompts;
      state.actions = useConversationComposerActions({
        armFollowOnSubmitRef: { current: () => {} },
        composerActions: { current: { invokeResult: (action) => Promise.resolve().then(action), submit: host } },
        draftModeRef: { current: false },
        goalSubmission: { current: null },
        goalSubmitScopeRef: { current: 'session:s1' },
        queuedBehindTurnAtSubmit: { current: true },
        routeSessionIdRef: { current: 's1' },
        setOptimisticPrompts: setPrompts,
        suppressDraftSubmitPaintHandoff: { current: false },
      });
      return null;
    }
    await act(async () => root.render(React.createElement(Harness, { key: outcome })));
    let accepted;
    await act(async () => {
      accepted = await state.actions.composerSubmit('keep me', { id: `s-${outcome}` });
    });
    assert.equal(accepted, true, `${outcome}: the bubble owns the message, so the composer clears`);
    assert.equal(state.prompts.length, 1, `${outcome}: the bubble stays`);
    assert.equal(state.prompts[0].steer, 'failed');
    assert.deepEqual(state.prompts[0].retry, { content: 'keep me', options: { id: `s-${outcome}` } });
  }
});

test('/compact sent mid-turn is held by the session and shows inline until the turn ends', async () => {
  const held = [];
  const capabilities = [];
  const execute = createSlashExecutor({
    turnBusy: true,
    sessionId: 's1',
    provider: 'p',
    model: 'm',
    effort: '',
    fast: false,
    fastCapable: false,
    invokeResult: async (action) => action(),
    invokeCapabilityResult: async (capability) => {
      capabilities.push(capability);
      return { value: { changed: false, scheduled: true } };
    },
    applySnapshot() {},
    submit: async () => true,
    setAttachmentError() {},
    clearNotice() {},
    showNotice() {},
    openGoalDialog() {},
    onBtw() {},
    openSkillMenu() {},
    onNewTask() {},
    onResumeSession() {},
    onOpenSessions() {},
    onOpenProjects() {},
    onOpenSettings() {},
    onOpenCommandSurface() {},
    onSlashHeld: (text) => held.push(text),
  });
  assert.equal(await execute('/compact'), true);
  assert.deepEqual(capabilities, ['compact'], 'the session keeps its own turn-end hold');
  assert.deepEqual(held, ['/compact']);
});

test('a typed message that reads like runtime text, taken with a completion after a tool result, is a bubble', async (t) => {
  const { rowsOf } = await import('../../../../packages/protocol-client/src/rows.ts');
  const { mountTranscriptPane } = await import('./test-support/transcript-pane.mjs');
  const typed = 'Reference files: notes.md';
  // The turn's items as the core sends them, live or in a page read after a reload (its steered row is `user_rows`' prompt).
  const items = [
    {
      type: 'userMessage',
      id: 'itm_prompt',
      content: [{ type: 'text', text: 'ping four times' }],
      clientSubmissionId: 'sub-prompt',
      displayText: 'ping four times',
      countsForPromptHistory: true,
      meta: { turnId: 't1', at: 1 },
    },
    {
      type: 'toolCall',
      id: 'itm_wait',
      name: 'task',
      input: { action: 'wait' },
      callId: 'call_1',
      meta: { status: 'completed', turnId: 't1', at: 2 },
      run: { result: 'Not waiting: a user message is waiting and must be answered first.', count: 1 },
    },
    {
      type: 'userMessage',
      id: 'itm_typed',
      content: [{ type: 'text', text: typed }],
      device: 'Web app',
      clientSubmissionId: 'sub-typed',
      displayText: typed,
      countsForPromptHistory: true,
      details: { source: 'steering', typed: true, submissionIds: ['sub-typed'] },
      meta: { turnId: 't1', at: 3, messageId: 'msg_typed' },
    },
    {
      type: 'toolCall',
      id: 'itm_card',
      name: 'shell',
      input: { type: 'result', status: 'completed', task_id: 'task-1', surface: 'shell' },
      meta: { status: 'completed', turnId: 't1', at: 3 },
      run: { result: 'exit code: 0', count: 1, completedCount: 1 },
    },
    { type: 'agentMessage', id: 'itm_reply', text: 'notes.md stays as a reference.', meta: { turnId: 't1', at: 4 } },
  ];
  const view = await mountTranscriptPane(t);
  await view.render({ items: items.flatMap(rowsOf) });
  const frame = view.frame();
  const bubble = frame.findIndex((row) => row.tag === 'UserMessage' && row.text.includes(typed));
  assert.notEqual(bubble, -1, JSON.stringify(frame));
  assert.ok(bubble < frame.findIndex((row) => row.tag === 'AssistantPart'), JSON.stringify(frame));
});

test('the same runtime-looking text is a bubble for the person and hidden for a routine or a 1.5.0 row, as 1.5.0 hid it', async (t) => {
  const { rowsOf } = await import('../../../../packages/protocol-client/src/rows.ts');
  const { mountTranscriptPane } = await import('./test-support/transcript-pane.mjs');
  const typed = 'Reference files: notes.md';
  // The person sends it from this pane behind a running turn: the bubble before the core's queue states it.
  const pane = await mountSendPane(t, { queuedAtSubmit: true });
  await pane.show({ settledItems: [prompt], busy: true, liveItem: streaming });
  let sending;
  await act(async () => {
    sending = pane.view.actions.composerSubmit(typed, { id: 'sub-typed', submittedAt: 10 });
  });
  await act(async () => {
    pane.host.reply(true);
    await sending;
  });
  const own = pane.bubble('sub-typed').item;
  // The queue as the core states it (transcript.rs `queued`, session-state `queueOf`): the person's entry, and a schedule's
  // routine with the same text.
  const entry = { text: typed, displayText: typed, mode: 'prompt', priority: 'next' };
  await pane.show({
    settledItems: [prompt],
    busy: true,
    queued: [
      { id: 'sub-typed', submittedAt: 10, typed: true, ...entry },
      { id: 'q-routine', submittedAt: 11, ...entry },
    ],
    liveItem: streaming,
  });
  const waiting = [pane.bubble('sub-typed').item, pane.bubble('q-routine').item];
  // Rows read back from history: the person's delivered row, and one 1.5.0 stored or a display archive replays.
  const user = (id, details) => ({
    type: 'userMessage',
    id,
    content: [{ type: 'text', text: typed }],
    displayText: typed,
    countsForPromptHistory: true,
    ...(details ? { details } : {}),
    meta: { turnId: 't1', at: 1 },
  });
  const history = [user('itm_legacy'), user('itm_typed', { source: 'steering', typed: true })].flatMap(rowsOf);

  const view = await mountTranscriptPane(t);
  const shown = () =>
    view
      .frame()
      .filter((row) => row.text.includes(typed))
      .map((row) => row.key);
  await view.render({ items: [prompt], busy: true, steerItems: [own] });
  assert.deepEqual(shown(), ['s1:sub-typed'], JSON.stringify(view.frame()));
  await view.render({ items: [prompt], busy: true, steerItems: waiting });
  assert.deepEqual(shown(), ['s1:sub-typed'], JSON.stringify(view.frame()));
  await view.render({ items: history });
  assert.deepEqual(shown(), ['s1:itm_typed'], JSON.stringify(view.frame()));
});
