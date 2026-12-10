import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join } from 'node:path';
import test from 'node:test';
import { fileURLToPath } from 'node:url';

const SCRIPT = join(dirname(fileURLToPath(import.meta.url)), 'score-grep-terminal.mjs');

function coveredReads(grepResult, grepPath = 'src/a.c', readPath = 'src/a.c') {
  const root = mkdtempSync(join(tmpdir(), 'score-grep-'));
  try {
    const manifest = join(root, 'manifest.json');
    writeFileSync(manifest, JSON.stringify({ schemaVersion: 1, tasks: [{ name: 't', kind: 'positive' }] }));
    const trial = join(root, 'run', 'trial-1');
    mkdirSync(join(trial, 'agent'), { recursive: true });
    writeFileSync(
      join(trial, 'result.json'),
      JSON.stringify({ task_name: 't', verifier_result: { rewards: { reward: 1 } } })
    );
    writeFileSync(
      join(trial, 'agent', 'session-transcript.json'),
      JSON.stringify({
        messages: [
          {
            role: 'assistant',
            toolCalls: [
              { id: 'g', name: 'grep', arguments: { pattern: 'x', path: grepPath } },
              { id: 'r', name: 'read', arguments: { path: readPath, offset: 12, limit: 1 } },
            ],
          },
          { role: 'tool', toolCallId: 'g', content: grepResult },
          { role: 'tool', toolCallId: 'r', content: '12\tint x;' },
        ],
      })
    );
    const run = spawnSync(process.execPath, [SCRIPT, '--json', '--manifest', manifest, join(root, 'run')], {
      encoding: 'utf8',
    });
    assert.equal(run.status, 0, run.stderr);
    return JSON.parse(run.stdout).trials[0].coveredContextReads;
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
}

test('a single-file grep row covers its line in the tab and colon forms alike', () => {
  assert.equal(coveredReads('12:int x;'), 1);
  assert.equal(coveredReads('12\tint x;'), 1);
  assert.equal(coveredReads('12\tint x = a:3:b;'), 1);
});

test('a grouped tab row covers its line in the file heading above it', () => {
  const grouped = 'src/b.c\n3\tint y;\nsrc/a.c (2 hits)\n12\tsee a:3:b\n14\tint z;';
  assert.equal(coveredReads(grouped, '/app/src', '/app/src/a.c'), 1);
  assert.equal(coveredReads(grouped, '/app/src', '/app/src/b.c'), 0);
});
