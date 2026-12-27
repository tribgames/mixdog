import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { test } from 'node:test';
import { connect } from '../src/client.ts';
import { MockNetwork } from '../src/mock.ts';
import { sessionReducer } from '../src/session-state.ts';
import type { SessionFold } from '../src/session-state.ts';

const options = JSON.parse(readFileSync(new URL('../conformance/options.json', import.meta.url), 'utf8'));
const macrotask = () => new Promise<void>((r) => setImmediate(r));
const FOLDS = 4;
const STEPS = 30;
/** A fold's units of work: its steps, the check that finds the reducer done, and at most this many asks of the blob scan. */
const SCAN_ASKS = 3;
// A test that never settles is a failure, not a hang.
const DEADLINE = { timeout: 20_000 };
const thread = (id: string) => ({
  id,
  preview: '',
  title: '',
  updatedAt: 1,
  messageCount: 0,
  cwd: '/w',
  classification: {},
  projectPath: null,
});
const snapshot = (id: string, epoch: string, seq: number, pad: number) => ({
  method: 'thread/snapshot',
  params: {
    thread: thread(id),
    items: [],
    state: { title: 'T' },
    hasOlder: false,
    padding: Array.from({ length: pad }, (_, i) => i),
  },
  feed: { id, epoch, seq },
});

interface Turn {
  /** Fake time everything the turn ran spent. */
  spent: number;
  /** Steps taken in it, by fold. */
  steps: string[];
  /** Folds that finished in it. */
  finished: number;
}

interface Config {
  budgetMs: number;
  stepMs: number;
  steps?: number;
  /** Elements of the array in every snapshot's params, which the blob scan visits. */
  pad?: number;
  /** Every 
ow() call advances the clock by 1 ms (on top of the reducer's charges), so a turn's second ask always finds the budget of 0 spent. */
  advancing?: boolean;
  /** The first yield request throws synchronously instead of returning a promise. */
  throwFirstYield?: boolean;
}

