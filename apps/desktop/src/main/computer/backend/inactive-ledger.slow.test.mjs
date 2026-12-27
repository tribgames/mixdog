import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { mkdtemp, rm, writeFile } from 'node:fs/promises';
import { join } from 'node:path';
import { tmpdir } from 'node:os';
import test from 'node:test';
import { settleElevatedLedger } from './worker-pool.ts';
import {
  createInactiveLedgerRegistry,
  processIdentityGone,
  readProcessStartTicks,
} from './inactive-ledger-registry.ts';

test('an elevated ledger is recovered at once only when its worker is known stopped', () => {
  const recovered = [];
  const held = [];
  settleElevatedLedger(
    false,
    'a',
    (p) => recovered.push(p),
    (p) => held.push(p)
  );
  assert.deepEqual({ recovered, held }, { recovered: [], held: ['a'] });
  settleElevatedLedger(
    true,
    'b',
    (p) => recovered.push(p),
    (p) => held.push(p)
  );
  assert.deepEqual({ recovered, held }, { recovered: ['b'], held: ['a'] });
});

test('a held ledger is promoted only after its exact process is verified gone', {
  skip: process.platform !== 'win32',
}, async () => {
  const directory = await mkdtemp(join(tmpdir(), 'mixdog-ledger-registry-'));
  const child = spawn(process.execPath, ['-e', 'setInterval(() => {}, 1000)'], { stdio: 'ignore' });
  // Listen before any await: 'spawn' fires on a later tick and is not replayed.
  const spawned = new Promise((resolve) => child.once('spawn', resolve));
  try {
    const ledger = join(directory, 'held.ledger');
    await writeFile(ledger, '');
    await spawned;
    const startTicks = await readProcessStartTicks(child.pid);
    assert.match(String(startTicks), /^\d+$/);
    const identity = { pid: child.pid, startTicks };
    const registry = createInactiveLedgerRegistry();
    registry.exited(join(directory, 'missing.ledger'));
    registry.hold(ledger, identity);

    // Alive: the real verification refuses; the ledger stays held.
    assert.equal(await processIdentityGone(identity), false);
    assert.equal(await registry.promoteGone(), false);
    assert.deepEqual(registry.recoverable(), []);

    // Same PID, different start time (a reused PID): not the same process.
    assert.equal(await processIdentityGone({ pid: child.pid, startTicks: String(BigInt(startTicks) + 1n) }), true);

    // No identity was ever captured: unverifiable, so it never promotes.
    const unknown = join(directory, 'unknown.ledger');
    await writeFile(unknown, '');
    registry.hold(unknown);
    assert.equal(await registry.promoteGone(), false);

    // Gone: the exact process has exited.
    const exited = new Promise((resolve) => child.once('exit', resolve));
    child.kill();
    await exited;
    assert.equal(await processIdentityGone(identity), true);
    assert.equal(await registry.promoteGone(), false, 'the identity-less ledger still blocks');
    assert.deepEqual(registry.recoverable(), [ledger]);
    registry.forget(unknown);
    assert.equal(await registry.promoteGone(), true);
    registry.forget(ledger);
    assert.deepEqual(registry.recoverable(), []);

    // An unanswerable query is never treated as gone.
    assert.equal(
      await processIdentityGone(identity, async () => {
        throw new Error('query failed');
      }),
      false
    );
  } finally {
    child.kill();
    await rm(directory, { recursive: true, force: true });
  }
});
