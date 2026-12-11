import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { EventEmitter } from 'node:events';
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import test from 'node:test';

import { beginDaemonSpawnCapture } from '../../../../../packages/protocol-client/src/launch/crash-capture/spawn-capture.mjs';
import { launchCore } from '../../../../../packages/protocol-client/src/launch/ensure-core.mjs';
import { ensureCore } from '../../../../../packages/protocol-client/src/launch/ensure-core.mjs';
import {
  coreBinaryPath,
  coreEnvironment,
  coreExit,
  coreLaunchPath,
  forceEndCore,
  requestCoreStop,
  DESKTOP_CORE_READY_TIMEOUT_MS,
  packagedMixdogRoot,
  readCoreState,
  resolveCoreBlock,
  resolveLocalCore,
} from './local-core.ts';
import { BootReports } from '../core-port/boot-progress.ts';
import { createDesktopQuitSequence } from '../quit-sequence.ts';
import { createCoreLaunchLock } from '../updater-core.ts';

test('a packaged app tells the core where its unpacked resources and its profile are; a development run leaves the environment alone', () => {
  const base = { PATH: 'p' };
  const resources = join('r', 'resources');
  const userData = join('r', 'profile');
  assert.deepEqual(coreEnvironment(true, resources, userData, base), {
    PATH: 'p',
    MIXDOG_ROOT: join(resources, 'runtime.asar.unpacked', 'node_modules', 'mixdog', 'src'),
    MIXDOG_DESKTOP_USER_DATA: userData,
  });
  assert.equal(packagedMixdogRoot(resources), coreEnvironment(true, resources, userData, {}).MIXDOG_ROOT);
  assert.equal(coreEnvironment(false, resources, userData, base), base);
});

test('the packaged core binary sits beside the resources', () => {
  assert.equal(coreBinaryPath(true, 'res', 'win32'), join('res', 'core', 'mixdogd.exe'));
  assert.equal(coreBinaryPath(true, 'res', 'linux'), join('res', 'core', 'mixdogd'));
});

test('on Windows the core is started under the name of the app through a hard link the app keeps current', () => {
  const bin = join('res', 'core', 'mixdogd.exe');
  const named = join('res', 'core', 'Mixdog.exe');
  const world = (files) => {
    const calls = [];
    return {
      calls,
      fs: {
        identity: (path) => files[path] ?? null,
        link: (existing, path) => {
          calls.push(`link ${path}`);
          if (files.refuseLink) throw new Error('EPERM');
          files[path] = files[existing];
        },
        remove: (path) => {
          calls.push(`remove ${path}`);
          delete files[path];
        },
      },
    };
  };
  // No link yet: it is made.
  let w = world({ [bin]: 'a' });
  assert.equal(coreLaunchPath(true, 'res', 'win32', w.fs), named);
  assert.deepEqual(w.calls, [`remove ${named}`, `link ${named}`]);
  // The link is the core: nothing is touched.
  w = world({ [bin]: 'a', [named]: 'a' });
  assert.equal(coreLaunchPath(true, 'res', 'win32', w.fs), named);
  assert.deepEqual(w.calls, []);
  // The core was replaced: the name moves to the new file.
  w = world({ [bin]: 'b', [named]: 'a' });
  assert.equal(coreLaunchPath(true, 'res', 'win32', w.fs), named);
  assert.deepEqual(w.calls, [`remove ${named}`, `link ${named}`]);
  // A link that cannot be made, or no core: the plain binary.
  w = world({ [bin]: 'a', refuseLink: true });
  assert.equal(coreLaunchPath(true, 'res', 'win32', w.fs), bin);
  assert.equal(coreLaunchPath(true, 'res', 'win32', world({}).fs), bin);
  // Elsewhere there is no second name.
  assert.equal(coreLaunchPath(true, 'res', 'linux', world({}).fs), join('res', 'core', 'mixdogd'));
  assert.equal(coreLaunchPath(false, 'res', 'win32', world({}).fs), process.env.MIXDOGD_BIN || 'mixdogd');
});

test('a quit waits for the core this app started, and no longer than it is given', async () => {
  // None started, or one that has ended: nothing to wait for.
  assert.equal(await coreExit(null, 10), true);
  assert.equal(await coreExit({ exitCode: 0, signalCode: null, once() {} }, 10), true);
  // A running core is waited for until it ends.
  const running = Object.assign(new EventEmitter(), { exitCode: null, signalCode: null });
  const ended = coreExit(running, 5_000);
  running.emit('exit');
  assert.equal(await ended, true);
  // One that does not end is given up on at the limit.
  const stuck = Object.assign(new EventEmitter(), { exitCode: null, signalCode: null });
  assert.equal(await coreExit(stuck, 20), false);
});

test('a quit asks only the core this app started to stop, and does not wait past its limit', async () => {
  const ours = { pid: 7, exitCode: null, signalCode: null, once() {} };
  const runs = [];
  const ctl = (code) => (bin, args, options) => {
    runs.push({ bin, args, env: options.env });
    const child = new EventEmitter();
    if (code !== undefined) setImmediate(() => child.emit('exit', code));
    return child;
  };
  const named = (pid) => async () => ({ pid });
  const ask = (overrides) =>
    requestCoreStop({
      child: ours,
      bin: 'mixdogd',
      runtimeRoot: 'rt',
      env: { A: '1' },
      timeoutMs: 50,
      spawnImpl: ctl(0),
      readDiscovery: named(7),
      ...overrides,
    });
  const kind = async (overrides) => (await ask(overrides)).request;
  // A quit's stop is forced: the app has detached, so nothing could confirm an abort, and a stop that waits for idle never ends a busy core.
  assert.equal(await kind(), 'sent');
  assert.deepEqual(runs.pop(), {
    bin: 'mixdogd',
    args: ['ctl', 'stop', '--force', '--reason', 'userStop', '--json'],
    env: { A: '1', MIXDOG_RUNTIME_ROOT: 'rt' },
  });
  // The discovery file names another core: it is not ours to stop.
  assert.equal(await kind({ readDiscovery: named(8) }), 'not-ours');
  assert.equal(
    (
      await ask({
        readDiscovery: async () => {
          throw new Error('absent');
        },
      })
    ).request,
    'refused'
  );
  // No core started, or one that has ended.
  assert.equal(await kind({ child: null }), 'none');
  assert.equal(await kind({ child: { ...ours, exitCode: 0 } }), 'none');
  assert.equal(runs.length, 0);
  // A refused request says why, and one that does not answer within the limit is told apart.
  const refused = await ask({ spawnImpl: ctl(1) });
  assert.equal(refused.request, 'refused');
  assert.match(refused.error, /exited 1/);
  assert.equal(await kind({ spawnImpl: ctl(undefined) }), 'unanswered');
});

test('the app is told the core process it starts', async () => {
  const child = Object.assign(new EventEmitter(), { pid: 1, unref() {} });
  const told = [];
  const resolve = resolveLocalCore({
    runtimeRoot: 'unused',
    bin: 'mixdogd',
    environmentReady: async () => {},
    onLaunched: (started) => told.push(started),
    spawnImpl: (_bin, args, options) => {
      // On Windows an attached child joins the job that ends it with the app at once: a planned relaunch could not
      // leave it running for the next app (core-handoff.ts). Started outside it, the core ends with this process by
      // its own watch.
      const outsideTheJob = process.platform === 'win32';
      assert.equal(options.detached, outsideTheJob);
      assert.deepEqual(args, outsideTheJob ? ['serve', '--owner-stdin'] : ['serve']);
      // The core tells its owner by the stdin pipe this process holds.
      assert.equal(options.stdio[0], outsideTheJob ? 'pipe' : 'ignore');
      return child;
    },
    // The routine starts a core and is done: discovery is not what this test reads.
    ensure: async ({ launch }) => {
      queueMicrotask(() => child.emit('spawn'));
      await launch({ log() {} });
      throw new Error('stop here');
    },
  });
  await assert.rejects(resolve(), /stop here/);
  assert.deepEqual(told, [child]);
});

test('the core is started on the runtime root the app selected', async () => {
  const child = Object.assign(new EventEmitter(), { pid: 1, unref() {} });
  let spawnedEnv;
  const resolve = resolveLocalCore({
    runtimeRoot: join('tmp', 'mixdog'),
    bin: 'mixdogd',
    env: () => ({ PATH: 'p' }),
    environmentReady: async () => {},
    spawnImpl: (_bin, _args, options) => {
      spawnedEnv = options.env;
      return child;
    },
    ensure: async ({ launch }) => {
      queueMicrotask(() => child.emit('spawn'));
      await launch({ log() {} });
      throw new Error('stop here');
    },
  });
  await assert.rejects(resolve(), /stop here/);
  assert.deepEqual(spawnedEnv, { PATH: 'p', MIXDOG_RUNTIME_ROOT: join('tmp', 'mixdog') });
});

