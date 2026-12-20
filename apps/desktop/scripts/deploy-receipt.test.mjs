import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { mkdtemp, readFile, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { dirname, join, resolve } from 'node:path';
import test from 'node:test';
import { fileURLToPath } from 'node:url';

import {
  appendDeployHistory,
  historyPathForReceipt,
  mergeDeployReceipt,
  writeDeployReceipt,
} from './deploy-receipt.mjs';

const scriptPath = join(dirname(fileURLToPath(import.meta.url)), 'deploy-receipt.mjs');

test('historyPathForReceipt places a JSONL history file beside the receipt', () => {
  const dir = resolve(tmpdir(), 'mixdog-deploy-receipt-path');
  const receipt = join(dir, 'dev-fast-deploy.json');
  assert.equal(historyPathForReceipt(receipt), join(dir, 'dev-fast-deploy-history.jsonl'));
});

test('startedAt stays fixed as the original UTC instant and snapshot/VPS/local timings survive detached worker writes', async (t) => {
  const dir = await mkdtemp(join(tmpdir(), 'mixdog-deploy-receipt-'));
  t.after(() => rm(dir, { recursive: true, force: true }));
  const receiptPath = join(dir, 'dev-fast-deploy.json');

  const t0 = '2026-12-06T17:19:33.000Z';
  const t1 = '2026-12-06T17:19:46.100Z';
  const t2 = '2026-12-06T17:20:30.000Z';
  const t3 = '2026-12-06T17:26:39.771Z';
  const t4 = '2026-12-06T17:26:41.899Z';
  const t5 = '2026-12-06T17:27:06.153Z';

  // Snapshot half initializes receipt
  await writeDeployReceipt({
    receiptPath,
    now: t1,
    update: {
      mode: 'deploy-fast',
      status: 'snapshot-ready',
      pid: 1001,
      startedAt: t0,
      snapshot: {
        freezeMs: 1400,
        checkoutMs: 3200,
        linkMs: 40,
        snapshotTypecheckMs: 8100,
        snapshotPreparationMs: 13100,
      },
    },
  });

  // VPS half records its staged timings
  await writeDeployReceipt({
    receiptPath,
    now: t2,
    update: {
      mode: 'deploy-fast',
      status: 'vps-staged',
      pid: 1001,
      startedAt: t0,
      continuePrevious: true,
      vps: {
        deployed: false,
        rendererChanged: true,
        relayChanged: false,
        steps: { planMs: 900, rendererBuildMs: 12000, stageWebMs: 3100 },
      },
    },
  });

  // Local -BuildOnly writes build timings (same startedAt -> continues receipt)
  await writeDeployReceipt({
    receiptPath,
    now: t3,
    update: {
      mode: 'deploy-fast',
      status: 'build-completed',
      pid: 1002,
      startedAt: t0,
      steps: { planMs: 1100, coreBuildMs: 210000, stageShellMs: 5200 },
    },
  });

  // VPS finishes and merges remote timings
  await writeDeployReceipt({
    receiptPath,
    now: t3,
    update: {
      mode: 'deploy-fast',
      status: 'vps-completed',
      pid: 1001,
      startedAt: t0,
      continuePrevious: true,
      vps: {
        deployed: true,
        steps: {
          remoteManifestMs: 400,
          rendererDeltaMs: 1800,
          tarMs: 300,
          uploadMs: 1900,
          remoteSwapMs: 1500,
          healthCheckMs: 350,
          totalMs: 22250,
        },
      },
    },
  });

  // Detached worker has NO env (no startedAt, no snapshot, no vps)
  await writeDeployReceipt({
    receiptPath,
    now: t4,
    update: {
      status: 'worker-started',
      pid: 1004,
      continuePrevious: true,
    },
  });

  // Detached worker completes after ~7.5 min (453,153 ms — not 65,253,153 ms shifted by local timezone!)
  const final = await writeDeployReceipt({
    receiptPath,
    now: t5,
    update: {
      status: 'completed',
      pid: 1004,
      continuePrevious: true,
      steps: {
        stopAppMs: 400,
        stopCoreMs: 1500,
        swapArtifactsMs: 650,
        relaunchAndReadyMs: 18000,
        workerTotalMs: 24254,
      },
      stopAppTimeouts: [{ pid: 4242, waitMs: 10000, elapsedMs: 10012, tree: [{ pid: 4300, ppid: 4242, name: 'Mixdog.exe' }] }],
    },
  });

  assert.equal(final.appendedHistory, true);
  assert.equal(final.receipt.startedAt, t0);
  assert.equal(final.receipt.at, t5);
  assert.equal(final.receipt.elapsedMs, 453153);
  assert.equal(final.receipt.mode, 'deploy-fast');
  assert.equal(final.receipt.snapshot.freezeMs, 1400);
  assert.equal(final.receipt.snapshot.snapshotTypecheckMs, 8100);
  assert.equal(final.receipt.vps.deployed, true);
  assert.equal(final.receipt.vps.steps.rendererBuildMs, 12000);
  assert.equal(final.receipt.vps.steps.rendererDeltaMs, 1800);
  assert.equal(final.receipt.vps.steps.uploadMs, 1900);
  assert.equal(final.receipt.steps.coreBuildMs, 210000);
  assert.equal(final.receipt.steps.swapArtifactsMs, 650);
  assert.equal(final.receipt.timeline.length, 6);

  // A duplicate terminal write (e.g. error trap after catch) must not append a second history line
  const duplicate = await writeDeployReceipt({
    receiptPath,
    now: t5,
    update: { status: 'failed', detail: 'late trap', pid: 1004, continuePrevious: true },
  });
  assert.equal(duplicate.appendedHistory, false);

  const historyLines = (await readFile(final.historyPath, 'utf8')).trim().split('\n');
  assert.equal(historyLines.length, 1);
  const entry = JSON.parse(historyLines[0]);
  assert.equal(entry.startedAt, t0);
  assert.equal(entry.elapsedMs, 453153);
  assert.equal(entry.snapshot.freezeMs, 1400);
  assert.deepEqual(entry.stopAppTimeouts[0].tree[0], { pid: 4300, ppid: 4242, name: 'Mixdog.exe' });
  assert.equal(entry.vps.steps.uploadMs, 1900);
  assert.equal(entry.steps.coreBuildMs, 210000);
  assert.equal('historyRecorded' in entry, false);
});

test('a new deploy with a different startedAt starts a fresh receipt and appends a second history entry', async (t) => {
  const dir = await mkdtemp(join(tmpdir(), 'mixdog-deploy-history-'));
  t.after(() => rm(dir, { recursive: true, force: true }));
  const receiptPath = join(dir, 'dev-fast-deploy.json');

  await writeDeployReceipt({
    receiptPath,
    now: '2026-12-06T18:01:00.000Z',
    update: {
      mode: 'deploy-local',
      status: 'completed',
      pid: 1,
      startedAt: '2026-12-06T18:00:00.000Z',
      steps: { planMs: 500 },
    },
  });

  // VPS-only deploy appends directly to history without clobbering the FastDirect receipt
  await appendDeployHistory({
    receiptPath,
    now: '2026-12-06T18:10:30.000Z',
    record: {
      mode: 'deploy-vps',
      status: 'completed',
      pid: 2,
      startedAt: '2026-12-06T18:10:00.000Z',
      vps: { deployed: true, steps: { uploadMs: 1200 } },
    },
  });

  // Second local deploy with new startedAt resets receipt timeline/steps
  const second = await writeDeployReceipt({
    receiptPath,
    now: '2026-12-06T19:02:00.000Z',
    update: {
      mode: 'deploy-local',
      status: 'completed',
      pid: 3,
      startedAt: '2026-12-06T19:00:00.000Z',
      steps: { planMs: 700 },
    },
  });

  assert.equal(second.receipt.timeline.length, 1);
  assert.equal(second.receipt.elapsedMs, 120000);
  assert.equal(second.receipt.steps.planMs, 700);

  const lines = (await readFile(historyPathForReceipt(receiptPath), 'utf8'))
    .trim()
    .split('\n')
    .map((l) => JSON.parse(l));
  assert.equal(lines.length, 3);
  assert.deepEqual(
    lines.map((item) => [item.mode, item.elapsedMs]),
    [
      ['deploy-local', 60000],
      ['deploy-vps', 30000],
      ['deploy-local', 120000],
    ]
  );
});

test('CLI handles UTF-8 BOM payload files and round-trips receipt updates', async (t) => {
  const dir = await mkdtemp(join(tmpdir(), 'mixdog-deploy-cli-'));
  t.after(() => rm(dir, { recursive: true, force: true }));
  const receiptPath = join(dir, 'dev-fast-deploy.json');
  const payloadFile = join(dir, 'payload.json');
  await writeFile(
    payloadFile,
    `\uFEFF${JSON.stringify({
      mode: 'deploy-local',
      status: 'completed',
      pid: 42,
      startedAt: '2026-12-06T20:00:00.000+09:00',
      snapshot: { freezeMs: 100 },
    })}`,
    'utf8'
  );
  const out = execFileSync(
    process.execPath,
    [scriptPath, '--action=update', `--receipt=${receiptPath}`, `--payloadFile=${payloadFile}`],
    { encoding: 'utf8', windowsHide: true }
  );
  const parsed = JSON.parse(out);
  assert.equal(parsed.startedAt, '2026-12-06T11:00:00.000Z');
  assert.equal(parsed.snapshot.freezeMs, 100);
});

test('mergeDeployReceipt preserves offset-bearing startedAt in UTC without double-shifting', () => {
  const first = mergeDeployReceipt(
    null,
    { mode: 'deploy-local', status: 'building', pid: 10, startedAt: '2026-12-07T02:19:33.000+09:00' },
    '2026-12-06T17:20:00.000Z'
  );
  const second = mergeDeployReceipt(
    first.receipt,
    { status: 'completed', pid: 11, continuePrevious: true },
    '2026-12-06T17:27:06.000Z'
  );
  assert.equal(second.receipt.startedAt, '2026-12-06T17:19:33.000Z');
  assert.equal(second.receipt.elapsedMs, 453000);
});
