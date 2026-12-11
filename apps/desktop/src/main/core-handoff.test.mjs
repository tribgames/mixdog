import assert from 'node:assert/strict';
import { EventEmitter } from 'node:events';
import { mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import test from 'node:test';

import { adoptedCore, adoptServingCore, handOffCore } from './core-handoff.ts';
import { coreExit, forceEndCore, requestCoreStop } from './protocol/local-core.ts';

function runtimeRoot(t) {
  const root = mkdtempSync(join(tmpdir(), 'mixdog-core-handoff-'));
  t.after(() => rmSync(root, { recursive: true, force: true }));
  return root;
}

function publish(root, { pid, instanceId, processStartTime = 't0' }) {
  writeFileSync(
    join(root, 'daemon.json'),
    JSON.stringify({ pid, core: { state: 'serving', instanceId, processStartTime } })
  );
}

/** A core's control path that hands each handoff to one adopter only, as the core does. */
function coreControl() {
  const calls = [];
  let handedOff = false;
  return {
    calls,
    async handOff(instanceId) {
      calls.push(['handOff', instanceId]);
      handedOff = true;
    },
    async adopt(instanceId) {
      calls.push(['adopt', instanceId]);
      const taken = handedOff;
      handedOff = false;
      return taken;
    },
  };
}

test('a quit hands off only the core the discovery file names, by its instance', async (t) => {
  const root = runtimeRoot(t);
  publish(root, { pid: 43, instanceId: 'other' });
  const control = coreControl();
  assert.equal(await handOffCore(root, 42, control), false);
  assert.equal(await handOffCore(root, undefined, control), false);
  assert.deepEqual(control.calls, [], 'another core is not asked');
  publish(root, { pid: 42, instanceId: 'core-a' });
  assert.equal(await handOffCore(root, 42, control), true);
  assert.deepEqual(control.calls, [['handOff', 'core-a']]);
});

test('of two apps finding one handed-off core, the one the core refuses is an ordinary client of it', async (t) => {
  const root = runtimeRoot(t);
  publish(root, { pid: 42, instanceId: 'core-a', processStartTime: 't0' });
  const control = coreControl();
  await handOffCore(root, 42, control);
  const waits = [];
  const waitExit = (core) => {
    waits.push(core);
    return new Promise(() => {});
  };
  const first = await adoptServingCore(root, 42, control, waitExit);
  const second = await adoptServingCore(root, 42, control, waitExit);
  assert.equal(first?.pid, 42);
  assert.equal(second, null);
  assert.deepEqual(
    waits.map((core) => [core.pid, core.processStartTime]),
    [[42, 't0']],
    'only the owner waits on the core'
  );
  assert.equal(await adoptServingCore(root, 43, control, waitExit), null, 'a core it did not find is not taken');
});

test('an adopted core is stopped at the quit like a started one and its end is reported by the OS wait', async (t) => {
  const root = runtimeRoot(t);
  publish(root, { pid: 42, instanceId: 'core-a' });
  let ended;
  const core = adoptedCore(42, () => new Promise((done) => (ended = done)));
  assert.equal(await coreExit(core, 20), false, 'still running');
  const runs = [];
  const asked = await requestCoreStop({
    child: core,
    bin: 'mixdogd',
    runtimeRoot: root,
    timeoutMs: 1_000,
    spawnImpl: (bin, args) => {
      runs.push([bin, ...args].join(' '));
      const ctl = new EventEmitter();
      setImmediate(() => ctl.emit('exit', 0));
      return ctl;
    },
  });
  assert.equal(asked.request, 'sent');
  assert.deepEqual(runs, ['mixdogd ctl stop --force --reason userStop --json']);
  const exit = coreExit(core, 5_000);
  ended();
  assert.equal(await exit, true);
  assert.equal(core.exitCode, 0);
});

test('a core whose OS wait failed is never killed by pid: the pid may be another process by then', async () => {
  const core = adoptedCore(
    4242,
    () => Promise.reject(new Error('wait-exit failed')),
    () => undefined
  );
  await new Promise((done) => setImmediate(done));
  const spawned = [];
  const sent = await forceEndCore(core, {
    platform: 'win32',
    spawnImpl: (bin, args) => {
      spawned.push([bin, ...args].join(' '));
      const kill = new EventEmitter();
      setImmediate(() => kill.emit('exit', 0));
      return kill;
    },
  });
  assert.equal(sent, false);
  assert.deepEqual(spawned, [], 'no taskkill /PID for an unproven pid');
});
