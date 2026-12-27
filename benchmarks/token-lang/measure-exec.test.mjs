import assert from 'node:assert/strict';
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';
import { assertTreeGone } from '../../scripts/rust-core/lib/process-probe.mjs';
import { runTree, spawnTree } from '../../scripts/rust-core/lib/process-tree.mjs';

const PROBE = fileURLToPath(new URL('../../scripts/rust-core/lib/process-probe.mjs', import.meta.url));
import { execInputTokens } from './measure-exec.mjs';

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

test('at the deadline the exec and everything it started are gone, on a real process tree', async () => {
  const dir = mkdtempSync(join(tmpdir(), 'measure-exec-tree-'));
  const previous = process.env.NODE_OPTIONS;
  try {
    // `node exec --json ...` stands for mixdogd: the preload starts a grandchild, records both pids and blocks, which is a hung core with a tool process under it.
    const preload = join(dir, 'hang.cjs').replaceAll('\\', '/');
    writeFileSync(
      preload,
      `delete process.env.NODE_OPTIONS;\nconst { startTimeOfSync } = require(${JSON.stringify(PROBE)});\nconst gc = require('node:child_process').spawn(process.execPath, ['-e', 'setInterval(() => {}, 1000)'], { stdio: 'ignore', detached: process.platform === 'win32' });\nrequire('node:fs').writeFileSync(${JSON.stringify(join(dir, 'pids.json').replaceAll('\\', '/'))}, JSON.stringify([process.pid, gc.pid].map((pid) => ({ pid, start: startTimeOfSync(pid) }))));\nrequire('node:fs').writeSync(1, 'ready\\n');\nAtomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0);\n`
    );
    process.env.NODE_OPTIONS = `--require "${preload}"`;
    await assert.rejects(
      execInputTokens({
        bin: process.execPath,
        provider: 'x',
        model: 'm',
        text: 't',
        cwd: dir,
        deadlineMs: 200,
        deadlineAfter: (child) => childReady(child, 'the hung exec writing its pids'),
        spawnImpl: spawnTree,
      }),
      /did not finish within 200ms and was ended/
    );
    const members = JSON.parse(readFileSync(join(dir, 'pids.json'), 'utf8'));
    assert.equal(members.length, 2);
    await assertTreeGone(members);
  } finally {
    if (previous === undefined) delete process.env.NODE_OPTIONS;
    else process.env.NODE_OPTIONS = previous;
    // Nothing to end here: the tree belongs to the helper (job object / process group), which ended it with the run.
    rmSync(dir, { recursive: true, force: true });
  }
});
test('the command fails when a selected model fails, and leaves results.json as it was', async () => {
  const results = new URL('./results/results.json', import.meta.url);
  const before = readFileSync(results, 'utf8');
  // node is the "mixdogd" here: `node exec --json ...` exits 1, which is a failed measurement of the selected model.
  const run = await runTree(
    process.execPath,
    [
      fileURLToPath(new URL('./measure-exec.mjs', import.meta.url)),
      '--mixdogd',
      process.execPath,
      '--models',
      'kimi',
      '--n',
      '1',
    ],
    { label: 'measure-exec with a failing exec', deadlineMs: 60_000 }
  );
  assert.notEqual(run.status, 0);
  assert.match(run.stderr, /FAILED: Kimi K3/);
  assert.match(run.stderr, /measurement failed for: Kimi K3/);
  assert.equal(readFileSync(results, 'utf8'), before);
});
