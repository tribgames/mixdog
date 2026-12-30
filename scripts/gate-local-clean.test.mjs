import assert from 'node:assert/strict';
import { execFileSync, spawnSync } from 'node:child_process';
import { once } from 'node:events';
import { existsSync, rmSync } from 'node:fs';
import { mkdir, mkdtemp, readFile, rm, writeFile } from 'node:fs/promises';
import { createServer } from 'node:net';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import test from 'node:test';

import {
  isProcessAlive,
  markGateWorktree,
  parseGateWorktreeName,
  pruneStaleGateWorktrees,
  readGateWorktreeOwner,
  runCleanLocalGate,
} from './gate-local-clean.mjs';
import { findGatePass, gatePassFilePath } from './lib/gate-pass-record.mjs';

const SHA_A = 'aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa';

test('runCleanLocalGate stops child process trees and waits for their exit before removing the worktree on abort', async (t) => {
  const dir = await mkdtemp(join(tmpdir(), 'mixdog-gate-clean-abort-'));
  const controller = new AbortController();
  let runPromise = null;
  // The grandchild ends with its connection to this server and the child with the grandchild, so neither outlives the
  // test when the run under test leaves them.
  const links = [];
  const server = createServer((link) => {
    link.on('error', () => {});
    links.push(link);
  });
  t.after(async () => {
    controller.abort();
    const closed = new Promise((done) => server.close(done));
    for (const link of links) link.end();
    await closed;
    await runPromise?.catch(() => {});
    await rm(dir, { recursive: true, force: true });
  });
  server.listen(0, '127.0.0.1');
  await once(server, 'listening');
  const ready = once(server, 'connection').then(async ([link]) => Number(String((await once(link, 'data'))[0])));
  const gitCommonDir = join(dir, 'repo', '.git');
  const repoRoot = join(dir, 'repo');
  const worktreeDir = join(dir, 'wt-abort');
  await mkdir(gitCommonDir, { recursive: true });
  await mkdir(worktreeDir, { recursive: true });

  // Child spawns a grandchild holding an open file handle inside worktreeDir;
  // on Windows, worktreeDir cannot be deleted while the grandchild is still alive.
  const childScript = join(dir, 'hold-tree.mjs');
  const grandchildScript = join(dir, 'hold-lock.mjs');
  await writeFile(
    grandchildScript,
    [
      "import { openSync } from 'node:fs';",
      "import { connect } from 'node:net';",
      "import { join } from 'node:path';",
      'const [wt, port] = process.argv.slice(2);',
      "openSync(join(wt, 'held.lock'), 'w');",
      "const link = connect({ port: Number(port), host: '127.0.0.1', allowHalfOpen: true });",
      'link.write(String(process.pid));',
      "for (const event of ['end', 'error', 'close']) link.on(event, () => process.exit());",
      'link.resume();',
    ].join('\n')
  );
  await writeFile(
    childScript,
    [
      "import { spawn } from 'node:child_process';",
      'const [grandchildPath, wt, port] = process.argv.slice(2);',
      // Windows ends a Node child with its parent unless it is detached, which would hide a tree left running.
      'const options = { stdio: "ignore", windowsHide: true, detached: process.platform === "win32" };',
      'const grandchild = spawn(process.execPath, [grandchildPath, wt, port], options);',
      'setInterval(() => { if (grandchild.exitCode !== null) process.exit(0); }, 50);',
    ].join('\n')
  );

  const order = [];
  let copyCalled = false;
  let gateCalled = false;

  runPromise = runCleanLocalGate({
    commit: 'HEAD',
    worktreeDir,
    repoRoot,
    gitCommonDir,
    abortSignal: controller.signal,
    gitRunner: (args) => {
      if (args[0] === 'rev-parse') return `${SHA_A}\n`;
      if (args[0] === 'log') return '1796500000\n';
      return '';
    },
    statFile: () => ({ mtimeMs: 1_796_500_500_000 }),
    copyFile: () => {
      copyCalled = true;
    },
    runInstall: async (installDir, { spawnTracked }) => {
      if (installDir !== '.') return { dir: installDir, code: 0, output: '' };
      const args = [childScript, grandchildScript, worktreeDir, String(server.address().port)];
      const res = await spawnTracked(process.execPath, args, {
        cwd: worktreeDir,
        stdio: ['ignore', 'pipe', 'pipe'],
      });
      order.push('child-exited');
      return { dir: installDir, ...res };
    },
    runGate: async () => {
      gateCalled = true;
      return { code: 0, output: '' };
    },
    cleanup: ({ worktreePath }) => {
      order.push('cleanup');
      // Synchronous delete without retries: fails with EBUSY on Windows if grandchild still holds held.lock.
      rmSync(worktreePath, { recursive: true, force: false });
    },
    log: () => {},
  });

  const grandchildPid = await Promise.race([ready, runPromise.then(() => null)]);
  assert.ok(Number.isInteger(grandchildPid) && grandchildPid > 0);
  controller.abort();

  // runParallelInstalls throws because the killed child exited non-zero; swallow the expected abort error.
  await runPromise.catch(() => {});

  assert.equal(copyCalled, false, 'DLL copy must not run after abort');
  assert.equal(gateCalled, false, 'gate-local must not run after abort');
  assert.equal(findGatePass(gatePassFilePath(gitCommonDir), SHA_A), null, 'aborted run must not record a pass');
  assert.equal(existsSync(worktreeDir), false, 'worktree directory must be removed cleanly after child tree exit');
  assert.equal(order.indexOf('child-exited') >= 0, true, `expected child-exited in ${JSON.stringify(order)}`);
  assert.equal(order.indexOf('cleanup') >= 0, true, `expected cleanup in ${JSON.stringify(order)}`);
  assert.ok(
    order.indexOf('child-exited') < order.indexOf('cleanup'),
    `children must exit before cleanup runs (got ${JSON.stringify(order)})`
  );
  // Confirm grandchild process is gone too.
  assert.throws(() => process.kill(grandchildPid, 0), /ESRCH|EPERM/);
});

