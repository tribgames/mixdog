import assert from 'node:assert/strict';
import { test } from 'node:test';
import { ensureCore, watchCore } from '../src/launch/ensure-core.mjs';

const absent = () => Object.assign(new Error('absent'), { name: 'CoreDiscoveryError', code: 'absent' });

type Found = { state: string; rpcPort: number | null; pid: number; controlPort: number; token: string };
const serving = (pid = 100): Found => ({ state: 'serving', rpcPort: 4000, pid, controlPort: 4001, token: 't0k' });

test('a core that answers nothing for the freeze limit is killed, not before, and a replacement is started', async () => {
  let clock = 0;
  let alive = new Set([100]);
  const discovery: Found | null = serving();
  const killed: number[] = [];
  const killedAt: number[] = [];
  let watcher!: ReturnType<typeof watchCore>;
  const replaced = new Promise<void>((resolve) => {
    watcher = watchCore({
      readDiscovery: async () => discovery ?? Promise.reject(absent()),
      ownedPid: () => 100,
      ping: async () => ({ answered: false, stalledMs: 0 }),
      kill: (pid) => {
        killed.push(pid);
        killedAt.push(clock);
        alive.delete(pid);
      },
      onKilled: () => resolve(),
      sleep: async (ms) => {
        clock += ms;
      },
      now: () => clock,
      intervalMs: 5_000,
      runs: (pid) => alive.has(pid),
    });
  });
  await replaced;
  watcher.stop();
  await watcher.done;
  assert.deepEqual(killed, [100]);
  assert.ok(killedAt[0]! >= 120_000 && killedAt[0]! <= 125_000, `killed at the limit (${killedAt[0]} ms)`);

  // The dead pid names no core: the next attach-or-start launches a replacement.
  let launches = 0;
  const served = await ensureCore({
    readDiscovery: async () => (launches ? { state: 'serving', rpcPort: 5000, pid: 200 } : discovery!),
    launch: async () => {
      launches += 1;
      alive = new Set([200]);
    },
    sleep: async (ms) => {
      clock += ms;
    },
    now: () => clock,
    readyTimeoutMs: 60_000,
    runs: (pid) => alive.has(pid),
  });
  assert.equal(launches, 1);
  assert.equal(served.pid, 200);
});

/** A watch over a silent core with `onEnding`; resolves with what was killed and what the callback saw. */
async function endSilentCore(onEnding: (ending: any) => unknown) {
  let clock = 0;
  const killed: number[] = [];
  const watcher: ReturnType<typeof watchCore> = watchCore({
    readDiscovery: async () => serving(),
    ownedPid: () => 100,
    ping: async () => ({ answered: false, stalledMs: 0 }),
    kill: (pid) => void killed.push(pid),
    onEnding,
    onKilled: () => watcher.stop(),
    sleep: async (ms) => {
      clock += ms;
    },
    now: () => clock,
    intervalMs: 5_000,
    runs: () => true,
  });
  await watcher.done;
  return killed;
}

test('a report that throws, rejects or never returns does not stop or delay the kill', async () => {
  assert.deepEqual(
    await endSilentCore(() => {
      throw new Error('diagnostic sink failed');
    }),
    [100],
    'a throwing report'
  );
  assert.deepEqual(
    await endSilentCore(() => Promise.reject(new Error('diagnostic sink failed'))),
    [100],
    'a rejecting report'
  );
  assert.deepEqual(await endSilentCore(() => new Promise(() => {})), [100], 'a report that never settles');
});

test('a runtime that reports a stall of the limit is ended at once, one reporting less is not', async () => {
  let clock = 0;
  const killed: number[] = [];
  const stalledMs = [60_000, 119_999, 120_000];
  let step = 0;
  const watcher = watchCore({
    readDiscovery: async () => serving(),
    ownedPid: () => 100,
    ping: async () => ({ answered: true, stalledMs: stalledMs[step++] ?? 0 }),
    kill: (pid) => void killed.push(pid),
    onKilled: () => watcher.stop(),
    sleep: async (ms) => {
      clock += ms;
    },
    now: () => clock,
    runs: () => true,
  });
  await watcher.done;
  assert.equal(step, 3);
  assert.deepEqual(killed, [100]);
});