test('launching the core spawns it detached with the given environment', async (context) => {
  const dataDir = mkdtempSync(join(tmpdir(), 'local-core-'));
  context.after(() => rmSync(dataDir, { recursive: true, force: true }));
  const spawned = [];
  const spawnImpl = (bin, args, options) => {
    spawned.push({ bin, args, options });
    return {
      once(event, listener) {
        if (event === 'spawn') queueMicrotask(listener);
      },
      unref() {},
    };
  };
  const env = { MIXDOG_ROOT: 'x' };
  await launchCore({
    bin: 'mixdogd',
    env,
    spawnImpl,
    beginCapture: (options) => beginDaemonSpawnCapture({ ...options, dataDir, prune: false }),
  });
  assert.equal(spawned.length, 1);
  assert.deepEqual(spawned[0].args, ['serve']);
  assert.equal(spawned[0].options.env, env);
  assert.equal(spawned[0].options.detached, true);
});
test('a launcher that owns its core starts it as an ordinary child', async (context) => {
  const dataDir = mkdtempSync(join(tmpdir(), 'local-core-'));
  context.after(() => rmSync(dataDir, { recursive: true, force: true }));
  const spawned = [];
  const spawnImpl = (_bin, _args, options) => {
    spawned.push(options);
    return {
      once(event, listener) {
        if (event === 'spawn') queueMicrotask(listener);
      },
      unref() {},
    };
  };
  await launchCore({
    bin: 'mixdogd',
    detached: false,
    spawnImpl,
    beginCapture: (options) => beginDaemonSpawnCapture({ ...options, dataDir, prune: false }),
  });
  assert.equal(spawned[0].detached, false);
});
test('the launched core writes fd 2 into its boot capture, which records its ready and its exit', async (context) => {
  const dataDir = mkdtempSync(join(tmpdir(), 'local-core-'));
  context.after(() => rmSync(dataDir, { recursive: true, force: true }));
  const spawned = [];
  const child = Object.assign(new EventEmitter(), { pid: 5150, unref: () => {} });
  const capture = await launchCore({
    bin: 'mixdogd',
    spawnImpl: (bin, args, options) => {
      spawned.push({ bin, args, options });
      setImmediate(() => child.emit('spawn'));
      return child;
    },
    beginCapture: (options) => beginDaemonSpawnCapture({ ...options, dataDir, prune: false }),
  });
  assert.deepEqual(
    spawned.map(({ bin, args }) => [bin, ...args]),
    [['mixdogd', 'serve']]
  );
  assert.equal(spawned[0].options.detached, true);
  assert.equal(typeof spawned[0].options.stdio[2], 'number', 'fd 2 is the capture file');
  assert.ok(capture.capturePath.startsWith(join(dataDir, 'daemon-crash')));
  capture.noteReady();
  writeFileSync(capture.capturePath, 'thread main panicked: the core lost its store\n');
  child.emit('exit', 101, null);
  const record = JSON.parse(readFileSync(capture.recordPath, 'utf8'));
  assert.equal(record.launcher, 'core');
  assert.equal(record.pid, 5150);
  assert.equal(record.ready, true);
  assert.equal(record.exitCode, 101);
  assert.equal(record.exitReason, 'exited with code 101');
  assert.ok(record.stderrBytes > 0);
});
test('the desktop waits for a core that takes 20 s to serve, as a large profile makes it (the library default gives up at 15 s)', async () => {
  const serving = { state: 'serving', rpcPort: 4242, blocked: null };
  const run = async (readyTimeoutMs) => {
    let clock = 0;
    return ensureCore({
      readDiscovery: async () => {
        if (clock < 20_000) {
          if (clock === 0) throw Object.assign(new Error('absent'), { name: 'CoreDiscoveryError', code: 'absent' });
          return { state: 'booting', rpcPort: null, blocked: null };
        }
        return serving;
      },
      launch: async () => {},
      sleep: async (ms) => {
        clock += ms;
      },
      now: () => clock,
      readyTimeoutMs,
    });
  };
  await assert.rejects(run(undefined), /core is not ready/);
  assert.deepEqual(await run(DESKTOP_CORE_READY_TIMEOUT_MS), serving);

  let asked;
  const endpoint = resolveLocalCore({
    runtimeRoot: 'unused',
    bin: 'mixdogd',
    environmentReady: async () => {},
    ensure: async (options) => {
      asked = options;
    },
  });
  await endpoint().catch(() => {});
  assert.equal(asked.readyTimeoutMs, DESKTOP_CORE_READY_TIMEOUT_MS);
});

test('a discovery file left by a process that no longer runs names no core: one is started, whatever the file says', async () => {
  const leftBehind = [
    { state: 'unknown', rpcPort: null, blocked: null, pid: 4242 },
    { state: 'serving', rpcPort: 5151, blocked: null, pid: 4242 },
    { state: 'booting', rpcPort: null, blocked: null, pid: 4242 },
  ];
  const started = { state: 'serving', rpcPort: 6060, blocked: null, pid: 99 };
  for (const stale of leftBehind) {
    let clock = 0;
    let launches = 0;
    const served = await ensureCore({
      // The started core replaces the file once it is up.
      readDiscovery: async () => (launches && clock >= 300 ? started : stale),
      launch: async () => {
        launches += 1;
      },
      sleep: async (ms) => {
        clock += ms;
      },
      now: () => clock,
      readyTimeoutMs: DESKTOP_CORE_READY_TIMEOUT_MS,
      runs: (pid) => pid === 99,
    });
    assert.deepEqual(served, started, `left behind as ${stale.state}`);
    assert.equal(launches, 1, `left behind as ${stale.state}`);
  }
  // An unrecognized live discovery is not enough evidence to start a contender.
  let clock = 0;
  let launches = 0;
  await assert.rejects(
    ensureCore({
      readDiscovery: async () => leftBehind[0],
      launch: async () => {
        launches += 1;
      },
      sleep: async (ms) => {
        clock += ms;
      },
      now: () => clock,
      readyTimeoutMs: 1_000,
      runs: () => true,
    }),
    /core is not ready: the core is unknown/
  );
  assert.equal(launches, 0);
});

test('a serving discovery whose pid now belongs to another process names no core: one is started', async () => {
  const stale = { state: 'serving', rpcPort: 5151, blocked: null, pid: 3184, controlPort: 5152, token: 'old' };
  const started = { state: 'serving', rpcPort: 6060, blocked: null, pid: 99, controlPort: 6061, token: 'new' };
  let clock = 0;
  let launches = 0;
  const served = await ensureCore({
    readDiscovery: async () => (launches && clock >= 300 ? started : stale),
    launch: async () => {
      launches += 1;
    },
    sleep: async (ms) => {
      clock += ms;
    },
    now: () => clock,
    readyTimeoutMs: DESKTOP_CORE_READY_TIMEOUT_MS,
    // Both pids run: 3184 is some other program's by now.
    runs: () => true,
    ping: async (discovery) => ({
      answered: discovery.controlPort === 6061,
      stalledMs: 0,
      refused: discovery.controlPort !== 6061,
    }),
  });
  assert.deepEqual(served, started);
  assert.equal(launches, 1);

  // A live core too busy to answer is still the core: it is attached to, not started against.
  launches = 0;
  const busy = await ensureCore({
    readDiscovery: async () => stale,
    launch: async () => {
      launches += 1;
    },
    sleep: async () => {},
    readyTimeoutMs: DESKTOP_CORE_READY_TIMEOUT_MS,
    runs: () => true,
    ping: async () => ({ answered: false, stalledMs: 0 }),
  });
  assert.deepEqual(busy, stale);
  assert.equal(launches, 0);
});

test('live legacy discovery starts one Rust contender and reports its prior-owner verdict', async (context) => {
  const root = mkdtempSync(join(tmpdir(), 'local-core-'));
  context.after(() => rmSync(root, { recursive: true, force: true }));
  const file = join(root, 'daemon.json');
  writeFileSync(file, JSON.stringify({ protocol: 1, revision: 6, pid: 41, endpoints: { session: { port: 4242 } } }));
  const blocked = { kind: 'waitExit', pid: 41 };
  let clock = 0;
  let launches = 0;
  await assert.rejects(
    ensureCore({
      readDiscovery: () => readCoreState(root),
      launch: async () => {
        launches++;
      },
      sleep: async (ms) => {
        clock += ms;
        if (clock >= 100) writeFileSync(file, JSON.stringify({ pid: 42, core: { state: 'blocked', blocked } }));
      },
      now: () => clock,
      runs: () => true,
      readyTimeoutMs: 500,
    }),
    (error) => {
      assert.deepEqual(error.coreDiscovery?.blocked, blocked);
      return true;
    }
  );
  assert.equal(launches, 1);
});

test('a core that ends abnormally before serving fails the start at once with its exit, not after the whole wait', async () => {
  const absent = () => Object.assign(new Error('absent'), { name: 'CoreDiscoveryError', code: 'absent' });
  // The launched core (pid 77) is seen ended at `exitAt` on the test's clock; `discovery` is what the file says then.
  const run = async ({ exit, exitAt = 150, discovery }) => {
    let clock = 0;
    const capture = {
      snapshot: () => (clock >= exitAt ? { pid: 77, exitedAt: 'then', ...exit } : { pid: 77, exitedAt: null }),
      summary: () => ({
        exitReason: null,
        stderrErrorLine: 'Error: the store is locked',
        stderrLastLine: null,
        stderrPath: 'capture.err.log',
      }),
    };
    const outcome = await ensureCore({
      readDiscovery: async () => {
        const said = discovery(clock);
        if (!said) throw absent();
        return said;
      },
      launch: async () => capture,
      sleep: async (ms) => {
        clock += ms;
      },
      now: () => clock,
      readyTimeoutMs: DESKTOP_CORE_READY_TIMEOUT_MS,
      // The other core (88) runs; the launched one (77) until its exit is seen.
      runs: (pid) => pid === 88 || (pid === 77 && clock < exitAt),
    }).then(
      (value) => ({ value }),
      (error) => ({ error })
    );
    return { ...outcome, clock };
  };
  const booting = (pid) => ({ state: 'booting', rpcPort: null, blocked: null, pid });
  const serving = (pid) => ({ state: 'serving', rpcPort: 4242, blocked: null, pid });

  // Nothing published: the failure comes when the exit is seen, with the exit and the core's own words.
  const crashed = await run({ exit: { exitCode: 101, exitSignal: null }, discovery: () => null });
  assert.equal(
    crashed.error?.message,
    'core is not ready: the core ended before serving (exited with code 101): Error: the store is locked'
  );
  assert.deepEqual(crashed.error.coreExit, { code: 101, signal: null, reason: null, stderrPath: 'capture.err.log' });
  assert.equal(crashed.clock, 150);
  // The file it left behind still names it: the same.
  const stale = await run({
    exit: { exitCode: null, exitSignal: 'SIGKILL' },
    discovery: (at) => (at >= 50 ? booting(77) : null),
  });
  assert.equal(
    stale.error?.message,
    'core is not ready: the core ended before serving (killed by SIGKILL): Error: the store is locked'
  );
  assert.equal(stale.clock, 150);
  // A contender that yields the data directory's lock (exit 0) to a holder that names no core ends the start at once too, with its
  // exit and where its stderr is: there is nothing published to attach to, however long the wait.
  const yielded = await run({
    exit: { exitCode: 0, exitSignal: null },
    discovery: (at) => (at >= 20_000 ? serving(88) : null),
  });
  assert.equal(
    yielded.error?.message,
    'core is not ready: the core ended before serving (exited with code 0): Error: the store is locked'
  );
  assert.equal(yielded.error.coreExit.stderrPath, 'capture.err.log');
  assert.equal(yielded.clock, 150);
  // Another core holds the folder and names itself: a contender that yields to it, or ends for another reason, is waited out.
  const lostClaim = await run({
    exit: { exitCode: 0, exitSignal: null },
    discovery: (at) => (at >= 20_000 ? serving(88) : at >= 50 ? booting(88) : null),
  });
  assert.deepEqual(lostClaim.value, serving(88));
  const otherCore = await run({
    exit: { exitCode: 1, exitSignal: null },
    discovery: (at) => (at >= 20_000 ? serving(88) : at >= 50 ? booting(88) : null),
  });
  assert.deepEqual(otherCore.value, serving(88));
});
test('a core left running at quit is ended with its process tree on Windows, awaited hidden, and a gone core is left alone', async () => {
  const calls = [];
  const children = [];
  const spawnImpl = (bin, args, opts) => {
    calls.push({ cmd: [bin, ...args], opts });
    const child = new EventEmitter();
    child.killed = false;
    child.unreffed = false;
    child.kill = () => {
      child.killed = true;
    };
    child.unref = () => {
      child.unreffed = true;
    };
    children.push(child);
    return child;
  };
  const running = { pid: 4321, exitCode: null, signalCode: null, once() {} };

  let settled = false;
  const pending = forceEndCore(running, { platform: 'win32', spawnImpl }).then((value) => {
    settled = true;
    return value;
  });
  await new Promise((resolve) => setImmediate(resolve));
  assert.equal(settled, false, 'forceEndCore waits for taskkill to finish before quit exits');
  assert.deepEqual(calls, [
    { cmd: ['taskkill', '/PID', '4321', '/T', '/F'], opts: { stdio: 'ignore', windowsHide: true } },
  ]);
  children[0].emit('exit', 0);
  assert.equal(await pending, true);

  // Bounded wait: a stuck taskkill cannot stall quit indefinitely.
  const timedOut = await forceEndCore(running, { platform: 'win32', spawnImpl, timeoutMs: 20 });
  assert.equal(timedOut, true);
  assert.equal(children[1].killed, true);
  assert.equal(children[1].unreffed, true);

  // Spawn error reports false.
  const errored = forceEndCore(running, { platform: 'win32', spawnImpl });
  children[2].emit('error', new Error('ENOENT'));
  assert.equal(await errored, false);

  assert.equal(await forceEndCore({ ...running, exitCode: 0 }, { platform: 'win32', spawnImpl }), false);
  assert.equal(await forceEndCore(null, { platform: 'win32', spawnImpl }), false);
  assert.equal(calls.length, 3);
});