test('a failed run of a commit withdraws its earlier pass, so the next run does not skip on it', async (t) => {
  const dir = await mkdtemp(join(tmpdir(), 'mixdog-gate-fail-after-pass-'));
  t.after(() => rm(dir, { recursive: true, force: true }));
  const repoRoot = join(dir, 'repo');
  const gitCommonDir = join(repoRoot, '.git');
  await mkdir(gitCommonDir, { recursive: true });
  const passFile = gatePassFilePath(gitCommonDir);
  const gitRunner = (args) => {
    if (args[0] === 'rev-parse') return `${SHA_A}\n`;
    if (args[0] === 'log') return '1796500000\n';
    return '';
  };
  const gateRuns = [];
  const run = (options) =>
    runCleanLocalGate({
      commit: 'HEAD',
      worktreeDir: join(dir, 'wt'),
      repoRoot,
      gitCommonDir,
      gitRunner,
      checkCiPass: () => null,
      runInstall: async (installDir) => ({ dir: installDir, code: 0, output: '' }),
      cleanup: () => {},
      log: () => {},
      ...options,
    });
  const gate = (code) => async () => {
    gateRuns.push(code);
    return { code, output: '' };
  };

  assert.equal((await run({ runGate: gate(0) })).ok, true);
  assert.ok(findGatePass(passFile, SHA_A));
  assert.equal((await run({ force: true, runGate: gate(1) })).ok, false);
  assert.equal(findGatePass(passFile, SHA_A), null, 'the failure withdrew the pass');
  const after = await run({ runGate: gate(1) });
  assert.equal(after.skipped, undefined, 'the next run runs the suite');
  assert.equal(after.ok, false);
  assert.deepEqual(gateRuns, [0, 1, 1]);

  // A run that ends before the gate (npm ci fails and throws, or a step throws) withdraws the pass as well.
  const failingInstall = async (installDir) => ({
    dir: installDir,
    code: installDir === '.' ? 1 : 0,
    output: 'npm ERR!',
  });
  const throwingGate = async () => {
    throw new Error('gate crashed');
  };
  for (const failing of [{ runInstall: failingInstall }, { runGate: throwingGate }]) {
    assert.equal((await run({ runGate: gate(0) })).ok, true);
    assert.ok(findGatePass(passFile, SHA_A));
    await assert.rejects(run({ force: true, ...failing }));
    assert.equal(findGatePass(passFile, SHA_A), null, 'the interrupted run withdrew the pass');
    gateRuns.length = 0;
    const next = await run({ runGate: gate(1) });
    assert.equal(next.skipped, undefined, 'the next run runs the suite');
    assert.deepEqual(gateRuns, [1]);
  }
});

