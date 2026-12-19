import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { test } from 'node:test';
import type { Json, StoreChange } from '../src/api.ts';
import { connect } from '../src/client.ts';
import { MockNetwork } from '../src/mock.ts';
import { type SessionFold, sessionReducer, sessionStateOf } from '../src/session-state.ts';

const options = JSON.parse(readFileSync(new URL('../conformance/options.json', import.meta.url), 'utf8'));

test('session state joins thread updates, host shell jobs and pending approvals on the same surface', {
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

  const answer = async (result: Json): Promise<void> =>
    conn.serverSend({ id: JSON.parse(await conn.nextSent()).id, result });
  const thread = { id: 'lead' };
  const resumed = client.resumeThread(thread.id, { lastItems: 50 });
  await answer({ thread, subscription: { id: 'sub', mode: 'snapshot', epoch: 'e1', startSeq: 1 } });
  await resumed;
  const app = client.subscribeApp();
  await answer({ subscription: { id: 'as', mode: 'snapshot', epoch: 'ae', startSeq: 1 } });
  await app;

  const nextChange = (matches: (change: StoreChange) => boolean) =>
    new Promise<void>((resolve) => {
      const unsubscribe = client.store.subscribe((change) => {
        if (!matches(change)) return;
        unsubscribe();
        resolve();
      });
    });
  const nextThreadChange = () => nextChange((change) => change.type === 'thread' && change.threadId === thread.id);
  let seq = 0;
  const feed = (method: string, params: Record<string, Json>) => {
    const folded = nextThreadChange();
    conn.serverSend({
      method,
      params: { threadId: thread.id, ...params },
      feed: { id: thread.id, epoch: 'e1', seq: seq++ },
    });
    return folded;
  };
  const session = () => {
    const state = sessionStateOf(client, thread.id);
    assert.ok(state);
    return state;
  };

  assert.equal(sessionStateOf(client, thread.id), undefined);
  await feed('thread/snapshot', {
    thread,
    items: [],
    state: { title: 'Review', route: { sessionProvider: 'provider-a', sessionModel: 'model-a', fast: true } },
    hasOlder: true,
  });
  assert.equal(session().desktopSessionTitle, 'Review');
  assert.equal(session().transcriptHasOlder, true);
  assert.equal(session().fast, true);
  assert.equal(session().toolApproval, null);
  assert.equal(session().toolApprovalsWaiting, 0);

  await feed('thread/route/updated', { value: { sessionProvider: 'provider-b', sessionModel: 'model-b' } });
  assert.equal(session().sessionProvider, 'provider-b');
  assert.equal(session().sessionModel, 'model-b');
  assert.equal(session().fast, undefined, 'a replacement route drops fields the server omitted');
  assert.equal(session().desktopSessionTitle, 'Review');

  const appFolded = nextChange((change) => change.type === 'appSnapshot');
  const hostShellJobs = { count: 1, elapsedLabel: '2s', jobs: [{ id: 'host-job' }], finished: [] };
  conn.serverSend({
    method: 'app/snapshot',
    params: { sections: [{ section: 'hostShellJobs', key: null, revision: 1, value: hostShellJobs }] },
    feed: { id: 'app', epoch: 'ae', seq: 0 },
  });
  await appFolded;
  const shellJobs = { count: 1, elapsedLabel: '1s', jobs: [{ id: 'thread-job' }], finished: [] };
  await feed('thread/shellJobs/updated', { value: shellJobs });
  assert.deepEqual(session().hostShellJobs, hostShellJobs);
  assert.deepEqual(session().shellJobs, shellJobs);

  // Wire order is not presentation order; the worker's request belongs to the surface that owns the card.
  const offer = (id: string, order: number, threadId: string, command: string, surfaceThreadId?: string) =>
    conn.serverSend({
      id,
      method: 'item/tool/requestApproval',
      params: { threadId, surfaceThreadId, requestedAt: 1, order, kind: 'shell', tool: 'shell', request: { command } },
    });
  const workerThreadId = 'worker';
  // A frame that arrives after the turn's budget is handled in a later turn: wait until all three are.
  const offered = new Promise<void>((done) => {
    let seen = 0;
    const off = client.on((event) => {
      if (event.type === 'serverRequest' && ++seen === 3) {
        off();
        done();
      }
    });
  });
  offer('second', 2, thread.id, 'npm test');
  offer('first', 1, workerThreadId, 'npm run typecheck', thread.id);
  offer('unrelated', 0, 'other', 'git status');
  await offered;
  assert.deepEqual(session().toolApproval, { id: 'first', tool: 'shell', command: 'npm run typecheck' });
  assert.equal(session().toolApprovalsWaiting, 1);

  // Browser approvals have their own PC-only card and must never enter toolApproval, its queue count, or toolApprovalResult.
  const browserOffered = new Promise<void>((done) => {
    const off = client.on((event) => {
      if (event.type === 'serverRequest' && event.request.id === 'br-1') {
        off();
        done();
      }
    });
  });
  conn.serverSend({
    id: 'br-1',
    method: 'item/browser/requestApproval',
    params: {
      threadId: thread.id,
      requestedAt: 1,
      order: 0,
      action: 'submit',
      request: { action: 'submit', url: 'https://example.com' },
    },
  });
  await browserOffered;
  assert.deepEqual(session().toolApproval, { id: 'first', tool: 'shell', command: 'npm run typecheck' });
  assert.equal(session().toolApprovalsWaiting, 1);
  const browserResolved = new Promise<void>((done) => {
    const off = client.on((event) => {
      if (event.type === 'serverRequestResolved' && event.params.requestId === 'br-1') {
        off();
        done();
      }
    });
  });
  conn.serverSend({
    method: 'serverRequest/resolved',
    params: { threadId: thread.id, requestId: 'br-1', resolution: { kind: 'cancelled', at: 2 } },
  });
  await browserResolved;
  assert.equal(session().toolApprovalResult, undefined);

  const resolve = async (requestId: string, ownerThreadId: string) => {
    const leadRefreshed = nextThreadChange();
    conn.serverSend({
      method: 'serverRequest/resolved',
      params: { threadId: ownerThreadId, requestId, resolution: { kind: 'cancelled', at: 3 } },
    });
    await leadRefreshed;
  };
  await resolve('first', workerThreadId);
  assert.deepEqual(session().toolApproval, { id: 'second', tool: 'shell', command: 'npm test' });
  assert.equal(session().toolApprovalsWaiting, 0);
  await resolve('second', thread.id);
  assert.equal(session().toolApproval, null);
  assert.deepEqual(session().toolApprovalResult, {
    id: 'second',
    approved: false,
    device: '',
    at: 3,
    interrupted: true,
  });
  assert.deepEqual(session().hostShellJobs, hostShellJobs);
});

