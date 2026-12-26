// Where a model's thoughts stand in the transcript as its turn runs, from the core's own notifications to the rows drawn:
// every row in the order it happened, in its place for good, and the same rows once the conversation is read again.
import assert from 'node:assert/strict';
import test from 'node:test';
import { act } from 'react';
import { desktopSessionState, sessionReducer } from '../../../../packages/protocol-client/src/session-state.ts';
import { defaultSessionLaneStore } from './session-lane-store.ts';
import { assertSteadyFrames, mountTranscriptPane } from './test-support/transcript-pane.mjs';
import { transcriptTurnKeys } from './renderer-logic.mjs';
import { useConversationRetry } from './use-conversation-retry.ts';

const turnId = 'turn1';
const user = (id, text, source) => ({
  type: 'userMessage',
  id,
  content: [{ type: 'text', text }],
  meta: { at: 1_000, ...(source ? { source } : {}) },
});
const thinking = (id, text, seconds) => ({
  type: 'reasoning',
  id,
  summary: [],
  content: text ? [text] : [],
  meta: text ? { at: 5_000 + seconds * 1_000, ext: { startedAt: 5_000 } } : { at: 5_000 },
});
const call = (id, name, input, output) => ({
  type: 'toolCall',
  id,
  name,
  input,
  ...(output === undefined ? {} : { output }),
  run: { callId: id, startedAt: 6_000, ...(output === undefined ? { live: true, completedCount: 0 } : {}) },
  meta: { at: 6_000, status: output === undefined ? 'inProgress' : 'completed' },
});
const read = (id, output) => call(id, 'read', { path: `src/${id}.ts` }, output);
const reply = (id, text) => ({ type: 'agentMessage', id, text, meta: { at: 7_000 } });
const divider = { type: 'contextCompaction', id: 'k1', meta: { at: 7_000 } };
const turnEnd = (extra = {}) => ({
  type: 'turnEnd',
  id: 'end',
  status: 'done',
  elapsedMs: 40_000,
  meta: { at: 9_000 },
  ...extra,
});
/** An end as the core states it: what the turn showed beside its replies. */
const counted = (ext) => ({ finalAssistantId: 'a1', meta: { at: 9_000, ext: { thinkingElapsedMs: 5_000, ...ext } } });

/** The reply under way, its lines and the one still being written. */
function liveReply({ streamingTail, streamingPartial }) {
  const row = streamingTail ?? streamingPartial?.tail;
  return row ? { ...row, text: `${streamingTail?.text ?? ''}${streamingPartial?.text ?? ''}` } : null;
}

/** A pane on the state the core's notifications fold to. */
async function openTurn(t) {
  const pane = await mountTranscriptPane(t);
  const items = [user('u1', 'Fix it')];
  const initial = (all) => sessionReducer.initial({ thread: { id: 't' }, state: {}, items: all, hasOlder: false });
  let fold = initial(items);
  let waiting = [];
  const show = async (busy) => {
    const state = desktopSessionState(fold, []);
    const liveThought = state.streamingThought ?? null;
    await act(async () =>
      defaultSessionLaneStore.apply({
        sessionId: 's1',
        snapshot: {
          sessionId: 's1',
          items: state.items,
          busy,
          turnId: busy ? turnId : '',
          streamingThought: liveThought,
        },
      })
    );
    await pane.render({
      items: state.items,
      busy,
      liveThought,
      liveItem: liveReply(state),
      steerItems: waiting,
      activityAt: busy ? 1_000 : 0,
    });
    // The word a screen reader is told as a reply ends is no part of its row.
    return pane
      .frame()
      .filter((row) => row.tag !== 'TurnGap' && row.tag !== 'BandRest')
      .map((row) => ({ ...row, text: row.text.replace('Response complete.', '') }));
  };
  const tell = (method, params) => {
    fold = sessionReducer.apply(fold, { method, params: { threadId: 't', turnId, ...params } });
  };
  t.after(() => act(async () => defaultSessionLaneStore.apply({ sessionId: 's1', snapshot: null })));
  const begin = (item) => tell('item/started', { item });
  const settle = (item) => {
    items.push(item);
    tell('item/completed', { item });
  };
  await show(true);
  return {
    pane,
    show: () => show(true),
    async thinks(id, ...deltas) {
      begin(thinking(id));
      return this.says(id, ...deltas);
    },
    /** Words of the thought `id`, begun before. */
    async says(id, ...deltas) {
      let rows;
      for (const delta of deltas) {
        tell('item/reasoning/textDelta', { itemId: id, delta });
        rows = await show(true);
      }
      return rows;
    },
    async thought(id, text, seconds) {
      settle(thinking(id, text, seconds));
      return show(true);
    },
    async calls(item) {
      begin(item);
      return show(true);
    },
    async writes(id, ...deltas) {
      begin(reply(id, ''));
      let rows;
      for (const delta of deltas) {
        tell('item/agentMessage/delta', { itemId: id, delta });
        rows = await show(true);
      }
      return rows;
    },
    async lands(...landed) {
      for (const item of landed) settle(item);
      return show(true);
    },
    /** The person sends `text`: it waits under the turn's work until the model reads it (`reads`). */
    async sends(id, text) {
      waiting = [
        ...waiting,
        { id, kind: 'user', text, pending: true, accepted: true, steer: 'pending', queuedBehindTurn: true, at: 6_500 },
      ];
      return show(true);
    },
    async reads(...ids) {
      const sent = waiting.filter((item) => ids.includes(item.id));
      waiting = waiting.filter((item) => !ids.includes(item.id));
      for (const { id, text } of sent) settle(user(id, text, 'steering'));
      return show(true);
    },
    /** The turn ends: its rows, checked through the turn's frames and against the conversation read again. */
    async ends(extra) {
      settle(turnEnd(extra));
      tell('turn/completed', {});
      const live = await show(false);
      assertSteadyFrames(pane.frames);
      fold = initial(items);
      assert.deepEqual(await show(false), live, 'read again, the conversation shows the same rows');
      return live.map(({ tag, text }) => [tag, text]);
    },
    /** The conversation read again from item `id` on: what came before is on a page not loaded. */
    async reopensFrom(id) {
      fold = initial(items.slice(items.findIndex((item) => item.id === id)));
      return drawn(await show(false));
    },
  };
}

