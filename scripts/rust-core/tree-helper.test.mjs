// The tree helper (scripts/rust-core/tree-helper) driven on its own: signals sent to it, descendants that left its group,
// what its result record says, and a reader meeting a partial record. process-tree.test.mjs covers the library around it.
import assert from 'node:assert/strict';
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { helperTest } from './lib/tree-helper-gate.mjs';
import { endTree, runTree } from './lib/process-tree.mjs';
import { assertTreeEnded, leakGuard } from './lib/process-probe.mjs';

const test = helperTest();

const PROBE = new URL('./lib/process-probe.mjs', import.meta.url).href;
const WINDOWS = process.platform === 'win32';
// Every descendant a test starts expires by itself (leakGuard) for the case that the behaviour under test fails; a guard
// that fired leaves a marker that fails the test's check, so it never stands in for the end of the tree. macOS cannot find
// an escaped descendant, so there the one such descendant expires within seconds and is not checked.
const LIFE_MS = 90_000;

const NODE_HOLD = (dir, lifeMs, extra = '') => `${extra}${leakGuard(dir, lifeMs)} setInterval(() => {}, 1000)`;

// The directory of a test and the recorded members (pid with the start time first seen); `track(child)` registers a started
// helper, which the last resort asks to end its tree when the behaviour under test failed and left the run half-ended.
async function withDir(body) {
  const dir = mkdtempSync(join(tmpdir(), 'tree-helper-'));
  const tracked = [];
  const members = () => JSON.parse(readFileSync(join(dir, 'pids.json'), 'utf8'));
  const failures = [];
  try {
    await body(dir, members, (child) => tracked.push(child));
  } finally {
    for (const child of tracked) await endTree(child).catch((error) => failures.push(error.message));
    rmSync(dir, { recursive: true, force: true });
  }
  // After the finally block, so a failure of the body is never replaced by this one.
  if (failures.length) throw new Error(`last-resort end of a tracked helper failed: ${failures.join('; ')}`);
}

test('a program that exits leaving eight members in its group: every one is gone when the run returns', () =>
  withDir(async (dir, members, track) => {
    const script = join(dir, 'many.mjs');
    writeFileSync(
      script,
      `import { spawn } from 'node:child_process';
import { writeFileSync } from 'node:fs';
import { startTimeOf } from ${JSON.stringify(PROBE)};
const kids = Array.from({ length: 8 }, () => spawn(process.execPath, ['-e', ${JSON.stringify(NODE_HOLD(dir, LIFE_MS))}], { stdio: 'ignore', detached: ${WINDOWS}, windowsHide: true }));
writeFileSync(${JSON.stringify(join(dir, 'pids.json'))}, JSON.stringify(await Promise.all([process.pid, ...kids.map((k) => k.pid)].map(async (pid) => ({ pid, start: await startTimeOf(pid) })))));
process.exit(0);
`
    );
    const done = await runTree(process.execPath, [script], {
      label: 'eight members lane',
      cwd: dir,
      deadlineMs: 60_000,
      onSpawn: track,
    });
    assert.equal(done.status, 0);
    assert.equal(members().length, 9);
    await assertTreeEnded(dir, members());
  }));