test('a teardown timeout firing after the root core exits still awaits the in-flight taskkill before quit exits', async () => {
  const events = [];
  const kills = [];
  const spawnImpl = (bin, args) => {
    events.push(`spawn:${bin}:${args.join(' ')}`);
    const child = new EventEmitter();
    child.kill = () => {};
    child.unref = () => {};
    kills.push(child);
    return child;
  };
  const core = { pid: 4321, exitCode: null, signalCode: null, once() {} };
  const sequence = createDesktopQuitSequence({
    windows: () => [],
    teardown: async () => {
      events.push('teardown:forceEnd');
      await forceEndCore(core, { platform: 'win32', spawnImpl, timeoutMs: 2_000 });
      events.push('teardown:done');
    },
    teardownTimeoutMs: 30,
    onTeardownTimeout: async () => {
      events.push('timeout:forceEnd');
      await forceEndCore(core, { platform: 'win32', spawnImpl, timeoutMs: 2_000 });
      events.push('timeout:done');
    },
    exit: () => events.push('exit'),
    relaunch: () => {},
  });

  const quit = sequence.begin();
  await new Promise((resolve) => setImmediate(resolve));
  assert.equal(kills.length, 1, 'teardown spawned the first taskkill');

  // Root PID exits while taskkill is still walking/terminating descendants; then teardownTimeoutMs fires.
  core.exitCode = 1;
  await new Promise((resolve) => setTimeout(resolve, 60));

  assert.equal(kills.length, 1, 'onTeardownTimeout reuses the in-flight taskkill instead of spawning a second one');
  assert.deepEqual(events, ['teardown:forceEnd', 'spawn:taskkill:/PID 4321 /T /F', 'timeout:forceEnd']);

  kills[0].emit('exit', 0);
  await quit;
  assert.equal(events.at(-1), 'exit');
  assert.ok(events.includes('timeout:done'));
  assert.equal(await forceEndCore(core, { platform: 'win32', spawnImpl }), false, 'cleared after completion');
});

test('forceEndCore writes who killed the core and why before the kill, and waitForExit waits on the child exit event so the capture is recorded before quit exits', async (t) => {
  const dataDir = mkdtempSync(join(tmpdir(), 'mixdog-force-end-record-'));
  t.after(() => rmSync(dataDir, { recursive: true, force: true }));
  const capture = beginDaemonSpawnCapture({ launcher: 'core', dataDir, log: () => {}, prune: false });
  const child = Object.assign(new EventEmitter(), { pid: 54321, exitCode: null, signalCode: null });
  capture.track(child, { detached: false });
  capture.noteReady();
  writeFileSync(capture.capturePath, 'core stderr before kill\n');

  let recordAtKillSpawn = null;
  const kills = [];
  const spawnImpl = () => {
    recordAtKillSpawn = JSON.parse(readFileSync(capture.recordPath, 'utf8'));
    const kill = new EventEmitter();
    kill.kill = () => {};
    kill.unref = () => {};
    kills.push(kill);
    return kill;
  };

  let quitExited = false;
  const sequence = createDesktopQuitSequence({
    windows: () => [],
    teardown: async () => {
      await forceEndCore(child, {
        platform: 'win32',
        spawnImpl,
        by: 'desktop-quit',
        reason: 'core did not stop within 12000ms (request=sent)',
        waitForExit: true,
      });
    },
    exit: () => {
      quitExited = true;
    },
    relaunch: () => {},
  });

  const quit = sequence.begin();
  await new Promise((resolve) => setImmediate(resolve));
  assert.equal(kills.length, 1);
  assert.equal(recordAtKillSpawn.forcedTermination.by, 'desktop-quit');
  assert.equal(recordAtKillSpawn.forcedTermination.reason, 'core did not stop within 12000ms (request=sent)');
  assert.match(recordAtKillSpawn.exitReason, /killed by desktop-quit: core did not stop within 12000ms/);

  // taskkill finishes before the child's exit event reaches Node: quit must still wait for the child exit event.
  kills[0].emit('exit', 0);
  await new Promise((resolve) => setImmediate(resolve));
  assert.equal(quitExited, false, 'quit waits on the child exit event instead of exiting before noteExit runs');

  child.exitCode = 1;
  child.emit('exit', 1, null);
  await quit;
  assert.equal(quitExited, true);

  const recorded = JSON.parse(readFileSync(capture.recordPath, 'utf8'));
  assert.ok(recorded.exitedAt, 'child exit was recorded before quit exited');
  assert.equal(recorded.exitCode, 1);
  assert.equal(recorded.stderrBytes, Buffer.byteLength('core stderr before kill\n'));
  assert.equal(recorded.forcedTermination.by, 'desktop-quit');
  assert.match(recorded.exitReason, /killed by desktop-quit: core did not stop within 12000ms/);
});

test('forceEndCore with waitForExit records a real child exit and stderr size before resolving', async (t) => {
  const dataDir = mkdtempSync(join(tmpdir(), 'mixdog-force-end-real-'));
  const capture = beginDaemonSpawnCapture({ launcher: 'core', dataDir, log: () => {}, prune: false });
  const child = spawn(
    process.execPath,
    [
      '-e',
      "process.stderr.write('stuck core output\\n'); process.stdout.write('ready\\n'); setInterval(() => {}, 60000);",
    ],
    { stdio: ['ignore', 'pipe', capture.stderrStdio], windowsHide: true }
  );
  t.after(() => {
    try {
      if (child.exitCode === null && child.signalCode === null) child.kill('SIGKILL');
    } catch {}
    rmSync(dataDir, { recursive: true, force: true });
  });
  capture.track(child, { detached: false });
  await new Promise((resolve, reject) => {
    child.stdout.once('data', resolve);
    child.once('error', reject);
    child.once('exit', () => reject(new Error('child exited before ready')));
  });
  capture.noteReady();

  const killed = await forceEndCore(child, {
    by: 'desktop-quit',
    reason: 'core did not stop during quit',
    waitForExit: true,
  });
  assert.equal(killed, true);

  const recorded = JSON.parse(readFileSync(capture.recordPath, 'utf8'));
  assert.ok(recorded.exitedAt, 'exitedAt was written before forceEndCore resolved');
  assert.equal(recorded.stderrBytes, Buffer.byteLength('stuck core output\n'));
  assert.equal(recorded.forcedTermination.by, 'desktop-quit');
  assert.equal(recorded.forcedTermination.reason, 'core did not stop during quit');
  assert.match(recorded.exitReason, /killed by desktop-quit: core did not stop during quit/);
});

test('forceEndCore waitForExit on non-win32 settles on timeoutMs when a child never emits exit', async (t) => {
  const killed = [];
  t.mock.method(process, 'kill', (pid, signal) => {
    killed.push({ pid, signal });
    return true;
  });

  // Normal case: settles immediately once exit fires.
  const normal = Object.assign(new EventEmitter(), { pid: 61001, exitCode: null, signalCode: null });
  let settled = false;
  const waiting = forceEndCore(normal, { platform: 'linux', waitForExit: true, timeoutMs: 2_000 }).then((v) => {
    settled = true;
    return v;
  });
  await new Promise((resolve) => setImmediate(resolve));
  assert.equal(settled, false);
  normal.emit('exit', null, 'SIGKILL');
  assert.equal(await waiting, true);
  assert.equal(normal.listenerCount('exit'), 0);

  // Stuck case: a child that never emits exit is bounded by timeoutMs and detaches its listener.
  const stuck = Object.assign(new EventEmitter(), { pid: 61002, exitCode: null, signalCode: null });
  let guardTimer;
  const guard = new Promise((resolve) => {
    guardTimer = setTimeout(() => resolve('hung'), 500);
  });
  try {
    const outcome = await Promise.race([
      forceEndCore(stuck, { platform: 'linux', waitForExit: true, timeoutMs: 25 }),
      guard,
    ]);
    assert.equal(outcome, true, 'non-win32 waitForExit must not hang when the child never emits exit');
    assert.equal(stuck.listenerCount('exit'), 0, 'exit listener is cleaned up on timeout');
  } finally {
    clearTimeout(guardTimer);
  }
  assert.deepEqual(killed, [
    { pid: 61001, signal: 'SIGKILL' },
    { pid: 61002, signal: 'SIGKILL' },
  ]);
});

