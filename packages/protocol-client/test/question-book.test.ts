// A question that ended shows its call answered as the call's record will, from its end until that record lands.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { test } from 'node:test';
import type { Json, JsonRpcNotification, ServerRequest } from '../src/api.ts';
import { connect } from '../src/client.ts';
import { MockNetwork } from '../src/mock.ts';
import type { Obj } from '../src/obj.ts';
import {
  askUserResultText,
  desktopSessionState,
  type SessionFold,
  sessionReducer,
  sessionStateOf,
} from '../src/session-state.ts';

const options = JSON.parse(readFileSync(new URL('../conformance/options.json', import.meta.url), 'utf8'));

// The questions and texts of mixdog-tools state/ask_user.rs's own tests.
const questions = [
  {
    question: 'Pick "one"',
    header: 'Pick',
    options: [
      { label: 'A', description: 'first' },
      { label: 'B', description: 'second' },
    ],
  },
  {
    question: 'Many',
    header: 'Many',
    multi_select: true,
    options: [
      { label: 'X', description: 'x' },
      { label: 'Y', description: 'y' },
    ],
  },
];
const DISMISSED =
  'User closed the questions without answering. Proceed with your best judgment; ask again only if something new depends on it.';
const PICKED =
  'User has answered your questions: "Pick \\"one\\""="A"; "Many"="X, Y" + "more" (typed). You can now continue with these answers in mind.';

test('a held answer reads as the result ask_user returns for the same decision', () => {
  const picks = [{ selected: ['A'] }, { selected: ['X', 'X', 'Y'], text: ' more ' }];
  assert.equal(askUserResultText(questions, { approved: true, answers: picks }), PICKED);
  assert.equal(askUserResultText(questions, { approved: true, answers: [{ selected: ['nope'] }, null] }), DISMISSED);
  assert.equal(
    askUserResultText(questions, { approved: true, answers: [{ selected: ['nope'] }, null], reply: '  go on ' }),
    'User replied in chat: "go on". You can now continue with these answers in mind.'
  );
  assert.equal(askUserResultText(questions, { approved: false }), DISMISSED);
});

const T = 'turn-1';
const call = (callId: string): Obj => ({
  type: 'toolCall',
  id: `itm-${callId}`,
  name: 'ask_user',
  input: { questions },
  run: { callId, startedAt: 2, count: 1, completedCount: 0, live: true },
  meta: { turnId: T, at: 2 },
});
const recorded = (callId: string, output: string): Obj => ({
  ...call(callId),
  output,
  run: { ...(call(callId).run as Obj), result: output, completedAt: 3, completedCount: 1 },
  meta: { turnId: T, at: 2, status: 'completed' },
});
const asking = (id: string, callId: string): ServerRequest =>
  ({
    id,
    method: 'item/tool/requestUserInput',
    params: {
      threadId: 'lead',
      turnId: T,
      itemId: callId,
      requestedAt: 1,
      order: 1,
      card: { id: `itm_${callId}`, kind: 'question', toolCallId: callId, args: { questions } },
    },
  }) as unknown as ServerRequest;
/** The ask_user call `callId` as the projected transcript shows it (a live turn's calls are members of a roll-up). */
function shownCall(items: unknown, callId: string): Obj | undefined {
  for (const row of items as Obj[]) {
    const members = Array.isArray(row.toolMembers) ? (row.toolMembers as Obj[]) : [row];
    const found = members.find((member) => (member.callId ?? member.id) === callId);
    if (found) return found;
  }
  return undefined;
}
const note = (method: string, params: Record<string, Json>): JsonRpcNotification =>
  ({ jsonrpc: '2.0', method, params: { threadId: 'lead', ...params } }) as JsonRpcNotification;

test("a question this client missed the end of holds as its thread's result says, and only a richer one replaces it", () => {
  const book = sessionReducer.requestBook!();
  let fold = sessionReducer.initial({ thread: { id: 'lead' }, state: {}, items: [] });
  fold = book.folded('lead', sessionReducer.apply(fold, note('item/completed', { turnId: T, item: call('c1') })));
  const request = asking('7', 'c1');
  book.offered(request);
  // The socket closed before the resolution came; the core does not offer it again, its thread says how it ended.
  book.dropped([request]);
  const result = (value: Obj) => note('thread/approvals/updated', { value: { toolApprovalResult: value } });
  const shown = (state: SessionFold) => shownCall(desktopSessionState(state, []).items, 'c1');
  fold = book.folded(
    'lead',
    sessionReducer.apply(fold, result({ id: 'itm_c1', approved: true, device: 'Pixel', at: 5 }))
  );
  assert.deepEqual([shown(fold)?.result, shown(fold)?.answerUnknown], ['', true], 'answered, what was said unknown');
  const answers = [{ selected: ['A'] }, { selected: ['X', 'Y'], text: 'more' }];
  const rich = { id: 'itm_c1', approved: true, device: 'Pixel', at: 5, answers };
  fold = book.folded('lead', sessionReducer.apply(fold, result(rich)));
  assert.deepEqual([shown(fold)?.result, shown(fold)?.answerUnknown], [PICKED, undefined]);
  fold = book.folded(
    'lead',
    sessionReducer.apply(fold, result({ id: 'itm_c1', approved: true, device: 'Pixel', at: 5 }))
  );
  assert.equal(shown(fold)?.result, PICKED, 'a poorer result does not replace it');
  fold = book.folded(
    'lead',
    sessionReducer.apply(fold, note('item/completed', { turnId: T, item: recorded('c1', PICKED) }))
  );
  assert.equal(fold.heldQuestions, undefined, 'the record superseded it');
  assert.equal(shown(fold)?.result, PICKED);
});