const drawn = (rows) => rows.map(({ tag, text }) => [tag, text]);

test('thoughts alone get a row above the text they led to, and one that says nothing gets none', async (t) => {
  const turn = await openTurn(t);
  const running = await turn.thinks('r1', '**Reading', ' the request**\n\nThe user wants');
  assert.deepEqual(
    running.map((row) => row.tag),
    ['UserMessage', 'ToolActivity', 'Thinking']
  );
  assert.equal(turn.pane.rows[1].line, true, 'the line stands in the row of the thought under way');
  assert.equal(running[2].text, '', 'and is the only one');
  await turn.thought('r1', '**Reading the request**\n\nThe user wants it fixed.', 6);
  const writing = await turn.writes('a1', 'It is ');
  assert.deepEqual(drawn(writing).slice(1, 3), [
    ['ToolActivity', 'Thought for 6s'],
    ['AssistantPart', 'It is'],
  ]);
  assert.equal(writing.at(-1).tag, 'Thinking', 'the mark goes on under the text');
  assert.equal(writing[1].key, running[1].key, 'in the row the line stood in');
  await turn.lands(reply('a1', 'It is fixed.'));
  await turn.thinks('r2');
  const blank = await turn.lands(thinking('r2', '', 0), read('t1', 'ok'));
  assert.deepEqual(
    blank.map((row) => row.tag),
    ['UserMessage', 'ToolActivity', 'AssistantPart', 'ToolActivity', 'Thinking']
  );
  await turn.lands(reply('a2', 'Done.'));
  const rows = await turn.ends({ finalAssistantId: 'a2' });
  assert.deepEqual(rows.slice(1, 4), [
    ['ToolActivity', 'Thought for 6s'],
    ['AssistantPart', 'It is fixed.'],
    ['ToolActivity', 'Read file'],
  ]);
});

test('a thought whose words are kept from the reader keeps its line, live and read again', async (t) => {
  const turn = await openTurn(t);
  const redacted = { ...thinking('r1', '', 0), meta: { at: 11_000, ext: { startedAt: 5_000, redacted: true } } };
  await turn.thinks('r1');
  const shown = await turn.lands(redacted);
  assert.equal(shown[1].tag, 'ToolActivity');
  await turn.lands(reply('a1', 'Done.'));
  const rows = await turn.ends({ finalAssistantId: 'a1' });
  assert.deepEqual(rows[1], ['ToolActivity', 'Thought for 6s']);
});

