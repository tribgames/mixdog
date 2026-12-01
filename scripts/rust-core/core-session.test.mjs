import assert from 'node:assert/strict';
import { mkdtempSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { test } from 'node:test';
import { spawn } from 'node:child_process';
import { stageExecutable, startCore, watchChild, within } from './lib/core-session.mjs';
import { assertNothingInside, assertTreeGone, pidsOfExecutable, startTimeOf } from './lib/process-probe.mjs';

test('within fails with what did not finish, and passes a value that did', async () => {
  assert.equal(await within(Promise.resolve(7), 1000, 'x'), 7);
  await assert.rejects(within(new Promise(() => {}), 20, 'the thing'), /the thing did not finish within 20 ms/);
});

test('watchChild keeps the last 40 output lines per stream label and rejects with them when the child exits', async () => {
  const script = "for (let i = 1; i <= 45; i++) console.log('line ' + i); console.error('oops'); process.exit(3)";
  const child = spawn(process.execPath, ['-e', script], { stdio: ['ignore', 'pipe', 'pipe'] });
  const tail = [];
  const { exited, failIfExited } = watchChild(child, tail);
  assert.deepEqual(await exited, { code: 3, signal: null });
  await assert.rejects(failIfExited, /the core exited \(code=3 signal=null\) before it was ready:\n\[stdout\] line/);
  assert.equal(tail.length, 40);
  assert.ok(tail.includes('[stderr] oops'));
  assert.ok(!tail.includes('[stdout] line 1'));
});

// Needs a built mixdogd (MIXDOGD_BIN), which the rust-core job has after its build step. Without it the tests FAIL: a skip
// would read as a pass in the lane. MIXDOG_TESTS_WITHOUT_CORE=1 is the explicit local opt-out; no lane sets it.
const bin = process.env.MIXDOGD_BIN;
const optOut = process.env.MIXDOG_TESTS_WITHOUT_CORE === '1' && 'MIXDOG_TESTS_WITHOUT_CORE=1: no mixdogd built';
const needBin = () =>
  assert.ok(
    bin,
    'MIXDOGD_BIN is not set: the lane that runs this file (release-gate.yml, rust-core job) builds mixdogd and sets it'
  );

// Starts a core, runs `body(core, members)` with the core's processes recorded as first seen, and on every path (a failed
// query or assertion included) stops the core, then fails if anything is still running inside the run's own profile
// directory (the core's Postgres escapes the helper's group; the core's own shutdown ends it), then removes the profile.
async function withCore(body) {
  needBin();
  const root = mkdtempSync(join(tmpdir(), 'mixdog-core-session-test-'));
  const core = await startCore({ bin, root, config: {}, readyTimeoutMs: 60_000 });
  let members = [];
  try {
    members = await Promise.all(
      (await pidsOfExecutable(core.exe)).map(async (pid) => ({ pid, start: await startTimeOf(pid) }))
    );
    assert.ok(members.length > 0, 'the running core is found by its staged executable');
    await body(core, members);
  } finally {
    if (core.alive()) {
      try {
        await core.stop();
      } catch (error) {
        console.error(`stop of the core in ${root}: ${error.message.split('\n')[0]}`);
      }
    }
    try {
      await assertNothingInside(root);
    } finally {
      // A killed core's executable can stay locked for a moment on Windows; the directory is scratch.
      try {
        rmSync(root, { recursive: true, force: true });
      } catch (error) {
        console.error(`cleanup of ${root}: ${error.message}`);
      }
    }
  }
}

test('a stop that misses its deadline ends the child it started and throws the failure', { skip: optOut }, () =>
  withCore(async (core, members) => {
    // 1 ms cannot cover the stop request and the exit: the failure path must kill the child and say so.
    await assert.rejects(core.stop({ timeoutMs: 1 }), /stopping the core failed/);
    await assertTreeGone(members);
  })
);

// A new copy per core is a new first launch (on Apple silicon Rosetta translates each new x86_64 copy whole).
test('a core started from a staged copy runs that copy, not a new one', { skip: optOut }, async () => {
  needBin();
  const staging = mkdtempSync(join(tmpdir(), 'mixdog-core-session-staged-'));
  const root = mkdtempSync(join(tmpdir(), 'mixdog-core-session-test-'));
  try {
    const exe = stageExecutable(staging, bin);
    const core = await startCore({ staged: exe, root, config: {}, readyTimeoutMs: 60_000 });
    try {
      assert.equal(core.exe, exe);
      assert.ok((await pidsOfExecutable(exe)).length > 0, 'the running core is found by the staged copy');
    } finally {
      await core.stop();
    }
  } finally {
    for (const dir of [root, staging]) {
      try {
        rmSync(dir, { recursive: true, force: true });
      } catch (error) {
        console.error(`cleanup of ${dir}: ${error.message}`);
      }
    }
  }
});

test('a clean stop answers the exit of the core', { skip: optOut }, () =>
  withCore(async (core, members) => {
    const exit = await core.stop();
    assert.ok('code' in exit && 'signal' in exit);
    await assertTreeGone(members);
  })
);