test('a lock left empty or cut short by an ended writer does not block the next run', async (t) => {
  const dir = await mkdtemp(join(tmpdir(), 'mixdog-gate-lock-'));
  t.after(() => rm(dir, { recursive: true, force: true }));
  const repoRoot = join(dir, 'repo');
  const gitCommonDir = join(repoRoot, '.git');
  await mkdir(gitCommonDir, { recursive: true });
  const passFile = gatePassFilePath(gitCommonDir);
  const record = new URL('./lib/gate-pass-record.mjs', import.meta.url).href;
  for (const left of ['', `{"pid":${process.pid}`.slice(0, 9)]) {
    await writeFile(`${passFile}.lock`, left);
    // In a process of its own: a lock nobody reclaims would hold it forever, and the timeout only ends that failure.
    const child = spawnSync(
      process.execPath,
      [
        '--input-type=module',
        '-e',
        `const { beginGateRun, endGateRun } = await import(${JSON.stringify(record)}); const id = beginGateRun(${JSON.stringify(passFile)}, '${SHA_A}'); console.log(JSON.stringify(endGateRun(${JSON.stringify(passFile)}, id, { passed: true })));`,
      ],
      { encoding: 'utf8', timeout: 60_000, windowsHide: true }
    );
    assert.equal(child.status, 0, `left ${JSON.stringify(left)}: ${child.error?.message ?? child.stderr}`);
    assert.deepEqual(JSON.parse(child.stdout), { recorded: true });
    assert.equal(existsSync(`${passFile}.lock`), false);
  }
  // A run in this process goes through the same reclaimed lock.
  await writeFile(`${passFile}.lock`, '');
  const result = await runCleanLocalGate({
    commit: 'HEAD',
    force: true,
    worktreeDir: join(dir, 'wt'),
    repoRoot,
    gitCommonDir,
    gitRunner: (args) => (args[0] === 'rev-parse' ? `${SHA_A}\n` : args[0] === 'log' ? '1796500000\n' : ''),
    checkCiPass: () => null,
    runInstall: async (installDir) => ({ dir: installDir, code: 0, output: '' }),
    runGate: async () => ({ code: 0, output: '' }),
    cleanup: () => {},
    log: () => {},
  });
  assert.equal(result.ok, true);
  assert.ok(findGatePass(passFile, SHA_A));
});