test('words that come late stand over the text under way, which is not cut', async (t) => {
  const turn = await openTurn(t);
  await turn.thinks('r1');
  await turn.writes('a1', 'It is ');
  const late = await turn.says('r1', 'First I look.');
  assert.deepEqual(
    late.map((row) => row.tag),
    ['UserMessage', 'ToolActivity', 'AssistantPart', 'Thinking']
  );
  const shown = await turn.thought('r1', 'First I look.', 2);
  assert.deepEqual(drawn(shown).slice(1, 3), [
    ['ToolActivity', 'Thought for 2s'],
    ['AssistantPart', 'It is'],
  ]);
  await turn.lands(reply('a1', 'It is fixed.'));
  await turn.ends({ finalAssistantId: 'a1' });
});

test('a group with calls names the calls and holds the thoughts in their order', async (t) => {
  const turn = await openTurn(t);
  await turn.thinks('r1', 'First I look.');
  await turn.thought('r1', 'First I look.', 2);
  await turn.calls(read('t1'));
  await turn.lands(read('t1', 'ok'));
  await turn.thinks('r2', 'Now the second.');
  await turn.thought('r2', 'Now the second.', 3);
  await turn.lands(reply('a1', 'Done.'));
  const group = turn.pane.rows.find((row) => row._tag === 'ToolActivity');
  assert.deepEqual(
    group.steps.map((step) => step.id),
    ['r1', 't1', 'r2']
  );
  const rows = await turn.ends({ finalAssistantId: 'a1' });
  assert.deepEqual(rows[1], ['ToolActivity', 'Read file']);
});

test('a message sent while the model thinks splits its work: the thought stays above, the next goes on below', async (t) => {
  const turn = await openTurn(t);
  await turn.thinks('r1', 'First I look.');
  const waits = await turn.sends('q1', 'Also the docs');
  assert.deepEqual(
    waits.map((row) => row.tag),
    ['UserMessage', 'ToolActivity', 'UserMessage', 'Thinking']
  );
  assert.equal(waits[1].text, 'Thinking', 'the thought still under way');
  assert.equal(turn.pane.rows[1].line, false);
  assert.equal(turn.pane.rows.at(-1).work.key, turn.pane.rows[1].key, 'the line goes on under the message');
  assert.notEqual(waits[3].text, '');
  await turn.thought('r1', 'First I look.', 2);
  await turn.reads('q1');
  await turn.thinks('r2', 'Now the docs.');
  const below = await turn.thought('r2', 'Now the docs.', 4);
  assert.deepEqual(
    below.map((row) => row.tag),
    ['UserMessage', 'ToolActivity', 'UserMessage', 'ToolActivity', 'Thinking']
  );
  assert.equal(below[1].text, 'Thought for 2s');
  await turn.lands(reply('a1', 'Both done.'));
  const rows = await turn.ends({ finalAssistantId: 'a1' });
  assert.deepEqual(
    rows.slice(1, 4).map(([tag]) => tag),
    ['ToolActivity', 'UserMessage', 'ToolActivity']
  );
  assert.deepEqual([rows[1][1], rows[3][1]], ['Thought for 2s', 'Thought for 4s']);
  assert.match(rows.at(-1)[1], /Both done\..*Worked for 40s/, 'the end counts the whole turn');
});

test('a turn that only thought before a message sent into it, and then answered, tells how long it worked', async (t) => {
  const turn = await openTurn(t);
  await turn.thinks('r1', 'First I look.');
  await turn.sends('q1', 'Also the docs');
  await turn.thought('r1', 'First I look.', 2);
  await turn.reads('q1');
  await turn.lands(reply('a1', 'Both done.'));
  const rows = await turn.ends(counted({ toolCount: 0, thoughtShown: true }));
  assert.deepEqual(
    rows.map(([tag]) => tag),
    ['UserMessage', 'ToolActivity', 'UserMessage', 'AssistantPart']
  );
  assert.match(rows.at(-1)[1], /Both done\..*Worked for 40s/);
  assert.match((await turn.reopensFrom('q1')).at(-1)[1], /Both done\..*Worked for 40s/, 'the thought is not loaded');
});

test('a turn whose model shows no words of its thinking and calls no tool does not say it worked', async (t) => {
  const turn = await openTurn(t);
  await turn.thinks('r1');
  await turn.lands(thinking('r1', '', 0), reply('a1', 'Done.'));
  const rows = await turn.ends(counted({ toolCount: 0 }));
  assert.doesNotMatch(rows.at(-1)[1], /Worked for/);
});