async function harness(config: Config) {
  const steps = config.steps ?? STEPS;
  const pad = config.pad ?? 0;
  let t = 0;
  let turnNo = -1;
  let activity = 0;
  let throwNext = config.throwFirstYield === true;
  let attaching = true;
  const requests: Array<{ resolve: () => void; reject: (error: unknown) => void }> = [];
  /** Every step of every fold, and each fold's finish: its fold and the released turn it ran in (-1: before the first release). */
  const log: Array<{ id: string; turn: number; done?: true }> = [];
  const reducer: typeof sessionReducer = {
    ...sessionReducer,
    *initialSteps(params) {
      const id = (params as unknown as { thread: { id: string } }).thread.id;
      for (let i = 0; i < steps; i++) {
        activity++;
        t += config.stepMs;
        log.push({ id, turn: turnNo });
        yield;
      }
      activity++;
      log.push({ id, turn: turnNo, done: true });
      return sessionReducer.initial(params);
    },
  };
  const net = new MockNetwork();
  const connecting = connect<SessionFold>({
    target: { id: 'local' },
    connector: net,
    clientInfo: options.clientInfo,
    capabilities: options.capabilities,
    threadReducer: reducer,
    clock: { sleep: () => Promise.resolve() },
    random: () => 0,
    turn: {
      budgetMs: config.budgetMs,
      now: () => (config.advancing ? ++t : t),
      yieldTurn: () => {
        // While the sessions attach, a reply that arrives after the turn's budget waits for a real turn.
        if (attaching) return macrotask();
        activity++;
        if (throwNext) {
          throwNext = false;
          throw new Error('no loop');
        }
        return new Promise<void>((resolve, reject) => requests.push({ resolve, reject }));
      },
    },
  });
  const conn = await net.accept();
  const init = JSON.parse(await conn.nextSent());
  conn.serverSend({ id: init.id, result: { ...options.initializeResult, serverInstanceId: 's1' } });
  await conn.nextSent();
  const client = await connecting;
  const ids = Array.from({ length: FOLDS }, (_, i) => `t${i}`);
  for (const id of ids) {
    const resumed = client.resumeThread(id, { lastItems: 50 });
    const req = JSON.parse(await conn.nextSent());
    conn.serverSend({
      id: req.id,
      result: { thread: thread(id), subscription: { id: `sub-${id}`, mode: 'snapshot', epoch: 'e1', startSeq: 1 } },
    });
    await resumed;
  }
  attaching = false;
  /** Until a macrotask passes with nothing done: every microtask chain the last step set off has run out. */
  const settle = async () => {
    for (let seen = -1; seen !== activity; ) {
      seen = activity;
      await macrotask();
    }
  };
  /** One socket read: every session's snapshot arrives in the same loop turn, so the folds start together. `spendBeforeScan`
   *  is fake time that passes before any fold's blob scan runs (they run in microtasks, after this synchronous read). */
  const startAll = async (spendBeforeScan = 0, only = ids) => {
    // The read is a turn of its own: its first frame opens the turn, not one already spent.
    await macrotask();
    for (const id of only) conn.serverSend(snapshot(id, 'e1', 0, pad));
    t += spendBeforeScan;
    await settle();
  };
  /** The app feed: subscribes, and delivers an app snapshot of count sections; with `lastIsStub`, the last is a section the
   *  server left as a stub (no value to resolve). */
  const startApp = async (count: number, lastIsStub = false) => {
    const subscribed = client.subscribeApp();
    const sub = JSON.parse(await conn.nextSent());
    conn.serverSend({ id: sub.id, result: { subscription: { id: 'as', mode: 'snapshot', epoch: 'ae', startSeq: 1 } } });
    await subscribed;
    const sections = Array.from({ length: count }, (_, i) => ({
      section: 'agents',
      key: `k${i}`,
      revision: 1,
      ...(lastIsStub && i === count - 1 ? { stub: { count: 1, stub: true } } : { value: i }),
    }));
    // The snapshot is a socket read of its own, after the reply's.
    await macrotask();
    conn.serverSend({ method: 'app/snapshot', params: { sections }, feed: { id: 'app', epoch: 'ae', seq: 0 } });
    await settle();
  };
  /** One loop turn: answers every yield request queued so far (a loop turn runs all the immediates queued before it) and lets
   *  everything they set running finish. */
  const release = async (): Promise<Turn | null> => {
    const asked = requests.splice(0);
    if (asked.length === 0) return null;
    const from = t;
    const before = log.length;
    turnNo++;
    for (const request of asked) request.resolve();
    await settle();
    const ran = log.slice(before);
    return {
      spent: t - from,
      steps: ran.filter((s) => !s.done).map((s) => s.id),
      finished: ran.filter((s) => s.done).length,
    };
  };
  /** Turns until nobody asks for one. Every turn runs at least one unit of work, so a run of `units` units takes at most that
   *  many turns: more is a turn that advanced nothing. */
  const drain = async (units: number) => {
    const turns: Turn[] = [];
    for (let turn = await release(); turn; turn = await release()) {
      turns.push(turn);
      assert.ok(turns.length <= units, `${turns.length} turns for ${units} units of work`);
    }
    return turns;
  };
  const stepsOf = (id: string) => log.filter((s) => s.id === id && !s.done);
  const unitsOf = (perFold: number) => FOLDS * (perFold + 1 + SCAN_ASKS);
  /** The link dropped because the waiting folds failed: the client dials again, and every session is resumed on it. Serves that
   *  connection, then lets the sessions re-attach (answers their resume with a snapshot), and returns when all have asked. */
  const reattach = async () => {
    const next = await net.accept();
    const resumed = new Set<string>();
    let allResumed!: () => void;
    const all = new Promise<void>((r) => (allResumed = r));
    void (async () => {
      for (;;) {
        const frame = JSON.parse(await next.nextSent());
        if (frame.method === 'initialize')
          next.serverSend({ id: frame.id, result: { ...options.initializeResult, serverInstanceId: 's2' } });
        else if (frame.method === 'thread/resume') {
          const id = frame.params.threadId as string;
          next.serverSend({
            id: frame.id,
            result: {
              thread: thread(id),
              subscription: { id: `sub2-${id}`, mode: 'snapshot', epoch: 'e2', startSeq: 1 },
            },
          });
          next.serverSend(snapshot(id, 'e2', 0, pad));
          resumed.add(id);
          if (resumed.size === FOLDS) allResumed();
        } else if (frame.id !== undefined) next.serverSend({ id: frame.id, result: {} });
      }
    })();
    await all;
    assert.deepEqual([...resumed].sort(), ids, 'every session re-attached');
    await settle();
  };
  return {
    net,
    conn,
    client,
    ids,
    requests,
    log,
    turnNo: () => turnNo,
    startAll,
    startApp,
    release,
    drain,
    settle,
    stepsOf,
    unitsOf,
    reattach,
    steps,
  };
}