test("the core's acceptance of this client's answer ends the question in the update that takes its card away", {
  timeout: 5000,
}, async (t) => {
  const net = new MockNetwork();
  const connecting = connect<SessionFold>({
    target: { id: 'local' },
    connector: net,
    clientInfo: options.clientInfo,
    capabilities: options.capabilities,
    threadReducer: sessionReducer,
    clock: { sleep: () => Promise.resolve() },
    random: () => 0,
  });
  const conn = await net.accept();
  const init = JSON.parse(await conn.nextSent());
  conn.serverSend({ id: init.id, result: { ...options.initializeResult, serverInstanceId: 's1' } });
  await conn.nextSent(); // initialized
  const client = await connecting;
  t.after(() => client.close());
  const resumed = client.resumeThread('lead', { lastItems: 50 });
  const resume = JSON.parse(await conn.nextSent());
  conn.serverSend({
    id: resume.id,
    result: { thread: { id: 'lead' }, subscription: { id: 'sub', mode: 'snapshot', epoch: 'e1', startSeq: 1 } },
  });
  await resumed;
  const changed = () =>
    new Promise<void>((done) => {
      const off = client.store.subscribe((change) => {
        if (change.type !== 'thread' || change.threadId !== 'lead') return;
        off();
        done();
      });
    });
  let seq = 0;
  const feed = async (method: string, params: Record<string, Json>) => {
    const folded = changed();
    conn.serverSend({ method, params: { threadId: 'lead', ...params }, feed: { id: 'lead', epoch: 'e1', seq: seq++ } });
    await folded;
  };
  const session = () => sessionStateOf(client, 'lead')!;
  const heard = (type: 'serverRequest' | 'serverRequestResolved') =>
    new Promise<void>((done) => {
      const off = client.on((event) => {
        if (event.type !== type) return;
        off();
        done();
      });
    });
  await feed('thread/snapshot', { thread: { id: 'lead' }, items: [], state: {} });
  await feed('item/completed', { turnId: T, item: call('c1') });
  const offered = heard('serverRequest');
  conn.serverSend(asking('7', 'c1') as unknown as Json);
  await offered;
  assert.equal((session().toolApproval as Obj | null)?.id, 'itm_c1');

  const decision = { approved: true, answers: [{ selected: ['A'] }, { selected: ['X', 'Y'], text: 'more' }] };
  const answering = client.call('thread/approval/answer', { threadId: 'lead', approvalId: '7', result: decision });
  const sent = JSON.parse(await conn.nextSent());
  assert.equal(sent.method, 'thread/approval/answer');
  const states: Array<{ card: unknown; call: Obj | undefined }> = [];
  const off = client.store.subscribe((change) => {
    if (change.type === 'thread' && change.threadId === 'lead')
      states.push({ card: session().toolApproval, call: shownCall(session().items, 'c1') });
  });
  conn.serverSend({ id: sent.id, result: { accepted: true } });
  assert.deepEqual(await answering, { accepted: true });
  off();
  assert.equal(states.length, 1);
  assert.equal(states[0]!.card, null);
  assert.equal(states[0]!.call?.result, PICKED);
  assert.deepEqual(client.pendingServerRequests(), []);

  // The core's own resolution of the same answer changes nothing shown; the record takes over with the same result.
  const resolved = heard('serverRequestResolved');
  conn.serverSend({
    method: 'serverRequest/resolved',
    params: {
      threadId: 'lead',
      requestId: '7',
      resolution: { kind: 'decided', decision, device: 'DESKTOP-7', connectionKind: 'desktop', at: 9 },
    },
  });
  await resolved;
  assert.equal(shownCall(session().items, 'c1')?.result, PICKED);
  await feed('item/completed', { turnId: T, item: recorded('c1', PICKED) });
  assert.equal(shownCall(session().items, 'c1')?.result, PICKED);
  assert.equal(client.store.thread('lead')?.state.heldQuestions, undefined);
});