test('serverRequest/resolved populates toolApprovalResult (answers and reply included) in the same update that clears toolApproval, before thread/approvals/updated', {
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

  const answer = async (result: Json): Promise<void> =>
    conn.serverSend({ id: JSON.parse(await conn.nextSent()).id, result });
  const thread = { id: 'thr_q' };
  const resumed = client.resumeThread(thread.id, { lastItems: 50 });
  await answer({ thread, subscription: { id: 'sub', mode: 'snapshot', epoch: 'ep-q', startSeq: 1 } });
  await resumed;

  const nextThreadChange = () =>
    new Promise<void>((done) => {
      const off = client.store.subscribe((change) => {
        if (change.type === 'thread' && change.threadId === thread.id) {
          off();
          done();
        }
      });
    });
  let seq = 0;
  const feed = (method: string, params: Record<string, Json>) => {
    const folded = nextThreadChange();
    conn.serverSend({
      method,
      params: { threadId: thread.id, ...params },
      feed: { id: thread.id, epoch: 'ep-q', seq: seq++ },
    });
    return folded;
  };
  const session = () => {
    const state = sessionStateOf(client, thread.id);
    assert.ok(state);
    return state;
  };

  await feed('thread/snapshot', { thread, items: [], state: {} });

  // Core offers an ask_user card whose card.id differs from requestId (room_approval::card_id).
  const offered = new Promise<void>((done) => {
    const off = client.on((event) => {
      if (event.type === 'serverRequest') {
        off();
        done();
      }
    });
  });
  conn.serverSend({
    id: '42',
    method: 'item/tool/requestUserInput',
    params: {
      threadId: thread.id,
      requestedAt: 10,
      order: 1,
      card: { id: 'itm_card42', kind: 'question', toolCallId: 'call-q1', args: { questions: [] } },
    },
  });
  await offered;
  assert.equal((session().toolApproval as { id?: string } | null)?.id, 'itm_card42');

  // serverRequest/resolved arrives BEFORE thread/approvals/updated (which is delayed on the thread feed).
  const snapshotsOnClear: Array<{ approval: unknown; result: unknown }> = [];
  const offCapture = client.store.subscribe((change) => {
    if (change.type === 'thread' && change.threadId === thread.id) {
      const s = session();
      snapshotsOnClear.push({ approval: s.toolApproval, result: s.toolApprovalResult });
    }
  });
  const cleared = nextThreadChange();
  conn.serverSend({
    method: 'serverRequest/resolved',
    params: {
      threadId: thread.id,
      requestId: '42',
      resolution: {
        kind: 'decided',
        device: 'Pixel 9',
        connectionKind: 'phone',
        at: 200,
        decision: {
          approved: true,
          answers: [{ selected: ['A'] }, null, null],
          reply: 'keep it short',
        },
      },
    },
  });
  await cleared;
  offCapture();

  // The very first store update that drops toolApproval already carries the exact toolApprovalResult.
  assert.equal(snapshotsOnClear.length, 1);
  assert.equal(snapshotsOnClear[0]!.approval, null);
  assert.deepEqual(snapshotsOnClear[0]!.result, {
    id: 'itm_card42',
    approved: true,
    device: 'Pixel 9',
    at: 200,
    answers: [{ selected: ['A'] }, null, null],
    reply: 'keep it short',
  });

  // A stale/older thread/approvals/updated queued on the feed before resolution must not clobber it.
  await feed('thread/approvals/updated', {
    value: { toolApprovalResult: { id: 'itm_old', approved: false, device: '', at: 100 } },
  });
  assert.equal((session().toolApprovalResult as { id?: string } | null)?.id, 'itm_card42');

  // The matching thread/approvals/updated catches up and hands over cleanly.
  await feed('thread/approvals/updated', {
    value: {
      toolApprovalResult: {
        id: 'itm_card42',
        approved: true,
        device: 'Pixel 9',
        at: 200,
        answers: [{ selected: ['A'] }, null, null],
        reply: 'keep it short',
      },
    },
  });
  assert.deepEqual(session().toolApprovalResult, {
    id: 'itm_card42',
    approved: true,
    device: 'Pixel 9',
    at: 200,
    answers: [{ selected: ['A'] }, null, null],
    reply: 'keep it short',
  });
});