/** Per released turn: the turn spent at most one budget plus the longest step, and ran at least one unit. */
function assertTurns(turns: Turn[], budgetMs: number, stepMs: number): void {
  turns.forEach((turn, i) => {
    assert.ok(turn.steps.length + turn.finished >= 1, `turn ${i} advanced no fold`);
    assert.ok(
      turn.spent <= budgetMs + stepMs,
      `turn ${i} spent ${turn.spent} ms (limit ${budgetMs + stepMs}): ${turn.steps.join(',')}`
    );
  });
}

test(
  'concurrent folds share one budget per loop turn, and each advances within a bounded number of turns',
  DEADLINE,
  async () => {
    const h = await harness({ budgetMs: 8, stepMs: 1 });
    await h.startAll();
    const turns = await h.drain(h.unitsOf(STEPS));
    assertTurns(turns, 8, 1);
    for (const id of h.ids) {
      const at = [-1, ...h.stepsOf(id).map((s) => s.turn)];
      assert.equal(h.stepsOf(id).length, STEPS, `${id} finished`);
      for (let i = 1; i < at.length; i++)
        assert.ok(at[i]! - at[i - 1]! <= FOLDS, `${id} waited ${at[i]! - at[i - 1]!} turns`);
    }
    assert.ok(
      turns.length <= Math.ceil((FOLDS * STEPS) / 8) + FOLDS,
      `${turns.length} turns for ${FOLDS * STEPS} steps`
    );
  }
);

test('a fold cancelled while it waits does not stop the others', DEADLINE, async () => {
  const h = await harness({ budgetMs: 8, stepMs: 1 });
  await h.startAll();
  await h.release();
  const unsubscribed = h.client.unsubscribeThread('t0');
  const req = JSON.parse(await h.conn.nextSent());
  h.conn.serverSend({ id: req.id, result: {} });
  await unsubscribed;
  const stepsBefore = h.stepsOf('t0').length;
  const turns = await h.drain(h.unitsOf(STEPS));
  assertTurns(turns, 8, 1);
  for (const id of h.ids.slice(1)) assert.equal(h.stepsOf(id).length, STEPS, `${id} finished`);
  assert.ok(h.stepsOf('t0').length - stepsBefore <= 1, 'the cancelled fold stopped at its next turn');
});

test(
  'a frame that arrives after the turn budget is spent waits for a later turn, and the close behind it waits too',
  DEADLINE,
  async () => {
    // Every clock read advances 1 ms on a 0 ms budget: the frame that opens the read's turn spends it.
    const h = await harness({ budgetMs: 0, stepMs: 1, steps: 2, advancing: true });
    let answered = false;
    const unsubscribed = h.client.unsubscribeThread('t3').then(() => (answered = true));
    const req = JSON.parse(await h.conn.nextSent());
    await h.settle();
    let answeredBeforeClose = false;
    h.client.on((event) => {
      if (event.type === 'status' && event.status.state !== 'ready') answeredBeforeClose = answered;
    });
    h.conn.serverSend(snapshot('t0', 'e1', 0, 0));
    h.conn.serverSend({ id: req.id, result: {} });
    h.conn.serverClose(1006);
    await Promise.resolve();
    assert.equal(answered, false, 'the reply after the spent budget waits');
    assert.equal(h.client.status.state, 'ready', 'the close waits behind it');
    await h.settle();
    for (let turn = await h.release(); turn && h.client.status.state === 'ready'; turn = await h.release());
    await unsubscribed;
    assert.notEqual(h.client.status.state, 'ready', 'the close was handled');
    assert.ok(answeredBeforeClose, 'the waiting reply was handled before the close');
  }
);