test('a pass record that cannot be read stops the run; one that is not a record is replaced', async (t) => {
  const dir = await mkdtemp(join(tmpdir(), 'mixdog-gate-unreadable-'));
  t.after(() => rm(dir, { recursive: true, force: true }));
  const repoRoot = join(dir, 'repo');
  const gitCommonDir = join(repoRoot, '.git');
  await mkdir(gitCommonDir, { recursive: true });
  const passFile = gatePassFilePath(gitCommonDir);
  let gateCalls = 0;
  const run = () =>
    runCleanLocalGate({
      commit: 'HEAD',
      force: true,
      worktreeDir: join(dir, 'wt'),
      repoRoot,
      gitCommonDir,
      gitRunner: (args) => (args[0] === 'rev-parse' ? `${SHA_A}\n` : args[0] === 'log' ? '1796500000\n' : ''),
      checkCiPass: () => null,
      runInstall: async (installDir) => ({ dir: installDir, code: 0, output: '' }),
      runGate: async () => {
        gateCalls += 1;
        return { code: 1, output: '' };
      },
      cleanup: () => {},
      log: () => {},
    });

  // Unreadable (here a folder where the record belongs): the run stops before anything else, the record untouched.
  await mkdir(passFile);
  await writeFile(join(passFile, 'held'), 'x');
  await assert.rejects(run(), /cannot be read/);
  assert.equal(gateCalls, 0);
  assert.equal(await readFile(join(passFile, 'held'), 'utf8'), 'x');
  await rm(passFile, { recursive: true });

  // Bytes that are not a record: replaced, so what they held is known to be gone, and the run goes on.
  await writeFile(passFile, `{"passes":{"${SHA_A}":{"passedAt":"2026-12-01T00:00:00.000Z"}}`);
  assert.equal((await run()).ok, false);
  assert.equal(gateCalls, 1);
  assert.deepEqual(JSON.parse(await readFile(passFile, 'utf8')).passes, {});
});

