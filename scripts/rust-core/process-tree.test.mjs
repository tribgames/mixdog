import assert from 'node:assert/strict';
import { spawn, spawnSync } from 'node:child_process';
import { copyFileSync, mkdtempSync, readFileSync, rmSync, symlinkSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { helperTest } from './lib/tree-helper-gate.mjs';
import { endTree, helperPath, runTree } from './lib/process-tree.mjs';
import { assertTreeEnded, leakGuard, startTimeOf } from './lib/process-probe.mjs';

const test = helperTest();

const PROCESS_TREE = new URL('./lib/process-tree.mjs', import.meta.url).href;
const PROBE = new URL('./lib/process-probe.mjs', import.meta.url).href;
const WINDOWS = process.platform === 'win32';

// A child that has not exited by now is hung: the wait fails with a message instead of waiting on.
const exitOf = (child) =>
  new Promise((resolveExit, reject) => {
    if (child.exitCode !== null || child.signalCode !== null) return resolveExit();
    const timer = setTimeout(() => reject(new Error(`child pid ${child.pid} did not exit within 30000ms`)), 30_000);
    child.once('exit', () => {
      clearTimeout(timer);
      resolveExit();
    });
  });

// Removes a directory holding a copied executable whose process has already exited. EBUSY there is a sharing violation from
// another program's open handle on the fresh copy (such as a scanner), not the ended process: an image still mapped answers EPERM.
// Node retries EBUSY with a linear backoff for exactly this.
const removeCopiedExe = (dir) => rmSync(dir, { recursive: true, force: true, maxRetries: 10 });

const childReady = (child, what) =>
  new Promise((resolveReady, reject) => {
    let text = '';
    const done = (fn, value) => {
      clearTimeout(timer);
      child.stdout.off('data', onData);
      child.off('close', onClose);
      child.off('error', onError);
      fn(value);
    };
    const onData = (chunk) => {
      text += chunk;
      if (text.includes('ready')) done(resolveReady);
    };
    const onClose = () => done(reject, new Error(`${what}: child closed before signalling ready`));
    const onError = (error) => done(reject, error);
    const timer = setTimeout(() => done(reject, new Error(`${what} did not happen within 60000ms`)), 60_000);
    child.stdout.on('data', onData);
    child.once('close', onClose);
    child.once('error', onError);
  });

// How long a fixture lives when nothing ends it (the leak guard; see leakGuard: a guard that fires fails the test).
const LIFE_MS = 90_000;

// On Windows the grandchild is `detached`: otherwise it would end with its Node parent, which hides a tree that is not ended.
const treeScript = (dir, { out, after }) => `import { spawn } from 'node:child_process';
import { writeFileSync } from 'node:fs';
import { startTimeOf } from ${JSON.stringify(PROBE)};
${leakGuard(dir, LIFE_MS)}
const gc = spawn(process.execPath, ['-e', ${JSON.stringify(`${leakGuard(dir, LIFE_MS)} setInterval(() => {}, 1000)`)}], { stdio: ['ignore', ${JSON.stringify(out)}, ${JSON.stringify(out)}], detached: ${WINDOWS}, windowsHide: true });
const members = [process.pid, gc.pid];
writeFileSync(${JSON.stringify(join(dir, 'pids.json'))}, JSON.stringify(await Promise.all(members.map(async (pid) => ({ pid, start: await startTimeOf(pid) })))));
${after}
`;

// The directory and the recorded members of a test. Nothing is signalled to clean up: the run's tree is owned by its helper
// (job object / process group). `track(child)` registers a started helper: when the behaviour under test fails and leaves
// the run half-ended, the last resort is to ask that very helper to end its tree (never a kill by a looked-up number).
async function withTree(body) {
  const dir = mkdtempSync(join(tmpdir(), 'process-tree-'));
  const extra = [];
  const tracked = [];
  const members = () => {
    try {
      return [...JSON.parse(readFileSync(join(dir, 'pids.json'), 'utf8')), ...extra];
    } catch {
      return extra;
    }
  };
  const failures = [];
  try {
    await body(
      dir,
      members,
      (record) => extra.push(record),
      (child) => tracked.push(child)
    );
  } finally {
    for (const child of tracked) await endTree(child).catch((error) => failures.push(error.message));
    rmSync(dir, { recursive: true, force: true });
  }
  // After the finally block, so a failure of the body is never replaced by this one.
  if (failures.length) throw new Error(`last-resort end of a tracked helper failed: ${failures.join('; ')}`);
}
test('at the deadline the child and the grandchild it started are both gone', () =>
  withTree(async (dir, members, _remember, track) => {
    // The child is the hung process (it holds the event loop open, as a hung core does); the test returns at runTree's deadline.
    const script = join(dir, 'tree.mjs');
    writeFileSync(
      script,
      treeScript(dir, { out: 'ignore', after: "console.log('ready'); setInterval(() => {}, 1000);" })
    );
    await assert.rejects(
      runTree(process.execPath, [script], {
        label: 'lane x (filter y)',
        cwd: dir,
        deadlineMs: 200,
        deadlineAfter: (child) => childReady(child, 'the tree fixture writing its pids'),
        onSpawn: track,
      }),
      /lane x \(filter y\) did not finish within 200ms and was ended/
    );
    assert.equal(members().length, 2);
    await assertTreeEnded(dir, members());
  }));

// The former test "a descendant in its own session exits with its starter" is gone: its grandchild left by itself when its
// starter's stdin pipe closed, so it proved nothing about the helper. Escaped descendants are tested in tree-helper.test.mjs
// with one that depends on nothing.

test('a process outside the tree is not touched by ending it', () =>
  withTree(async (dir, members, _remember, track) => {
    // Neither started by runTree nor marked: what a pid reused after the parent's exit would be.
    const stranger = spawn(process.execPath, ['-e', 'setInterval(() => {}, 1000)'], {
      stdio: 'ignore',
      windowsHide: true,
    });
    try {
      const script = join(dir, 'tree.mjs');
      writeFileSync(
        script,
        treeScript(dir, { out: 'ignore', after: "console.log('ready'); setInterval(() => {}, 1000);" })
      );
      await assert.rejects(
        runTree(process.execPath, [script], {
          label: 'lane s',
          cwd: dir,
          deadlineMs: 200,
          deadlineAfter: (child) => childReady(child, 'the tree fixture writing its pids'),
          onSpawn: track,
        }),
        /did not finish within 200ms/
      );
      assert.equal(members().length, 2);
      await assertTreeEnded(dir, members());
      assert.equal(stranger.exitCode, null, 'the stranger is still running');
      assert.equal(stranger.kill(0), true);
    } finally {
      stranger.kill();
      await exitOf(stranger);
    }
  }));

test('when the Node process that started the tree is killed abruptly, nothing of the tree is left', () =>
  withTree(async (dir, members, remember) => {
    const middle = join(dir, 'middle.mjs');
    writeFileSync(
      middle,
      treeScript(dir, { out: 'inherit', after: "console.log('ready'); setInterval(() => {}, 1000);" })
    );
    const parentScript = join(dir, 'parent.mjs');
    writeFileSync(
      parentScript,
      `import { spawnTree } from ${JSON.stringify(PROCESS_TREE)};
import { startTimeOf } from ${JSON.stringify(PROBE)};
const child = spawnTree(process.execPath, [${JSON.stringify(middle)}], { stdio: ['ignore', 'inherit', 'inherit'] });
console.log(JSON.stringify({ helper: { pid: child.pid, start: await startTimeOf(child.pid) } }));
setInterval(() => {}, 1000);
`
    );
    const parent = spawn(process.execPath, [parentScript], { stdio: ['ignore', 'pipe', 'inherit'], windowsHide: true });
    let timer;
    try {
      const report = await new Promise((resolveReport, reject) => {
        timer = setTimeout(() => reject(new Error('the parent did not report its tree within 60000ms')), 60_000);
        let text = '';
        parent.stdout.on('data', (chunk) => {
          text += chunk;
          const line = text.split('\n').find((l) => l.startsWith('{'));
          if (line && text.includes('ready')) resolveReport(JSON.parse(line));
        });
        parent.once('exit', () => reject(new Error('the parent exited before it reported its tree')));
      });
      clearTimeout(timer);
      remember(report.helper);
      assert.equal(members().length, 3);
      const closed = new Promise((resolveClose, reject) => {
        timer = setTimeout(
          () =>
            reject(
              new Error(
                'the pipe held by the whole tree did not reach end-of-file within 60000ms of the parent being killed'
              )
            ),
          60_000
        );
        parent.once('close', resolveClose);
      });
      parent.kill('SIGKILL');
      await closed;
      clearTimeout(timer);
      await assertTreeEnded(dir, members());
    } finally {
      clearTimeout(timer);
      parent.kill('SIGKILL');
      await exitOf(parent);
    }
  }));

test('an aborted run ends its tree through the helper and rejects', () =>
  withTree(async (dir, members, _remember, track) => {
    const script = join(dir, 'abort.mjs');
    writeFileSync(
      script,
      treeScript(dir, { out: 'ignore', after: "console.log('ready'); setInterval(() => {}, 1000);" })
    );
    const controller = new AbortController();
    await assert.rejects(
      runTree(process.execPath, [script], {
        label: 'abort lane',
        cwd: dir,
        deadlineMs: 60_000,
        signal: controller.signal,
        onSpawn: (child) => {
          track(child);
          child.stdout.once('data', () => controller.abort());
        },
      }),
      { code: 'ABORT_ERR', message: /abort lane was aborted and its tree ended/ }
    );
    assert.equal(members().length, 2);
    await assertTreeEnded(dir, members());
    await assert.rejects(
      runTree(process.execPath, ['-e', '0'], { label: 'late', deadlineMs: 30_000, signal: controller.signal }),
      { code: 'ABORT_ERR' }
    );
  }));

test('a process is identified by its pid together with its start time: the same process answers the same value twice, none answers null', async () => {
  const sleeper = spawn(process.execPath, ['-e', 'setInterval(() => {}, 1000)'], {
    stdio: 'ignore',
    windowsHide: true,
  });
  try {
    // Two processes may share a start time (POSIX lstart has one-second resolution); the pair with the pid is what differs.
    const mine = await startTimeOf(sleeper.pid);
    assert.ok(mine);
    assert.equal(await startTimeOf(sleeper.pid), mine);
    assert.notDeepEqual({ pid: sleeper.pid, start: mine }, { pid: process.pid, start: await startTimeOf(process.pid) });
  } finally {
    sleeper.kill();
    await exitOf(sleeper);
  }
  assert.equal(await startTimeOf(sleeper.pid), null);
});

test('--end-inside ends a process only when it is verified inside the directory', async () => {
  const dir = mkdtempSync(join(tmpdir(), 'end-inside-'));
  const elsewhere = mkdtempSync(join(tmpdir(), 'end-inside-other-'));
  const exe = join(dir, WINDOWS ? 'inside.exe' : 'inside');
  // Linked on macOS: a new executable deleted during the check before its first start crashes the system's checker (syspolicyd),
  // and every other program then waiting for its own first start waits for ever.
  if (process.platform === 'darwin') symlinkSync(process.execPath, exe);
  else copyFileSync(process.execPath, exe);
  const inside = spawn(exe, ['-e', 'setInterval(() => {}, 1000)'], { stdio: 'ignore', windowsHide: true });
  const endInside = (where) =>
    spawnSync(helperPath(), ['--end-inside', where, String(inside.pid)], {
      encoding: 'utf8',
      timeout: 60_000,
      windowsHide: true,
    });
  try {
    const refused = endInside(elsewhere);
    // macOS has no verified handle: it answers 4 for every directory and ends nothing.
    assert.equal(refused.status, process.platform === 'darwin' ? 4 : 3, refused.stderr);
    assert.equal(inside.exitCode, null, 'a process outside the directory is not ended');
    const ended = endInside(dir);
    if (process.platform === 'darwin') {
      assert.equal(ended.status, 4, 'macOS reports and ends nothing');
      assert.equal(inside.exitCode, null);
    } else {
      assert.equal(ended.status, 0, ended.stderr);
      await exitOf(inside);
    }
  } finally {
    inside.kill();
    await exitOf(inside);
    removeCopiedExe(dir);
    rmSync(elsewhere, { recursive: true, force: true });
  }
});