const booting = (rebuild) => ({ state: 'booting', rpcPort: null, blocked: null, rebuild });
const tick = () => new Promise((resolve) => setImmediate(resolve));

test("the launcher reports the core's index rebuild while it waits, each change once, and nothing for a start without one", async () => {
  const run = async (states) => {
    let step = 0;
    const told = [];
    await ensureCore({
      readDiscovery: async () => states[step++] ?? { state: 'serving', rpcPort: 4242, blocked: null, rebuild: null },
      launch: async () => {},
      sleep: async () => {},
      now: () => 0,
      readyTimeoutMs: DESKTOP_CORE_READY_TIMEOUT_MS,
      onProgress: (progress) => told.push(progress),
    });
    await tick();
    return told;
  };
  assert.deepEqual(
    await run([
      booting(null),
      booting({ done: 0, total: 3 }),
      booting({ done: 0, total: 3 }),
      booting({ done: 2, total: 3 }),
      booting({ done: 3, total: 3 }),
    ]),
    [
      { stage: 'rebuild', done: 0, total: 3 },
      { stage: 'rebuild', done: 2, total: 3 },
      { stage: 'rebuild', done: 3, total: 3 },
      null,
    ],
    'counts as they advance, then withdrawn when the core serves'
  );
  assert.deepEqual(await run([booting(null), booting(null)]), [], 'a normal start reports nothing');
  assert.deepEqual(
    await run([
      { state: 'migrating', rpcPort: null, blocked: null, rebuild: null },
      { state: 'migrating', rpcPort: null, blocked: null, rebuild: { done: 40, total: 600 } },
    ]),
    [{ stage: 'migration', done: 0, total: 0 }, { stage: 'migration', done: 40, total: 600 }, null],
    'the conversion of older data is told as such, with its counts once it names them'
  );
});

test('a report belongs to its call: it is withdrawn when the call throws on a read error or at its deadline', async () => {
  const told = [];
  const base = {
    launch: async () => {},
    sleep: async () => {},
    readyTimeoutMs: 1_000,
    ping: async () => ({ answered: false, stalledMs: 0 }),
    onProgress: (p) => told.push(p),
  };
  let step = 0;
  await assert.rejects(
    ensureCore({
      ...base,
      now: () => 0,
      readDiscovery: async () => {
        if (step++ === 0) return booting({ done: 1, total: 4 });
        throw new Error('EACCES');
      },
    }),
    /EACCES/
  );
  await tick();
  assert.deepEqual(told, [{ stage: 'rebuild', done: 1, total: 4 }, null], 'a failed read withdraws the report');
  told.length = 0;
  let clock = 0;
  await assert.rejects(
    ensureCore({
      ...base,
      now: () => clock,
      sleep: async (ms) => {
        clock += ms;
      },
      readDiscovery: async () => booting({ done: 1, total: 4 }),
    }),
    /core is not ready/
  );
  await tick();
  assert.deepEqual(told, [{ stage: 'rebuild', done: 1, total: 4 }, null], 'the deadline withdraws it');
});

test("a launch attempt owns its reports: nothing it said outlives it, whichever way it ends, and one attempt's end leaves another's alone", () => {
  const reports = new BootReports();
  const a = reports.attempt();
  const b = reports.attempt();
  a.progress({ stage: 'rebuild', done: 1, total: 5 }, 7);
  b.progress({ stage: 'rebuild', done: 2, total: 5 }, 7);
  assert.deepEqual(reports.current().progress, { stage: 'rebuild', done: 2, total: 5, boot: 7 });
  b.failed(new Error('timed out'));
  assert.deepEqual(
    reports.current().progress,
    { stage: 'rebuild', done: 2, total: 5, boot: 7 },
    'the other attempt still stands, and what the boot reached is not taken back'
  );
  a.progress(null, null);
  assert.equal(reports.current().progress, null);
  const c = reports.attempt();
  c.progress({ done: 3, total: 5 }, 7);
  c.failed(new Error('read error'));
  assert.equal(reports.current().progress, null, 'a failed attempt leaves no count behind');
  c.progress({ done: 4, total: 5 }, 7);
  assert.equal(reports.current().progress, null, 'a late report of an ended attempt is ignored');
  const d = reports.attempt();
  d.progress({ done: 5, total: 5 }, 7);
  d.succeeded();
  assert.equal(reports.current().progress, null);
});

test("one core boot's counts never decrease on screen, whichever attempt read them; a new boot starts again", () => {
  const reports = new BootReports();
  const seen = [];
  reports.subscribe((report) => seen.push(report.progress && `${report.progress.boot}:${report.progress.done}`));
  const older = reports.attempt();
  const newer = reports.attempt();
  newer.progress({ done: 6, total: 10 }, 11);
  older.progress({ done: 4, total: 10 }, 11);
  assert.equal(reports.current().progress.done, 6, 'an older reading of the same boot is not shown');
  newer.failed(new Error('gone'));
  assert.equal(reports.current().progress.done, 6, 'ending the newer attempt exposes no older cached value');
  older.progress({ done: 7, total: 10 }, 11);
  assert.equal(reports.current().progress.done, 7);
  older.progress(null, null);
  assert.equal(reports.current().progress, null, 'withdrawn');
  const later = reports.attempt();
  later.progress({ done: 5, total: 10 }, 11);
  assert.equal(
    reports.current().progress.done,
    7,
    'a later reading of the same boot does not show less than was reached'
  );
  later.succeeded();
  assert.equal(reports.current().progress, null);
  const next = reports.attempt();
  next.progress({ stage: 'rebuild', done: 0, total: 10 }, 12);
  assert.deepEqual(
    reports.current().progress,
    { stage: 'rebuild', done: 0, total: 10, boot: 12 },
    'a new boot starts at zero'
  );
  assert.ok(
    seen.every(
      (value, index) =>
        index === 0 ||
        value === null ||
        seen[index - 1] === null ||
        Number(value.split(':')[0]) !== Number(seen[index - 1].split(':')[0]) ||
        Number(value.split(':')[1]) >= Number(seen[index - 1].split(':')[1])
    ),
    `never decreasing within a boot: ${seen}`
  );
});

test('a core that exits at boot with the same recorded outcome again is a start that cannot succeed, whatever its stderr said; a different outcome or one exit read twice is not', () => {
  const exited = (path, code = 2, said = 'no manifest', signal = null, reason = `exited with code ${code}`) =>
    Object.assign(new Error(`core is not ready: the core ended before serving (${reason}): ${said}`), {
      coreExit: { code, signal, reason, stderrPath: path },
    });
  const reports = new BootReports();
  const outcome = (error) => reports.attempt().failed(error);
  const permanent = (error) => Boolean(error.coreLaunchFailed);
  const first = exited('a', 2, '[2026-11-19T01:00:00Z] pid 4001: C:\\tmp\\a1\\x not found');
  assert.equal(permanent(outcome(first)), false, 'the first exit is an ordinary failure');
  assert.equal(reports.current().failure, null);
  assert.equal(
    permanent(outcome(exited('a', 2, 'other text'))),
    false,
    'the same capture seen again (an overlapping attempt) is not a second exit'
  );
  assert.equal(permanent(outcome(exited('b', 3, 'x'))), false, 'a different code is a new first');
  assert.equal(permanent(outcome(exited('c', 3, 'y', 'SIGSEGV'))), false, 'a different signal is a new first');
  assert.equal(
    permanent(
      outcome(exited('c2', 3, 'y', 'SIGSEGV', 'unrecorded-termination: the daemon ended without running any exit hook'))
    ),
    false,
    'the same code and signal with another recorded reason is a new first'
  );
  const again = outcome(
    exited(
      'd',
      3,
      '[2026-11-19T01:00:05Z] pid 4002: C:\\tmp\\b2\\y',
      'SIGSEGV',
      'unrecorded-termination: the daemon ended without running any exit hook'
    )
  );
  assert.ok(permanent(again), 'the same code and signal, other timestamps, pids and paths in the stderr line');
  assert.equal(reports.current().failure.exitCode, 3);
  assert.equal(reports.current().failure.stderrPath, 'd');
  assert.match(reports.current().failure.message, /pid 4002/, "the launcher's sentence is the detail shown");
  const unrelated = new Error('EACCES: daemon.json');
  assert.equal(
    outcome(unrelated),
    unrelated,
    "an error that is neither an exit nor the launcher's verdict is not confirmed"
  );
  reports.attempt().succeeded();
  assert.equal(reports.current().failure, null, 'a core observed serving supersedes it');
  reports.attempt().failed(exited('e0'));
  reports.attempt().failed(exited('e1'));
  assert.ok(reports.current().failure);
  reports.retry();
  assert.equal(reports.current().failure, null);
  assert.equal(permanent(outcome(exited('e', 7))), false, 'a different outcome after Try again is a new first');
});