test('pruneStaleGateWorktrees removes only a clean, unlocked worktree an ended gate run of this repository made', async (t) => {
  // Spawn a real short-lived process to verify OS-level isProcessAlive on both live and dead PIDs.
  const deadChild = spawnSync(process.execPath, ['-e', '0'], { windowsHide: true });
  assert.ok(Number.isInteger(deadChild.pid) && deadChild.pid > 0);
  assert.equal(isProcessAlive(process.pid), true);
  assert.equal(isProcessAlive(deadChild.pid), false);

  assert.deepEqual(parseGateWorktreeName('.mixdog-gate-worktree-d4df4f3-12345-a1b2c3'), { pid: 12345 });
  assert.equal(parseGateWorktreeName('.mixdog-gate-worktree-manual'), null);
  assert.equal(parseGateWorktreeName('mixdog-feature'), null);

  const parent = await mkdtemp(join(tmpdir(), 'mixdog-gate-prune-test-'));
  t.after(() => rm(parent, { recursive: true, force: true }));
  const git = (args, cwd) =>
    execFileSync('git', ['-c', 'user.name=t', '-c', 'user.email=t@t', ...args], {
      cwd,
      encoding: 'utf8',
      windowsHide: true,
      stdio: ['ignore', 'pipe', 'pipe'],
    });
  const repo = async (name) => {
    const root = join(parent, name);
    await mkdir(root);
    git(['init', '-q'], root);
    await writeFile(join(root, 'tracked.txt'), 'x');
    git(['add', '-A'], root);
    git(['commit', '-qm', 'base'], root);
    return root;
  };
  const mainCheckoutRoot = await repo('mixdog');
  const otherRepo = await repo('other');
  const deadPid = 999_991;
  const livePid = 999_992;
  const worktree = (name, { root = mainCheckoutRoot, pid = deadPid, mark = true } = {}) => {
    const path = join(parent, name);
    git(['worktree', 'add', '-q', '--detach', path, 'HEAD'], root);
    if (mark) markGateWorktree({ worktreePath: path, pid });
    return path;
  };

  const stale = worktree(`.mixdog-gate-worktree-aaaaaaa-${deadPid}-111111`);
  const live = worktree(`.mixdog-gate-worktree-bbbbbbb-${livePid}-222222`, { pid: livePid });
  const locked = worktree(`.mixdog-gate-worktree-ccccccc-${deadPid}-333333`);
  git(['worktree', 'lock', locked], mainCheckoutRoot);
  const changed = worktree(`.mixdog-gate-worktree-ddddddd-${deadPid}-444444`);
  await writeFile(join(changed, 'kept-for-investigation.log'), 'why it failed');
  const unmarked = worktree(`.mixdog-gate-worktree-eeeeeee-${deadPid}-555555`, { mark: false });
  const refused = worktree(`.mixdog-gate-worktree-fffffff-${deadPid}-666666`);
  const current = worktree(`.mixdog-gate-worktree-1111111-${deadPid}-777777`);
  const otherRepos = worktree(`.mixdog-gate-worktree-2222222-${deadPid}-888888`, { root: otherRepo });
  const unregistered = join(parent, `.mixdog-gate-worktree-3333333-${deadPid}-999999`);
  await mkdir(unregistered);
  await writeFile(join(unregistered, 'notes.txt'), 'not a worktree');

  const removeCalls = [];
  const logs = [];
  const result = pruneStaleGateWorktrees({
    repoRoot: mainCheckoutRoot,
    mainCheckoutRoot,
    currentWorktreePath: current,
    gitRunner: (args, cwd) => {
      if (args[0] === 'worktree' && args[1] === 'remove') {
        removeCalls.push(args);
        if (args.includes(refused)) throw new Error('git refused');
      }
      return git(args, cwd);
    },
    isPidAlive: (pid) => pid === livePid,
    log: (line) => logs.push(line),
  });

  assert.deepEqual(
    result.removed.map((entry) => entry.path),
    [stale]
  );
  assert.deepEqual(
    result.failed.map((entry) => entry.path),
    [refused]
  );
  assert.deepEqual(
    result.kept.map((entry) => [entry.path, entry.reason]).sort(),
    [
      [changed, 'it has changes'],
      [live, `its gate run (pid ${livePid}) is still running`],
      [locked, 'it is locked'],
      [unmarked, 'no record that a gate run made it'],
    ].sort()
  );
  assert.ok(
    removeCalls.every((args) => !args.includes('--force')),
    'git is never told to remove what it would refuse'
  );
  assert.equal(existsSync(stale), false);
  for (const path of [live, locked, changed, unmarked, refused, current, otherRepos, unregistered]) {
    assert.equal(existsSync(path), true, path);
  }
  assert.equal(await readFile(join(changed, 'kept-for-investigation.log'), 'utf8'), 'why it failed');
  assert.equal(await readFile(join(unregistered, 'notes.txt'), 'utf8'), 'not a worktree');
  for (const path of [live, locked, changed, unmarked, refused]) {
    assert.ok(
      logs.some((line) => line.includes(path)),
      `${path} is reported`
    );
  }

  // A gate run marks the worktree it makes; once that run has ended, the next run's sweep removes it.
  const madePath = join(parent, `.mixdog-gate-worktree-4444444-${process.pid}-aaaaaa`);
  const commitSha = git(['rev-parse', 'HEAD'], mainCheckoutRoot).trim();
  const made = await runCleanLocalGate({
    commit: 'HEAD',
    worktreeDir: madePath,
    repoRoot: mainCheckoutRoot,
    gitCommonDir: join(mainCheckoutRoot, '.git'),
    gitRunner: (args, cwd) => (args[0] === 'log' ? '1796500000\n' : git(args, cwd)),
    checkCiPass: () => null,
    statFile: () => null,
    isPidAlive: (pid) => pid === livePid,
    runInstall: async (installDir) => ({ dir: installDir, code: 0, output: '' }),
    runGate: async () => ({ code: 1, output: '' }),
    cleanup: () => {},
    log: () => {},
  });
  assert.equal(made.commitSha, commitSha);
  assert.deepEqual(readGateWorktreeOwner(madePath), { pid: process.pid, worktree: resolve(madePath) });
  const next = pruneStaleGateWorktrees({
    repoRoot: mainCheckoutRoot,
    mainCheckoutRoot,
    gitRunner: git,
    isPidAlive: (pid) => pid === livePid,
    log: () => {},
  });
  assert.ok(next.removed.some((entry) => entry.path === madePath));
  assert.equal(existsSync(madePath), false);
});
