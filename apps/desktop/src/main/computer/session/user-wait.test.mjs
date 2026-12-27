import assert from 'node:assert/strict';
import test from 'node:test';
import { ComputerUseCoordinator } from './coordinator.ts';
import { createComputerUserWait } from './user-wait.ts';

function fixture(t, reason = 'input_recovery_unconfirmed') {
  t.mock.timers.enable({ apis: ['setTimeout', 'Date'], now: 0 });
  const coordinator = new ComputerUseCoordinator();
  let sequence = 0,
    held = false,
    ready = true,
    locked = false,
    lastInput = 0,
    reads = 0,
    resumes = 0,
    yieldResumes = 0;
  let beforeResume;
  const manager = createComputerUserWait({
    coordinator,
    now: () => Date.now(),
    enabled: () => true,
    observe: async () => {
      reads++;
      return {
        ready: ready && !locked,
        monitor: 'one',
        sequence,
        held,
        idleMs: Date.now() - lastInput,
        desktopLocked: locked,
      };
    },
    resume: async (generation, signal, recheck) => {
      beforeResume?.();
      if (!(await recheck()) || signal.aborted) throw new Error('computer_resume_stale');
      resumes++;
      coordinator.resumeAfterUserTakeover(generation);
    },
    resumeYielded: async (signal, recheck) => {
      beforeResume?.();
      if (!(await recheck()) || signal.aborted) throw new Error('computer_resume_stale');
      yieldResumes++;
      coordinator.resumeYielded(coordinator.snapshot().yieldedSessionIds);
    },
  });
  coordinator.beginCommand({ sessionId: 'a', action: 'type', mode: 'foreground' });
  if (reason === 'yield') {
    coordinator.beginCommand({ sessionId: 'other', action: 'type', mode: 'foreground' });
    coordinator.yieldSession('a');
  } else coordinator.pauseForUser(reason);
  t.after(() => {
    manager.dispose();
    coordinator.reset();
  });
  return {
    coordinator,
    manager,
    input() {
      sequence++;
      lastInput = Date.now();
    },
    hold(value) {
      held = value;
    },
    fail() {
      ready = false;
    },
    recover() {
      ready = true;
    },
    lock(value) {
      locked = value;
    },
    beforeResume(callback) {
      beforeResume = callback;
    },
    counts: () => ({ reads, resumes }),
    yieldResumes: () => yieldResumes,
    async tick(ms = 500) {
      t.mock.timers.tick(ms);
      for (let i = 0; i < 12; i++) await Promise.resolve();
    },
    async advance(ms) {
      for (let i = 0; i < ms / 500; i++) await this.tick();
    },
  };
}

for (const reason of ['user_stop', 'user_pause', 'user_takeover', 'screen_locked']) {
  test(`${reason} cannot auto-resume from elapsed time`, async (t) => {
    const f = fixture(t, reason);
    assert.equal(
      await (async () => {
        const p = f.manager.wait('a', 1000);
        await f.advance(1500);
        return p;
      })(),
      reason === 'user_stop' ? 'cancelled' : 'timeout'
    );
    await f.advance(10000);
    assert.deepEqual(f.counts(), { reads: 0, resumes: 0 });
    assert.equal(f.coordinator.snapshot().userControlActive, true);
  });
}

test('an unverified recovery whose cleanup failed waits for the user', async (t) => {
  const f = fixture(t, 'input_recovery_unconfirmed');
  f.coordinator.beginCleanup('a')(false);
  await f.advance(10000);
  assert.deepEqual(f.counts(), { reads: 0, resumes: 0 });
  assert.equal(f.coordinator.snapshot().userControlActive, true);
});

for (const reason of ['input_observation_unavailable', 'input_cleanup_unconfirmed']) {
  test(`${reason} with a confirmed cleanup resumes once input has been quiet for five seconds`, async (t) => {
    const f = fixture(t, reason);
    const pending = f.manager.wait('a');
    await f.advance(4500);
    assert.equal(f.coordinator.snapshot().userControlActive, true);
    await f.advance(1500);
    assert.equal(await pending, 'resumed');
    assert.equal(f.counts().resumes, 1);
  });
}

test('manual mode, cancellation and duplicate wait budgets are explicit', async (t) => {
  const f = fixture(t);
  f.manager.configure(0);
  const abort = new AbortController();
  const pending = f.manager.wait('a', 10000, abort.signal);
  await assert.rejects(f.manager.wait('a'), /capacity_exhausted/);
  await f.advance(6000);
  assert.equal(f.counts().resumes, 0);
  abort.abort();
  assert.equal(await pending, 'cancelled');
  assert.throws(() => f.manager.configure(-1), /idle_seconds_invalid/);
  const next = f.manager.wait('a');
  f.coordinator.resumeAfterUserTakeover(f.coordinator.snapshot().takeoverGeneration);
  assert.equal(await next, 'resumed');
});