test('a core whose binary cannot be started is a confirmed failure at the first attempt, and is not started again until Try again', async (context) => {
  const dataDir = mkdtempSync(join(tmpdir(), 'local-core-'));
  context.after(() => rmSync(dataDir, { recursive: true, force: true }));
  const reports = new BootReports();
  const heard = [];
  reports.subscribe((report) => heard.push(report.failure));
  let spawns = 0;
  const resolve = resolveLocalCore({
    runtimeRoot: 'unused',
    bin: join('res', 'core', 'mixdogd.exe'),
    environmentReady: async () => {},
    reports,
    beginCapture: (options) => beginDaemonSpawnCapture({ ...options, dataDir, prune: false }),
    spawnImpl: () => {
      spawns += 1;
      const child = Object.assign(new EventEmitter(), { unref() {} });
      queueMicrotask(() => child.emit('error', Object.assign(new Error('spawn mixdogd ENOENT'), { code: 'ENOENT' })));
      return child;
    },
    ensure: (options) =>
      ensureCore({
        ...options,
        sleep: async () => {},
        readDiscovery: async () => {
          throw Object.assign(new Error('no core is running'), { name: 'CoreDiscoveryError', code: 'absent' });
        },
      }),
  });
  const first = await resolve().catch((error) => error);
  assert.match(first.message, /cannot start .*mixdogd\.exe: spawn mixdogd ENOENT/);
  assert.ok(first.coreLaunchFailed, 'the window is answered launchFailed, not an error to redial on');
  assert.equal(first.coreLaunchFailed, reports.confirmed());
  assert.deepEqual(heard, [{ message: first.message, exitCode: null, stderrPath: null, blocked: null }]);
  const second = await resolve().catch((error) => error);
  assert.equal(second.coreLaunchFailed, reports.confirmed());
  assert.equal(spawns, 1, 'a redial does not start it again');
  reports.retry();
  await resolve().catch(() => {});
  assert.equal(spawns, 2, 'Try again does');
  assert.ok(reports.confirmed());
});

test("a wait for the core that ends with none serving (never published, stalled, blocked) is confirmed when the launcher's limit runs out", async () => {
  const LIMIT_MS = 2_000;
  const waitedOut = async (discovery) => {
    const reports = new BootReports();
    let clock = 0;
    const resolve = resolveLocalCore({
      runtimeRoot: 'unused',
      bin: 'mixdogd',
      environmentReady: async () => {},
      reports,
      ensure: (options) =>
        ensureCore({
          ...options,
          readyTimeoutMs: LIMIT_MS,
          now: () => clock,
          sleep: async (ms) => {
            clock += ms;
          },
          readDiscovery: async () => discovery,
          ping: async () => ({ answered: false, stalledMs: 0 }),
        }),
    });
    const error = await resolve().catch((thrown) => thrown);
    assert.equal(error.coreLaunchFailed, reports.confirmed());
    return { error, clock, failure: reports.current().failure };
  };
  const held = { rpcPort: null, pid: process.pid, controlPort: null, token: null, rebuild: null };
  const booting = await waitedOut({ ...held, state: 'booting', blocked: null });
  assert.match(booting.failure.message, /core is not ready: the core is booting/);
  assert.equal(booting.clock, LIMIT_MS, 'after the whole wait, once');
  // As the core writes it (mgmt.rs `Blocked::Undecidable`): no `releasable` field, the kind says it.
  const blocked = await waitedOut({
    ...held,
    state: 'blocked',
    blocked: {
      kind: 'undecidable',
      pid: 4321,
      image: 'C:\\tools\\node.exe',
      commandLine: 'node x.js',
      startTime: '1795517611302',
    },
  });
  assert.match(blocked.failure.message, /the data directory is held by an earlier process \(pid 4321\)/);
  assert.deepEqual(blocked.failure.blocked, {
    pid: 4321,
    kind: 'undecidable',
    image: 'C:\\tools\\node.exe',
    commandLine: 'node x.js',
    releasable: true,
    legacy: false,
    retireError: null,
    resolving: false,
    resolveError: null,
  });
  assert.equal(blocked.clock, 0, 'a blocked core is not waited for');
});

test('a confirmed failure stays until the user chooses Try again: other attempts do not clear it, and no launch is made meanwhile', async () => {
  const reports = new BootReports();
  const heard = [];
  const exited = (path) =>
    Object.assign(new Error('ended'), {
      coreExit: { code: 2, signal: null, reason: 'exited with code 2', stderrPath: path },
    });
  reports.attempt().failed(exited('a'));
  reports.attempt().failed(exited('b'));
  const confirmed = reports.confirmed();
  assert.ok(confirmed);
  reports.subscribe((report) => heard.push(report));
  let launched = 0;
  let retried = false;
  const resolve = resolveLocalCore({
    runtimeRoot: 'unused',
    bin: 'mixdogd',
    environmentReady: async () => {},
    reports,
    ensure: async (options) => {
      if (!retried) return options.launch(); // the latch refuses a launch
      launched += 1;
      throw exited('c');
    },
  });
  for (let i = 0; i < 3; i += 1) {
    const error = await resolve().catch((e) => e);
    assert.equal(error.coreLaunchFailed, confirmed, 'background resolutions get the confirmed failure');
  }
  assert.equal(launched, 0, 'nothing launches the core');
  assert.equal(reports.confirmed(), confirmed);
  assert.deepEqual(heard, [], 'nothing was told: the card does not alternate with the mark');
  reports.retry();
  retried = true;
  assert.equal(reports.confirmed(), null, "the user's action clears it");
  const after = await resolve().catch((e) => e);
  assert.equal(launched, 1, 'and the next resolution launches');
  assert.ok(
    after.coreLaunchFailed && reports.confirmed(),
    'the same exit recorded again after Try again is confirmed at once'
  );
});
test('the latch governs attempts already in flight: one that waited on the core does not launch it, and its end, whichever way, does not clear the failure', async () => {
  const reports = new BootReports();
  const exited = (path, code) =>
    Object.assign(new Error(`ended ${code}`), {
      coreExit: { code, signal: null, reason: `exited with code ${code}`, stderrPath: path },
    });
  let release;
  const waiting = new Promise((resolve) => (release = resolve));
  let launched = 0;
  let paths = 0;
  const inFlight = resolveLocalCore({
    runtimeRoot: 'unused',
    bin: 'mixdogd',
    environmentReady: async () => {},
    reports,
    ensure: async (options) => {
      await waiting;
      await options.launch();
      launched += 1;
    },
  })().catch((error) => error);
  const other = resolveLocalCore({
    runtimeRoot: 'unused',
    bin: 'mixdogd',
    environmentReady: async () => {},
    reports,
    ensure: async () => {
      throw exited(`p${paths++}`, 2);
    },
  });
  await other().catch(() => {});
  await other().catch(() => {});
  const confirmed = reports.confirmed();
  assert.ok(confirmed, 'confirmed while the first attempt still waits');
  release();
  const result = await inFlight;
  assert.equal(launched, 0, 'it did not launch');
  assert.equal(result.coreLaunchFailed, confirmed);
  // an in-flight attempt that ends for another reason leaves the latch alone
  reports.attempt().failed(exited('z', 9));
  assert.equal(reports.confirmed(), confirmed);
  reports.retry();
  assert.equal(reports.confirmed(), null);
});

test('a confirmed failure does not keep a working core behind the card: an attempt attaches to a serving core without launching and the failure is superseded', async () => {
  const reports = new BootReports();
  const exited = (path) =>
    Object.assign(new Error('ended'), {
      coreExit: { code: 2, signal: null, reason: 'exited with code 2', stderrPath: path },
    });
  reports.attempt().failed(exited('a'));
  reports.attempt().failed(exited('b'));
  assert.ok(reports.confirmed());
  const heard = [];
  reports.subscribe((report) => heard.push(report.failure));
  const launches = 0;
  const serving = { state: 'serving', rpcPort: 4242, blocked: null };
  const resolve = resolveLocalCore({
    runtimeRoot: 'unused',
    bin: 'mixdogd',
    environmentReady: async () => {},
    reports,
    ensure: async () => serving,
  });
  await resolve().catch((error) =>
    assert.match(String(error), /daemon\.json|ENOENT/, 'only the discovery read after ensure may fail here')
  );
  assert.equal(reports.confirmed(), null, 'observing a serving core supersedes the failure');
  assert.deepEqual(heard, [null], 'the windows are told once');
  assert.equal(launches, 0);
});
test('an attempt that attaches to a core this app did not start names its pid to the app; the core it started is not named', async () => {
  const attached = [];
  const found = resolveLocalCore({
    runtimeRoot: 'unused',
    bin: 'mixdogd',
    environmentReady: async () => {},
    onAttached: (pid) => attached.push(pid),
    ensure: async () => ({ state: 'serving', rpcPort: 4242, pid: 77 }),
  });
  await found().catch((error) => assert.match(String(error), /daemon\.json|ENOENT/));
  assert.deepEqual(attached, [77]);

  const child = Object.assign(new EventEmitter(), { pid: 5, exitCode: null, signalCode: null, unref() {} });
  const own = resolveLocalCore({
    runtimeRoot: 'unused',
    bin: 'mixdogd',
    environmentReady: async () => {},
    onAttached: (pid) => attached.push(pid),
    spawnImpl: () => child,
    ensure: async ({ launch }) => {
      queueMicrotask(() => child.emit('spawn'));
      await launch({ log() {} });
      return { state: 'serving', rpcPort: 4242, pid: 5 };
    },
  });
  await own().catch((error) => assert.match(String(error), /daemon\.json|ENOENT/));
  assert.deepEqual(attached, [77], 'the core this app started is its own already');
});

test("a superseded boot's late readings never become current again: A:9, B:1, then A:8 leaves B's bar", () => {
  const reports = new BootReports();
  const a = reports.attempt();
  const b = reports.attempt();
  a.progress({ stage: 'rebuild', done: 9, total: 10 }, 1);
  b.progress({ stage: 'rebuild', done: 1, total: 10 }, 2);
  assert.deepEqual(reports.current().progress, { stage: 'rebuild', done: 1, total: 10, boot: 2 });
  a.progress({ stage: 'rebuild', done: 8, total: 10 }, 1);
  assert.deepEqual(
    reports.current().progress,
    { stage: 'rebuild', done: 1, total: 10, boot: 2 },
    "A's late reading does not replace B's"
  );
  b.progress({ done: 4, total: 10 }, 2);
  b.progress({ done: 3, total: 10 }, 2);
  assert.equal(reports.current().progress.done, 4, 'each boot keeps its own highest');
});
test('resolveLocalCore reports each call as one attempt and rethrows what the launcher threw, marked once the same exit repeats', async () => {
  const reports = new BootReports();
  const ended = (path) =>
    Object.assign(new Error('core is not ready: the core ended before serving (exited with code 2): no manifest'), {
      coreExit: { code: 2, signal: null, reason: 'exited with code 2', stderrPath: path },
    });
  let step = 0;
  const resolve = resolveLocalCore({
    runtimeRoot: 'unused',
    bin: 'mixdogd',
    environmentReady: async () => {},
    reports,
    ensure: async (options) => {
      options.onProgress({ done: 1, total: 2 }, 9);
      throw ended(`p${step++}`);
    },
  });
  const first = await resolve().catch((error) => error);
  assert.match(first.message, /no manifest/);
  assert.equal(first.coreLaunchFailed, undefined);
  assert.equal(reports.current().progress, null, 'its progress ended with it');
  const second = await resolve().catch((error) => error);
  assert.match(second.message, /no manifest/);
  assert.equal(second.coreLaunchFailed.exitCode, 2);
});
// A core that served and crashed a moment later was started again at once each time: serving clears the latch, and each outage
// restarts the window's redial ladder at its first step. 1.4.5 waited 250 ms doubling to 5 s, from 0 again after 30 s of service.
/** A launcher over fake cores: `ensure` launches, then the core it started serves (or `outcome` says otherwise). The clock moves only
 *  by the waits it is asked for (or `hold` keeps each wait until `release`). */