test('a core that answers again is not killed', async () => {
  let clock = 0;
  const killed: number[] = [];
  let step = 0;
  // Unanswered for 100 s, answered, unanswered for 100 s again: never 120 s in a row.
  const answers = [...Array(20).fill(false), true, ...Array(20).fill(false), true];
  const watcher = watchCore({
    readDiscovery: async () => serving(),
    ownedPid: () => 100,
    ping: async () => {
      const answered = answers[step++] ?? true;
      if (step >= answers.length) watcher.stop();
      return { answered, stalledMs: 0 };
    },
    kill: (pid) => void killed.push(pid),
    sleep: async (ms) => {
      clock += ms;
    },
    now: () => clock,
    runs: () => true,
  });
  await watcher.done;
  assert.deepEqual(killed, []);
});

test('a system sleep does not count toward the freeze limit', async () => {
  let clock = 0;
  let step = 0;
  const killedLater: number[] = [];
  // 100 s unanswered, a system sleep of an hour, 100 s unanswered: the sleep starts the count again.
  const looks = 41;
  const slept = watchCore({
    readDiscovery: async () => serving(),
    ownedPid: () => 100,
    ping: async () => {
      if (++step >= looks) slept.stop();
      return { answered: false, stalledMs: 0 };
    },
    kill: (pid) => void killedLater.push(pid),
    sleep: async (ms) => {
      clock += step === 20 ? 3_600_000 : ms;
    },
    now: () => clock,
    runs: () => true,
  });
  await slept.done;
  assert.deepEqual(killedLater, []);
});

test('a core this launcher did not start is never touched', async () => {
  const killedOther: number[] = [];
  let asked = 0;
  let rounds = 0;
  const other = watchCore({
    readDiscovery: async () => serving(),
    ownedPid: () => 999,
    ping: async () => {
      asked++;
      return { answered: false, stalledMs: 0 };
    },
    kill: (pid) => void killedOther.push(pid),
    sleep: async () => void (++rounds >= 5 && other.stop()),
    unansweredLimitMs: 0,
    runs: () => true,
  });
  await other.done;
  assert.equal(asked, 0);
  assert.deepEqual(killedOther, []);
});

test('a core that says it is starting and answers its control listener is waited for past the ready time', async () => {
  let clock = 0;
  const booting = { state: 'booting', rpcPort: null, pid: 4321, controlPort: 7, token: 't' };
  const run = (stalledMs: number, servesAt: number) =>
    ensureCore({
      readDiscovery: async () => (clock >= servesAt ? { ...booting, state: 'serving', rpcPort: 9 } : booting),
      launch: async () => ({}),
      sleep: async (ms) => {
        clock += ms;
      },
      now: () => clock,
      readyTimeoutMs: 1_000,
      runs: () => true,
      ping: async () => ({ answered: true, stalledMs }),
    });
  // Three ready times of index building, then it serves.
  assert.equal((await run(0, 3_500)).state, 'serving');
  // A runtime that reports a stall is not at work: the wait ends at the ready time.
  clock = 0;
  await assert.rejects(run(40_000, 3_500), /core is not ready: the core is booting/);
  assert.ok(clock < 1_200);
});

test('a core that answers but reports no progress for many ready times fails with an error, one whose counts move is waited for', async () => {
  let clock = 0;
  const base = { state: 'migrating', rpcPort: null, pid: 4321, controlPort: 7, token: 't' };
  const run = (discovery: () => object) =>
    ensureCore({
      readDiscovery: async () => discovery() as never,
      launch: async () => ({}),
      sleep: async (ms) => {
        clock += ms;
      },
      now: () => clock,
      readyTimeoutMs: 1_000,
      runs: () => true,
      ping: async () => ({ answered: true, stalledMs: 0 }),
    });
  await assert.rejects(
    run(() => base),
    /no progress/
  );
  clock = 0;
  const moving = () =>
    clock >= 20_000
      ? { ...base, state: 'serving', rpcPort: 9 }
      : { ...base, rebuild: { done: Math.floor(clock / 1_000), total: 30 } };
  assert.equal((await run(moving)).state, 'serving');
});