test('a retry of a turn that failed with thoughts alone sends its message again', async () => {
  const items = [
    { kind: 'user', id: 'u1', text: 'Fix it', checkpointId: 'cp1' },
    { kind: 'thought', id: 'r1', text: 'First I look.' },
    { kind: 'turndone', id: 'd1', status: 'error', attemptId: 'att1', checkpointId: 'cp1' },
  ];
  const retry = async (all) => {
    const keys = transcriptTurnKeys(all);
    const done = [];
    const { retryTurn } = useConversationRetry(
      all,
      keys,
      async (text) => done.push(`sent ${text}`) > 0,
      async () => done.push('resumed') > 0
    );
    assert.equal(await retryTurn(keys[0]), true);
    return done;
  };
  assert.deepEqual(await retry(items), ['sent Fix it']);
  const answered = items.toSpliced(2, 0, { kind: 'assistant', id: 'a1', text: 'It is' });
  assert.deepEqual(await retry(answered), ['resumed'], 'a turn that wrote something goes on from there');
});

test('a message sent while a tool runs, and two in a row, stand between the work done before and after them', async (t) => {
  const turn = await openTurn(t);
  await turn.thinks('r1', 'First I look.');
  await turn.thought('r1', 'First I look.', 2);
  await turn.calls(read('t1'));
  await turn.sends('q1', 'Also the docs');
  await turn.sends('q2', 'And the tests');
  await turn.lands(read('t1', 'ok'));
  await turn.reads('q1', 'q2');
  await turn.thinks('r2', 'Now both.');
  await turn.thought('r2', 'Now both.', 1);
  await turn.calls(read('t2'));
  await turn.lands(read('t2', 'ok'), reply('a1', 'All done.'));
  const rows = await turn.ends({ finalAssistantId: 'a1' });
  assert.deepEqual(
    rows.slice(1, 5).map(([tag]) => tag),
    ['ToolActivity', 'UserMessage', 'UserMessage', 'ToolActivity']
  );
  assert.deepEqual([rows[1][1], rows[4][1]], ['Read file', 'Read file']);
});

test('a message sent while text streams stands under that text, and the next thought under the message', async (t) => {
  const turn = await openTurn(t);
  await turn.thinks('r1', 'First I look.');
  await turn.thought('r1', 'First I look.', 2);
  await turn.writes('a1', 'It is ');
  await turn.sends('q1', 'Also the docs');
  await turn.lands(reply('a1', 'It is fixed.'));
  await turn.reads('q1');
  await turn.thinks('r2', 'Now the docs.');
  await turn.thought('r2', 'Now the docs.', 4);
  await turn.lands(reply('a2', 'Both done.'));
  const rows = await turn.ends({ finalAssistantId: 'a2' });
  assert.deepEqual(
    rows.map(([tag]) => tag),
    ['UserMessage', 'ToolActivity', 'AssistantPart', 'UserMessage', 'ToolActivity', 'AssistantPart']
  );
  assert.deepEqual([rows[1][1], rows[4][1]], ['Thought for 2s', 'Thought for 4s']);
});

test('an interrupted turn keeps the thought it was at, above its end', async (t) => {
  const turn = await openTurn(t);
  await turn.thinks('r1', 'First I look.');
  await turn.thought('r1', 'First I look.', 2);
  const rows = await turn.ends({ status: 'cancelled' });
  assert.deepEqual(
    rows.map(([tag]) => tag),
    ['UserMessage', 'ToolActivity', 'AssistantPart']
  );
  assert.equal(rows[1][1], 'Thought for 2s');
});

test('a compaction and a sub-agent’s call leave the rows of the thoughts around them in place', async (t) => {
  const turn = await openTurn(t);
  await turn.thinks('r1', 'First I look.');
  await turn.thought('r1', 'First I look.', 2);
  await turn.calls(call('w1', 'agent', { type: 'spawn', tag: 'scout', prompt: 'Look' }));
  await turn.lands(
    call('w1', 'agent', { type: 'spawn', tag: 'scout', prompt: 'Look' }, 'agent task: t1\nstatus: running')
  );
  await turn.lands(divider);
  await turn.thinks('r2', 'Where was I?');
  await turn.thought('r2', 'Where was I?', 3);
  await turn.lands(reply('a1', 'Done.'));
  const rows = await turn.ends({ finalAssistantId: 'a1' });
  assert.deepEqual(
    rows.map(([tag]) => tag),
    ['UserMessage', 'ToolActivity', 'AssistantPart', 'ToolActivity', 'AssistantPart']
  );
  assert.equal(rows[3][1], 'Thought for 3s');
});