function launcherWorld({ reports, hold = false, ...options } = {}) {
  const world = {
    clock: 0,
    waits: [],
    children: [],
    spawnedAt: [],
    outcome: 'serve',
    servingPid: null,
    release: null,
    onWait: null,
  };
  const exit = (child, code) => {
    child.exitCode = code;
    child.emit('exit', code, null);
  };
  world.resolve = resolveLocalCore({
    runtimeRoot: 'unused',
    bin: 'mixdogd',
    environmentReady: async () => {},
    reports,
    now: () => world.clock,
    sleep: (ms) => {
      world.waits.push(ms);
      world.onWait?.();
      if (hold) return new Promise((done) => (world.release = done));
      world.clock += ms;
      return Promise.resolve();
    },
    beginCapture: () => ({ stderrStdio: 'ignore', track() {}, noteSpawnError() {} }),
    spawnImpl: () => {
      const child = Object.assign(new EventEmitter(), {
        pid: world.children.length + 1,
        exitCode: null,
        signalCode: null,
        unref() {},
      });
      world.children.push(child);
      world.spawnedAt.push(world.clock);
      queueMicrotask(() => child.emit('spawn'));
      return child;
    },
    ensure: (ensureOptions) => world.ensure(ensureOptions),
    ...options,
  });
  world.ensure = async ({ launch }) => {
    if (world.outcome === 'blocked') {
      throw Object.assign(new Error('core is not ready: the data directory is held by an earlier process (pid 41)'), {
        coreDiscovery: { state: 'blocked' },
        coreBlocked: {
          pid: 41,
          kind: 'waitExit',
          image: null,
          commandLine: null,
          releasable: false,
          legacy: false,
          retire: null,
        },
        coreBlockedAccess: { core: null, legacy: null },
      });
    }
    await launch({ log() {} });
    if (world.outcome === 'serve')
      return { state: 'serving', rpcPort: 1, pid: world.servingPid ?? world.children.at(-1).pid };
    exit(world.children.at(-1), 3);
    throw Object.assign(new Error('core is not ready: the core ended before serving (exited with code 3)'), {
      coreExit: { code: 3, signal: null, reason: 'exited with code 3', stderrPath: `p${world.children.length}` },
    });
  };
  // Only the discovery read after the core is seen serving fails here ('unused' has none).
  world.served = () => world.resolve().catch(() => {});
  world.crash = (afterMs) => {
    world.clock += afterMs;
    exit(world.children.at(-1), 1);
  };
  return world;
}

test("a core that ends soon after it serves is started again after 250 ms doubling to 5 s; one that served 30 s, or the user's Try again, starts the count again", async () => {
  const reports = new BootReports();
  const world = launcherWorld({ reports });
  const { waits, children, served, crash, resolve } = world;
  await served();
  assert.deepEqual(waits, [], 'the first start is not delayed');
  for (let i = 0; i < 7; i += 1) {
    crash(2_000);
    await served();
  }
  assert.deepEqual(waits, [250, 500, 1_000, 2_000, 4_000, 5_000, 5_000]);
  assert.equal(children.length, 8, 'each one is started');
  crash(30_000);
  await served();
  assert.equal(waits.at(-1), 250, 'a core that served 30 s starts the count again');

  waits.length = 0;
  world.outcome = 'end';
  crash(1_000);
  await resolve().catch(() => {});
  const stopped = await resolve().catch((error) => error);
  assert.ok(stopped.coreLaunchFailed, 'the same exit twice stops the launches');
  assert.deepEqual(waits, [500, 1_000]);
  const before = children.length;
  reports.retry();
  await resolve().catch(() => {});
  assert.equal(children.length, before + 1, 'Try again starts the core');
  assert.deepEqual(waits, [500, 1_000], 'at once');
});

// The quit stops the core it finds running; a relaunch that was waiting out its delay started one after that, which nothing stopped.
test('a quit drops a relaunch still waiting out its delay: two dials that share the wait start no core', async () => {
  let quitting = false;
  const world = launcherWorld({ hold: true, quitting: () => quitting });
  await world.served();
  world.crash(1_000);
  const first = world.resolve().catch((error) => error);
  const second = world.resolve().catch((error) => error);
  await new Promise((done) => setImmediate(done));
  assert.deepEqual(world.waits, [250], 'both dials wait on the one delayed launch');
  quitting = true;
  world.release();
  const [a, b] = await Promise.all([first, second]);
  assert.equal(world.children.length, 1, 'no core is started once the quit is under way');
  assert.match(a.message, /quitting/);
  assert.match(b.message, /quitting/);
});

// Service was credited to this app's child although another process was the one serving.
test('only the process that serves is credited with service', async () => {
  const world = launcherWorld();
  await world.served();
  world.crash(2_000);
  world.servingPid = 999;
  await world.served();
  assert.equal(world.children.length, 2);
  world.crash(30_000);
  world.servingPid = null;
  await world.served();
  assert.deepEqual(world.waits, [250, 500], 'the child did not serve: its 30 s are not service');
});

// The file is judged at the end of the wait, by the attach-or-start itself: a core another launcher brought up meanwhile is attached
// to, and one that ends before serving is followed by a start (a launch judged before the wait and skipped after it was lost, and
// every dial sat out the ready limit into "Could not start").
test('a relaunch reads the file after its delay: a core that came up meanwhile is attached to, one that ends first is followed by a start', async () => {
  const world = launcherWorld({ readDiscovery: () => readDiscovery() });
  await world.served();
  const absent = () => Object.assign(new Error('no core is running'), { name: 'CoreDiscoveryError', code: 'absent' });
  let foreign = null;
  const readDiscovery = async () => {
    if (foreign) {
      foreign.reads += 1;
      const shown = { state: foreign.state, rpcPort: foreign.state === 'serving' ? 2 : null, pid: 999 };
      // A draining core that another launcher started goes away while this one waits on it.
      if (foreign.state === 'draining' && foreign.reads >= 2) foreign = null;
      return shown;
    }
    const ours = world.children.at(-1);
    if (ours && ours.exitCode === null) return { state: 'serving', rpcPort: 1, pid: ours.pid };
    throw absent();
  };
  world.ensure = (options) =>
    ensureCore({
      ...options,
      readyTimeoutMs: 1_000,
      now: () => world.clock,
      sleep: async (ms) => {
        world.clock += ms;
      },
      runs: (pid) =>
        pid === 999 ? foreign !== null : world.children.some((child) => child.pid === pid && !child.exitCode),
    });
  world.crash(2_000);
  world.onWait = () => {
    foreign = { state: 'draining', reads: 0 };
  };
  const ended = await world.resolve().catch((error) => error);
  assert.doesNotMatch(String(ended?.message), /core is not ready/, 'the start is not lost');
  assert.equal(world.children.length, 2, 'started once the other core had gone');
  world.crash(1_000);
  world.onWait = () => {
    foreign = { state: 'serving', reads: 0 };
  };
  await world.served();
  assert.deepEqual(world.waits, [250, 500]);
  assert.equal(world.children.length, 2, 'the core that serves after the wait is attached to, not contended');
});

// The delay was judged once, before the attach-or-start read the file: a dial whose read was in flight when the core ended started
// the replacement on that read, 0 ms after the exit.
test('a dial whose read spans the exit waits out the delay and reads the file again before it starts a core', async () => {
  const absent = () => Object.assign(new Error('no core is running'), { name: 'CoreDiscoveryError', code: 'absent' });
  let gate = null;
  const world = launcherWorld({
    readDiscovery: async () => {
      if (gate) await gate.held;
      const ours = world.children.at(-1);
      if (ours && ours.exitCode === null) return { state: 'serving', rpcPort: 1, pid: ours.pid };
      throw absent();
    },
  });
  world.ensure = (options) =>
    ensureCore({
      ...options,
      readyTimeoutMs: 1_000,
      now: () => world.clock,
      sleep: async (ms) => {
        world.clock += ms;
      },
      runs: (pid) => world.children.some((child) => child.pid === pid && !child.exitCode),
    });
  await world.served();
  gate = {};
  gate.held = new Promise((done) => (gate.open = done));
  const second = world.served();
  await new Promise((done) => setImmediate(done));
  world.crash(2_000);
  const exitedAt = world.clock;
  const open = gate.open;
  gate = null;
  open();
  await second;
  assert.equal(world.children.length, 2);
  assert.equal(world.spawnedAt[1] - exitedAt, 250, 'the replacement starts 250 ms after the exit');
});

// Try again past a block counted as a choice the next launch followed. The blocked core went on serving by itself, so no launch
// followed it, and the launch after that core's later crash took the old choice and started its replacement at once.
test("Try again past a block clears the exits before it, never a later core's", async () => {
  const reports = new BootReports({ resolveBlock: async () => {} });
  const world = launcherWorld({ reports });
  await world.served();
  world.outcome = 'blocked';
  await world.resolve().catch(() => {});
  assert.ok(reports.confirmed()?.blocked);
  reports.retry();
  reports.recovered();
  world.outcome = 'serve';
  world.crash(1_000);
  await world.served();
  assert.deepEqual(world.waits, [250]);
  assert.equal(world.spawnedAt[1], 1_250);
});

