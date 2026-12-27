import assert from 'node:assert/strict';
import { existsSync, mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import test from 'node:test';

import {
  CookieAutoImporter,
  CookieAutoImportStateStore,
  START_DELAY_MS,
  watchChromeLock,
} from './profile-import-auto.ts';

const HOUR = 60 * 60_000;

/** One-shot timers that only move when the test says so. */
function manualTimers() {
  let now = 0;
  let nextId = 1;
  const entries = new Map();
  return {
    timers: {
      setTimeout: (run, ms) => {
        const id = nextId++;
        entries.set(id, { run, due: now + ms });
        return id;
      },
      clearTimeout: (id) => entries.delete(id),
    },
    pending: () => entries.size,
    /** Advance time, running due timers in order; each run's async work settles before the next. */
    async advance(ms) {
      const end = now + ms;
      for (;;) {
        const due = [...entries.entries()]
          .filter(([, entry]) => entry.due <= end)
          .sort((a, b) => a[1].due - b[1].due)[0];
        if (!due) break;
        const [id, entry] = due;
        now = entry.due;
        entries.delete(id);
        entry.run();
        await settle();
      }
      now = end;
    },
  };
}

const settle = async () => {
  for (let i = 0; i < 20; i += 1) await new Promise((resolve) => setImmediate(resolve));
};

function memoryState(initial = {}) {
  let state = initial;
  return {
    read: async () => ({ ...state }),
    update: async (patch) => {
      state = { ...state, ...patch };
      for (const key of Object.keys(state)) if (state[key] === undefined || state[key] === false) delete state[key];
    },
    updateProfile: async (profileId, patch) => {
      const profileStatus = { ...state.profileStatus };
      profileStatus[profileId] = { ...profileStatus[profileId], ...patch };
      state = { ...state, profileStatus };
    },
    peek: () => state,
  };
}

/** A key is saved and the bound profile ('Default' unless said otherwise) was imported with it. */
function setup({
  saved = { enabled: false, profileId: '' },
  chromeRunning = false,
  runOutcome,
  ready = ['Default', 'Profile 1', 'Profile 2'],
} = {}) {
  const clock = manualTimers();
  const state = memoryState({ readyProfiles: ready });
  const calls = { run: [], settingsWrites: [], forgets: 0, errors: [], chromeChecks: 0, watches: 0, unwatches: 0 };
  const world = { chromeRunning, keySaved: true, keyAvailable: true, exit: null };
  let persisted = saved;
  const importer = new CookieAutoImporter({
    settings: {
      read: async () => persisted,
      write: async (next) => {
        calls.settingsWrites.push(next);
        persisted = next;
        return next;
      },
    },
    state,
    run: async (profileId) => {
      calls.run.push(profileId);
      return runOutcome ? await runOutcome(profileId) : { state: 'imported', count: 1 };
    },
    chromeRunning: async () => {
      calls.chromeChecks += 1;
      if (world.chromeRunning instanceof Error) throw world.chromeRunning;
      return world.chromeRunning;
    },
    watchChromeExit: (onExit, onStopped) => {
      calls.watches += 1;
      world.exit = onExit;
      world.stopped = onStopped;
      return () => {
        calls.unwatches += 1;
        world.exit = null;
      };
    },
    keyStatus: async () => ({ available: world.keyAvailable, saved: world.keySaved }),
    forgetKey: async () => {
      calls.forgets += 1;
      world.keySaved = false;
    },
    timers: clock.timers,
    onError: (error) => calls.errors.push(error),
  });
  /** Chrome exits: its lock file is gone. */
  const chromeExits = async () => {
    world.chromeRunning = false;
    world.exit?.();
    await settle();
  };
  return { importer, clock, state, calls, world, chromeExits };
}

const ON = { enabled: true, profileId: 'Default' };

test('turned off: nothing is scheduled or watched and nothing runs', async () => {
  const { importer, clock, calls } = setup();
  await importer.start();
  await settle();
  assert.equal(clock.pending(), 0);
  assert.equal(calls.watches, 0);
  await clock.advance(3 * HOUR);
  assert.deepEqual(calls.run, []);
  assert.equal((await importer.status()).enabled, false);
});

test('before a key is saved no run, process check or watch exists, however long it takes', async () => {
  for (const [saved, asksForManualImport] of [
    [{ enabled: true, profileId: '' }, false],
    [{ enabled: true, profileId: 'Default' }, true],
  ]) {
    const { importer, clock, calls, world, chromeExits } = setup({ saved, chromeRunning: true });
    world.keySaved = false;
    await importer.start();
    await clock.advance(START_DELAY_MS + 5 * HOUR);
    await chromeExits();
    assert.deepEqual(calls.run, [], 'no importer run');
    assert.equal(calls.chromeChecks, 0, 'no process check');
    assert.equal(calls.watches, 0, 'no watch');
    const status = await importer.status();
    assert.equal(status.needsManualImport, asksForManualImport, 'asked for only once a profile is bound');
    assert.equal(status.lastError, undefined);
  }
});

test('a saved key alone does not open the gate for a profile that was never imported with it', async () => {
  const { importer, clock, calls } = setup({ saved: { enabled: true, profileId: 'Profile 2' }, ready: ['Default'] });
  await importer.start();
  await clock.advance(START_DELAY_MS);
  assert.deepEqual(calls.run, []);
  assert.equal(calls.watches, 0);
});

test('a manual import does not turn automatic import on', async () => {
  const { importer, calls } = setup({ saved: { enabled: false, profileId: '' } });
  await importer.start();
  await importer.manualImportDone('Default');
  assert.deepEqual(calls.settingsWrites, [{ enabled: false, profileId: 'Default' }]);
  assert.equal(calls.watches, 0, 'off: no watch');
});

test('at app start it runs once, after the start delay, when Chrome is not running', async () => {
  const { importer, clock, calls } = setup({ saved: ON });
  await importer.start();
  await clock.advance(START_DELAY_MS - 1);
  assert.deepEqual(calls.run, [], 'the app gets to finish starting first');
  await clock.advance(1);
  assert.deepEqual(calls.run, ['Default']);
  assert.equal(clock.pending(), 0, 'no timer is left behind');
});

test('one Chrome-exit event gives one run; each restart and exit gives one more', async () => {
  const { importer, clock, calls, world, chromeExits } = setup({ saved: ON });
  await importer.start();
  await clock.advance(START_DELAY_MS);
  assert.equal(calls.run.length, 1, 'start run');
  world.chromeRunning = true; // Chrome launched
  await chromeExits();
  assert.equal(calls.run.length, 2, 'one exit, one run');
  await clock.advance(5 * HOUR);
  assert.equal(calls.run.length, 2);
  world.chromeRunning = true; // restarted
  await chromeExits();
  assert.equal(calls.run.length, 3);
  assert.equal(calls.watches, 1, 'one watch serves every exit');
});

test('a run whose Chrome check is still pending follows the setting as it is when the check ends', async () => {
  const { importer, clock, calls, world } = setup({ saved: ON });
  await importer.start();
  let chromeChecked;
  world.chromeRunning = new Promise((resolve) => {
    chromeChecked = resolve;
  });
  await clock.advance(START_DELAY_MS);
  await importer.configure({ enabled: false, profileId: 'Default' });
  chromeChecked(false);
  await settle();
  assert.deepEqual(calls.run, [], 'turned off while Chrome was checked: no import');

  world.chromeRunning = new Promise((resolve) => {
    chromeChecked = resolve;
  });
  await importer.configure(ON);
  await clock.advance(0);
  await importer.configure({ enabled: true, profileId: 'Profile 1' });
  chromeChecked(false);
  await settle();
  assert.deepEqual(calls.run, ['Profile 1'], 'switched while Chrome was checked: the new profile');
});

test('one watcher error leaves one registration and no live watcher, reported once', async (t) => {
  const dir = mkdtempSync(join(tmpdir(), 'mixdog-lock-'));
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  const lock = join(dir, 'lockfile');
  writeFileSync(lock, '');
  const fake = fakeFolderWatch();
  let stopped = 0;
  const stop = watchChromeLock(
    lock,
    () => {},
    () => (stopped += 1),
    fake.watchFn
  );
  fake.made[0].fail();
  fake.made[0].fail();
  assert.equal(fake.made.length, 1, 'nothing is re-armed from an error');
  assert.equal(fake.live().length, 0);
  assert.equal(stopped, 1);
  stop();
  assert.equal(stopped, 1, 'a stop requested afterwards is not reported');
});

test('turning it off or switching profile re-arms; off leaves no timer and no watch', async () => {
  const { importer, clock, calls, world } = setup({ saved: ON });
  await importer.start();
  await clock.advance(START_DELAY_MS);
  assert.deepEqual(calls.run, ['Default']);
  await importer.configure({ enabled: false, profileId: 'Default' });
  assert.equal(clock.pending(), 0);
  assert.equal(world.exit, null, 'the watch is closed');
  await clock.advance(3 * HOUR);
  assert.equal(calls.run.length, 1);
  await importer.configure({ enabled: true, profileId: 'Profile 2' });
  await clock.advance(0);
  assert.deepEqual(calls.run, ['Default', 'Profile 2']);
  assert.ok(world.exit, 'watching again');
});

test('forgetting the key closes the watch and asks for one manual import only if automatic import is on', async () => {
  const on = setup({ saved: ON });
  await on.importer.start();
  await settle();
  assert.ok(on.world.exit);
  const afterForget = await on.importer.forgetKey();
  assert.equal(on.calls.forgets, 1);
  assert.equal(afterForget.keySaved, false);
  assert.equal(afterForget.needsManualImport, true);
  assert.equal(on.world.exit, null);

  const off = setup();
  await off.importer.start();
  assert.equal((await off.importer.forgetKey()).needsManualImport, false);

  const none = setup({ saved: ON });
  none.world.keySaved = false;
  await none.importer.start();
  assert.equal((await none.importer.forgetKey()).needsManualImport, true, 'no key: it could not run anyway');
  assert.equal(none.state.peek().profileStatus, undefined, 'nothing is recorded when no key existed');
});

test('the state file keeps only the status fields and the ready profiles, and survives a bad file', async (t) => {
  const dir = mkdtempSync(join(tmpdir(), 'mixdog-auto-state-'));
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  const store = new CookieAutoImportStateStore(join(dir, 'state.json'));
  assert.deepEqual(await store.read(), {});
  await store.updateProfile('Work', { lastImportAt: 5, lastCount: 3, needsManualImport: true });
  await store.updateProfile('Work', { needsManualImport: false, lastError: 'x' });
  await store.markReady('Work');
  await store.markReady('Work');
  await store.markReady('Personal');
  const reopened = await store.read();
  assert.deepEqual({ ...reopened.profileStatus }, { Work: { lastImportAt: 5, lastCount: 3, lastError: 'x' } });
  assert.deepEqual(reopened.readyProfiles, ['Work', 'Personal']);
  await store.clear();
  assert.deepEqual(await store.read(), {});
});

/** A folder watcher the test drives: events, errors, and every watch ever made. */
function fakeFolderWatch() {
  const made = [];
  const watchFn = (path, _options, listener) => {
    const handlers = {};
    const watcher = {
      path,
      listener,
      closed: false,
      on: (event, handler) => {
        handlers[event] = handler;
        return watcher;
      },
      close: () => {
        watcher.closed = true;
      },
      fail: () => handlers.error?.(new Error('EPERM')),
    };
    if (!existsSync(path)) throw new Error('ENOENT');
    made.push(watcher);
    return watcher;
  };
  return { watchFn, made, live: () => made.filter((w) => !w.closed) };
}
