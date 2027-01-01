import assert from 'node:assert/strict';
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
  { useSteerActions },
  { useConversationComposerActions },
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
  import('./steer-actions.ts'),
  import('./conversation-support.tsx'),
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

test('a waiting send of a bot or session offers Cancel and no Send now, by a core old or new', async (t) => {
  const items = steerPromptItems(
    [
      { id: 'b1', text: 'a note', priority: 'next', typed: false },
      { id: 'b2', text: 'a bot says', priority: 'next', fromAgent: 'scout' },
    ],
    []
  );
  const { view, flush } = await mountSteer(t, { steerItems: items, capability: () => null });
  await act(async () => view.steer.context.actions.sendNow('b1'));
  await flush();
  assert.deepEqual(view.takeovers, []);

  const [{ createRoot }, { SteerContext }, { SteerStatus }] = await Promise.all([
    import('react-dom/client'),
    import('./steer-actions.ts'),
    import('./transcript-steer-status.tsx'),
  ]);
  const host = document.body.appendChild(document.createElement('div'));
  const root = createRoot(host);
  t.after(() => act(() => root.unmount()));
  await act(async () =>
    root.render(
      React.createElement(
        SteerContext.Provider,
        { value: view.steer.context },
        items.map((item) => React.createElement(SteerStatus, { key: item.id, item }))
      )
    )
  );
  assert.deepEqual(
    [...host.querySelectorAll('button')].map((button) => button.getAttribute('aria-label') ?? button.textContent),
    ['Cancel message', 'Cancel message']
  );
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