// A failure that ended by itself (the blocking process went, the core served) is not the person's Try again: its next crash waits.
test('a block that clears by itself does not skip the relaunch delay', async () => {
  const reports = new BootReports();
  const world = launcherWorld({ reports });
  await world.served();
  world.outcome = 'blocked';
  const blocked = await world.resolve().catch((error) => error);
  assert.ok(blocked.coreLaunchFailed?.blocked);
  reports.recovered();
  world.outcome = 'serve';
  world.crash(1_000);
  await world.served();
  assert.deepEqual(world.waits, [250]);
  assert.equal(world.children.length, 2);
});
test("the discovery file's rebuild counts are read only when they count something", async () => {
  const root = mkdtempSync(join(tmpdir(), 'mixdog-core-state-'));
  try {
    const read = async (core) => {
      writeFileSync(
        join(root, 'daemon.json'),
        JSON.stringify({ pid: 1, endpoints: { session: { token: 't' } }, core })
      );
      return (await readCoreState(root)).rebuild;
    };
    assert.deepEqual(await read({ state: 'booting', rebuild: { done: 5, total: 20 } }), { done: 5, total: 20 });
    assert.equal(await read({ state: 'booting' }), null, 'absent without a rebuild');
    assert.equal(await read({ state: 'migrating', rebuild: { done: 0, total: 0 } }), null, 'no counts, no bar');
    assert.equal(await read({ state: 'serving', rpc: { port: 1 } }), null);
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});

// A power loss can leave daemon.json empty, zero-filled or cut short. Such bytes name no core (every core replaces the file whole), so
// the start launches one, which publishes over them, instead of failing on a parse error with no core and no card.
test('a daemon.json that is empty, zero-filled or cut short names no core: the start launches one', async (context) => {
  const root = mkdtempSync(join(tmpdir(), 'local-core-'));
  context.after(() => rmSync(root, { recursive: true, force: true }));
  const file = join(root, 'daemon.json');
  for (const bytes of ['', '\0'.repeat(512), '{"pid": 41, "core": {"state": "serv', 'null', '[]']) {
    writeFileSync(file, bytes);
    await assert.rejects(
      readCoreState(root),
      (error) => error.name === 'CoreDiscoveryError' && error.code === 'absent',
      JSON.stringify(bytes.slice(0, 12))
    );
    let launches = 0;
    const served = await ensureCore({
      readDiscovery: () => readCoreState(root),
      launch: async () => {
        launches += 1;
        writeFileSync(
          file,
          JSON.stringify({
            pid: process.pid,
            core: { state: 'serving', rpc: { port: 6060 } },
            endpoints: { session: { token: 't' } },
          })
        );
      },
      sleep: async () => {},
      now: () => 0,
      runs: () => true,
    });
    assert.equal(served.rpcPort, 6060, JSON.stringify(bytes.slice(0, 12)));
    assert.equal(launches, 1);
  }
});

// 1.4.5 kept its daemon running after its window closed (bots, channels): the first 1.5 start found it alive, started a core that
// blocked on it, and showed the block's raw JSON with a "Try again" that led back to it.
test("the earlier version's daemon is asked once to step aside: one that agrees is waited for, one that does not fails naming it and how to act on it", async () => {
  const legacy = {
    state: 'legacy',
    rpcPort: null,
    blocked: null,
    pid: 41,
    controlPort: null,
    token: 'legacy-token',
    sessionPort: 4242,
    rebuild: null,
  };
  const blockedOn41 = {
    state: 'blocked',
    rpcPort: null,
    blocked: {
      kind: 'waitExit',
      pid: 41,
      image: 'C:\\old\\node.exe',
      commandLine: 'node daemon.mjs',
      releasable: false,
    },
    pid: 42,
    controlPort: 7070,
    token: 'core-token',
    sessionPort: null,
    rebuild: null,
  };
  const serving = { ...blockedOn41, state: 'serving', rpcPort: 6060, blocked: null };
  const run = async ({ answer, discovery }) => {
    let clock = 0;
    const asked = [];
    const told = [];
    let launches = 0;
    const outcome = await ensureCore({
      readDiscovery: async () => discovery(clock),
      launch: async () => {
        launches += 1;
      },
      retireLegacy: async (endpoint) => {
        asked.push(endpoint.pid);
        return answer;
      },
      sleep: async (ms) => {
        clock += ms;
      },
      now: () => clock,
      runs: () => true,
      ping: async () => ({ answered: true, stalledMs: 0 }),
      readyTimeoutMs: DESKTOP_CORE_READY_TIMEOUT_MS,
      onProgress: (progress) => told.push(progress?.stage ?? null),
    }).then(
      (value) => ({ value }),
      (error) => ({ error })
    );
    await tick();
    return { ...outcome, asked, launches, told };
  };
  const agreed = await run({
    answer: { accepted: true, status: 200, error: null },
    discovery: (at) => (at < 100 ? legacy : at < 30_000 ? blockedOn41 : serving),
  });
  assert.deepEqual(agreed.value, serving, 'the core blocked on it starts once it has closed');
  assert.deepEqual(agreed.asked, [41], 'asked once');
  assert.equal(agreed.launches, 1);
  assert.deepEqual([...new Set(agreed.told)], ['legacy', null], 'the person is told what the start waits on');

  const refused = await run({
    answer: { accepted: false, status: 409, error: 'a turn is running' },
    discovery: (at) => (at < 100 ? legacy : blockedOn41),
  });
  assert.match(refused.error.message, /the data directory is held by an earlier process \(pid 41\)/);
  assert.doesNotMatch(refused.error.message, /\{/, 'no raw JSON');
  assert.deepEqual(refused.error.coreBlocked, {
    pid: 41,
    kind: 'waitExit',
    image: 'C:\\old\\node.exe',
    commandLine: 'node daemon.mjs',
    releasable: false,
    legacy: true,
    retire: { accepted: false, status: 409, error: 'a turn is running' },
  });
  assert.deepEqual(refused.error.coreBlockedAccess, {
    core: { controlPort: 7070, token: 'core-token' },
    legacy: { port: 4242, token: 'legacy-token' },
  });
});

test('the action past a block releases an owner the core could not prove through the core, stops the earlier daemon through its own forced stop, and ends the process only when it cannot be asked', async () => {
  const requests = [];
  const answering =
    (routes) =>
    async (url, init = {}) => {
      requests.push({
        url,
        method: init.method ?? 'GET',
        body: init.body ? JSON.parse(init.body) : null,
        headers: init.headers,
      });
      const [status, body] = routes[new URL(url).pathname] ?? [404, {}];
      return new Response(JSON.stringify(body), { status });
    };
  const ended = [];
  const endProcess = (pid) => {
    ended.push(pid);
    return true;
  };
  const owner = {
    pid: 41,
    kind: 'undecidable',
    image: null,
    commandLine: null,
    releasable: true,
    legacy: false,
    retire: null,
  };
  await resolveCoreBlock(
    owner,
    { core: { controlPort: 7070, token: 'core-token' }, legacy: null },
    {
      fetchImpl: answering({
        '/mgmt/status': [200, { blocked: { pid: 41, confirmToken: 'ct' } }],
        '/mgmt/release': [200, {}],
      }),
      endProcess,
    }
  );
  assert.deepEqual(
    requests.map(({ url, method, body }) => [url, method, body]),
    [
      ['http://127.0.0.1:7070/mgmt/status', 'GET', null],
      ['http://127.0.0.1:7070/mgmt/release', 'POST', { pid: 41, confirmToken: 'ct' }],
    ]
  );
  assert.equal(requests[1].headers.authorization, 'Bearer core-token');
  assert.deepEqual(ended, [], 'a released owner is left running');

  requests.length = 0;
  const daemon = { ...owner, kind: 'waitExit', releasable: false, legacy: true };
  const reachable = { core: null, legacy: { port: 4242, token: 'legacy-token' } };
  await resolveCoreBlock(daemon, reachable, { fetchImpl: answering({ '/stop': [200, { ok: true }] }), endProcess });
  assert.deepEqual(
    requests.map(({ url, method, body }) => [url, method, body]),
    [['http://127.0.0.1:4242/stop', 'POST', { force: true }]]
  );
  assert.equal(requests[0].headers['X-Mixdog-Daemon-Token'], 'legacy-token');
  assert.deepEqual(ended, [], 'it stops itself');
  await resolveCoreBlock(daemon, reachable, {
    fetchImpl: answering({ '/stop': [401, { error: 'unauthorized' }] }),
    endProcess,
  });
  assert.deepEqual(ended, [41], 'one that refuses its own stop is ended with its process tree');
  await assert.rejects(
    resolveCoreBlock(
      { ...daemon, pid: 43 },
      { core: null, legacy: null },
      { fetchImpl: answering({}), endProcess: () => false }
    ),
    /Process 43 could not be ended/
  );
});

test('a blocked start is a card naming the process, never a credential; its action runs once at a time, says why it failed, and the block stands until the process has gone', async () => {
  let pending;
  const asked = [];
  const reports = new BootReports({
    resolveBlock: (start) => {
      asked.push(start);
      return new Promise((resolve, reject) => {
        pending = { resolve, reject };
      });
    },
  });
  const block = {
    pid: 41,
    kind: 'waitExit',
    image: 'C:\\old\\node.exe',
    commandLine: 'node daemon.mjs',
    releasable: false,
    legacy: true,
    retire: { accepted: false, status: 409, error: 'a turn is running' },
  };
  const access = { core: null, legacy: { port: 4242, token: 'legacy-token' } };
  const error = reports.attempt().failed(
    Object.assign(new Error('core is not ready: the data directory is held by an earlier process (pid 41)'), {
      coreDiscovery: null,
      coreBlocked: block,
      coreBlockedAccess: access,
    })
  );
  assert.ok(error.coreLaunchFailed, 'confirmed at once');
  assert.deepEqual(reports.current().failure.blocked, {
    pid: 41,
    kind: 'waitExit',
    image: 'C:\\old\\node.exe',
    commandLine: 'node daemon.mjs',
    releasable: false,
    legacy: true,
    retireError: 'a turn is running',
    resolving: false,
    resolveError: null,
  });
  assert.doesNotMatch(
    JSON.stringify(reports.current()),
    /legacy-token/,
    'what the windows are told holds no credential'
  );
  assert.equal(reports.blockedPid(), 41);
  reports.retry();
  reports.retry();
  assert.deepEqual(asked, [{ block, access }], 'the action runs once at a time');
  assert.equal(reports.current().failure.blocked.resolving, true);
  pending.reject(new Error('Process 41 could not be ended.'));
  await tick();
  assert.equal(reports.current().failure.blocked.resolving, false);
  assert.equal(reports.current().failure.blocked.resolveError, 'Process 41 could not be ended.');
  reports.retry();
  pending.resolve();
  await tick();
  assert.ok(reports.confirmed(), 'carried out, the block stands until the process has gone');
});

// Each window's attempt and main's own link raced to start a core at the same time: the second process found the first one's lock and
// yielded, and the exits of such a crash loop never matched, so no failure was ever confirmed.
test('attempts made while the core this app started still runs wait on it instead of starting another', async () => {
  const reports = new BootReports();
  const spawned = [];
  const resolve = resolveLocalCore({
    runtimeRoot: 'unused',
    bin: 'mixdogd',
    environmentReady: async () => {},
    reports,
    beginCapture: () => ({ stderrStdio: 'ignore', track() {}, noteSpawnError() {} }),
    spawnImpl: () => {
      const child = Object.assign(new EventEmitter(), { pid: 900 + spawned.length, exitCode: null, signalCode: null });
      child.unref = () => {};
      spawned.push(child);
      queueMicrotask(() => child.emit('spawn'));
      return child;
    },
    ensure: (options) => options.launch(),
  });
  await Promise.all([resolve().catch(() => {}), resolve().catch(() => {}), resolve().catch(() => {})]);
  assert.equal(spawned.length, 1, 'one core for every concurrent attempt');
  spawned[0].exitCode = 3;
  await resolve().catch(() => {});
  assert.equal(spawned.length, 2, 'once it has ended, the next attempt starts one');
});

test('no core is started while an update holds launches shut: the refusal is no failure, the windows are told the app is updating, and a launch after it reopens ends that', async () => {
  const reports = new BootReports();
  const heard = [];
  reports.subscribe((report) => heard.push(report.updating));
  const launches = createCoreLaunchLock();
  launches.shut();
  let spawns = 0;
  const resolve = resolveLocalCore({
    runtimeRoot: 'unused',
    bin: 'mixdogd',
    environmentReady: async () => {},
    reports,
    launches,
    beginCapture: () => ({ stderrStdio: 'ignore', track() {}, noteSpawnError() {} }),
    spawnImpl: () => {
      spawns += 1;
      const child = Object.assign(new EventEmitter(), { unref() {} });
      queueMicrotask(() => child.emit('error', Object.assign(new Error('spawn mixdogd ENOENT'), { code: 'ENOENT' })));
      return child;
    },
    ensure: (options) => options.launch(),
  });
  for (let i = 0; i < 3; i += 1) {
    const error = await resolve().catch((thrown) => thrown);
    assert.equal(error.name, 'CoreLaunchRefused');
    assert.equal(error.coreLaunchFailed, undefined);
  }
  assert.equal(spawns, 0, 'nothing was spawned');
  assert.equal(reports.confirmed(), null, 'never a confirmed failure, however often it is refused');
  assert.equal(reports.current().updating, true);
  assert.deepEqual(heard, [true], 'told once');
  launches.reopen();
  await resolve().catch(() => {});
  assert.equal(spawns, 1);
  assert.equal(reports.current().updating, false, 'the install did not go ahead: the wait is the core’s again');
});

test('a core seen serving restarts what gave up on it before it served: every serving listener is told, by an attempt or the recovery watch', () => {
  const reports = new BootReports();
  let told = 0;
  const stop = reports.onServing(() => {
    told += 1;
  });
  reports.onServing(() => {
    throw new Error('a listener of its own');
  });
  reports.attempt().succeeded();
  assert.equal(told, 1);
  reports.recovered();
  assert.equal(told, 2, 'a listener that throws does not stop the others');
  stop();
  reports.recovered();
  assert.equal(told, 2);
});

// The core writes an owner it could not prove as `{kind: 'undecidable', pid, image, commandLine, startTime}`, with no `releasable`
// field: the card offered "Stop it and continue", and its action ended a process that may not be Mixdog's instead of releasing it.
test('an owner the core could not prove, as the core writes it, is released through the core and never ended', async (context) => {
  const root = mkdtempSync(join(tmpdir(), 'local-core-'));
  context.after(() => rmSync(root, { recursive: true, force: true }));
  writeFileSync(
    join(root, 'daemon.json'),
    JSON.stringify({
      pid: process.pid,
      core: {
        state: 'blocked',
        blocked: {
          kind: 'undecidable',
          pid: 4321,
          image: 'C:\\tools\\node.exe',
          commandLine: 'node x.js',
          startTime: '1795517611302',
        },
        control: { port: 7070 },
      },
      endpoints: { session: { token: 'core-token' } },
    })
  );
  const requests = [];
  const ended = [];
  const reports = new BootReports({
    resolveBlock: ({ block, access }) =>
      resolveCoreBlock(block, access, {
        fetchImpl: async (url, init = {}) => {
          const path = new URL(url).pathname;
          requests.push([path, init.method ?? 'GET', init.headers.authorization]);
          const body = path === '/mgmt/status' ? { blocked: { pid: 4321, confirmToken: 'ct' } } : {};
          return new Response(JSON.stringify(body), { status: 200 });
        },
        endProcess: (pid) => {
          ended.push(pid);
          return true;
        },
      }),
  });
  const error = await resolveLocalCore({
    runtimeRoot: root,
    bin: 'mixdogd',
    environmentReady: async () => {},
    reports,
    ensure: (options) => ensureCore({ ...options, sleep: async () => {} }),
  })().catch((thrown) => thrown);
  assert.equal(error.coreBlocked?.releasable, true);
  assert.equal(reports.current().failure.blocked.releasable, true, 'the card offers to continue past it');
  reports.retry();
  await tick();
  await tick();
  assert.deepEqual(requests, [
    ['/mgmt/status', 'GET', 'Bearer core-token'],
    ['/mgmt/release', 'POST', 'Bearer core-token'],
  ]);
  assert.deepEqual(ended, [], 'a process that may not be Mixdog is never ended');
});

// On the first start after 1.4.5 main's link asked the earlier daemon to step aside and started the core; a window's attempt that
// then saw only the core blocked on that daemon knew nothing of the answer: a block card over the wait, whose action killed the
// draining daemon. Two attempts that both read the daemon's file asked it twice.
test("every attempt shares what the earlier daemon answered: it is asked once, and an attempt that sees only the core blocked on it waits with the others or acts through the daemon's endpoint", async () => {
  const legacy = {
    state: 'legacy',
    rpcPort: null,
    blocked: null,
    pid: 41,
    controlPort: null,
    token: 'legacy-token',
    sessionPort: 4242,
    rebuild: null,
  };
  const blockedOn41 = {
    state: 'blocked',
    rpcPort: null,
    blocked: { kind: 'waitExit', pid: 41 },
    pid: 42,
    controlPort: 7070,
    token: 'core-token',
    sessionPort: null,
    rebuild: null,
  };
  const serving = { ...blockedOn41, state: 'serving', rpcPort: 6060, blocked: null };
  const run = async (accepted) => {
    const reports = new BootReports();
    const asked = [];
    let answer;
    const answered = new Promise((resolve) => {
      answer = resolve;
    });
    let clock = 0;
    let launched = false;
    const resolve = resolveLocalCore({
      runtimeRoot: 'unused',
      bin: 'mixdogd',
      environmentReady: async () => {},
      reports,
      retireLegacy: (discovery) => {
        asked.push(discovery.pid);
        return answered;
      },
      ensure: (options) =>
        ensureCore({
          ...options,
          readDiscovery: async () => (!launched ? legacy : clock < 5_000 ? blockedOn41 : serving),
          launch: async () => {
            launched = true;
          },
          sleep: async (ms) => {
            clock += ms;
            await new Promise((done) => setImmediate(done));
          },
          now: () => clock,
          runs: () => true,
          ping: async () => ({ answered: true, stalledMs: 0 }),
        }),
    });
    const first = [resolve().catch((error) => error), resolve().catch((error) => error)];
    await tick();
    answer({ accepted, status: accepted ? 200 : 409, error: accepted ? null : 'a turn is running' });
    while (!launched) await tick();
    // A window opens now: its attempt reads only the core blocked on the daemon.
    const late = resolve().catch((error) => error);
    return { outcomes: await Promise.all([...first, late]), asked, reports };
  };
  const agreed = await run(true);
  assert.deepEqual(agreed.asked, [41], 'asked once');
  for (const outcome of agreed.outcomes)
    assert.equal(outcome.coreBlocked, undefined, 'no attempt shows a block: each waits for the daemon to close');
  assert.equal(agreed.reports.confirmed(), null);
  const refused = await run(false);
  assert.deepEqual(refused.asked, [41]);
  for (const outcome of refused.outcomes)
    assert.deepEqual(
      outcome.coreBlockedAccess?.legacy,
      { port: 4242, token: 'legacy-token' },
      'each stops it through its own endpoint'
    );
  assert.equal(refused.reports.current().failure.blocked.legacy, true);
});

test('the release asks the blocked core with the limit its other asks have, and releases nothing on a status it did not answer', async () => {
  const asked = [];
  const answering =
    (status) =>
    async (url, init = {}) => {
      const path = new URL(url).pathname;
      asked.push([path, init.signal instanceof AbortSignal]);
      return new Response(JSON.stringify(path === '/mgmt/status' ? { blocked: { pid: 41, confirmToken: 'ct' } } : {}), {
        status,
      });
    };
  const owner = {
    pid: 41,
    kind: 'undecidable',
    image: null,
    commandLine: null,
    releasable: true,
    legacy: false,
    retire: null,
  };
  const access = { core: { controlPort: 7070, token: 'core-token' }, legacy: null };
  const never = () => assert.fail('an owner the core could not prove is never ended');
  await assert.rejects(
    resolveCoreBlock(owner, access, { fetchImpl: answering(401), endProcess: never }),
    /did not say what it waits on \(HTTP 401\)/
  );
  assert.deepEqual(asked, [['/mgmt/status', true]]);
  asked.length = 0;
  await resolveCoreBlock(owner, access, { fetchImpl: answering(200), endProcess: never });
  assert.deepEqual(asked, [
    ['/mgmt/status', true],
    ['/mgmt/release', true],
  ]);
});
