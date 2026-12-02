import assert from 'node:assert/strict';
import test from 'node:test';

import { RECONCILE_STEP, provesFull, stampProblems } from './gate-proof.mjs';

const patch = (path, ...lines) =>
  [`diff --git a/${path} b/${path}`, `--- a/${path}`, `+++ b/${path}`, '@@ -1 +1 @@', ...lines].join('\n');

test('a release stamp is version lines and dated changelog headings, and nothing else', () => {
  const stamp = [
    patch('package.json', '-  "version": "1.5.2",', '+  "version": "1.5.3",'),
    patch(
      'native/core/Cargo.toml',
      '-version = "1.5.2" # == root package.json version',
      '+version = "1.5.3" # == root package.json version'
    ),
    patch('native/core/Cargo.lock', '-version = "1.5.2"', '+version = "1.5.3"'),
    patch('CHANGELOG.md', '+', '+## v1.5.3 - 2026-12-02'),
    patch('changelog/ko.md', '+', '+## v1.5.3 - 2026-12-02'),
  ].join('\n');
  const names = ['package.json', 'native/core/Cargo.toml', 'native/core/Cargo.lock', 'CHANGELOG.md', 'changelog/ko.md']
    .map((path) => `M\t${path}`)
    .join('\n');
  assert.deepEqual(stampProblems(names, stamp), []);
  assert.deepEqual(stampProblems('', ''), [], 'a release commit that is its base');

  // a source file, a script line in a stamped file, a changelog entry, a file added or removed
  assert.equal(stampProblems('M\tsrc/app.mjs', patch('src/app.mjs', '+x')).length, 2);
  assert.equal(stampProblems('M\tpackage.json', patch('package.json', '+    "postinstall": "node x.mjs",')).length, 1);
  assert.equal(stampProblems('M\tCHANGELOG.md', patch('CHANGELOG.md', '+- Fixed a thing.')).length, 1);
  assert.equal(stampProblems('A\tpackage.json', '').length, 1);
  assert.equal(stampProblems('D\tCHANGELOG.md', '').length, 1);

  // a native asset's manifest, which the core compiles in; a removed line that reads like a patch header
  const manifest = 'src/runtime/agent/orchestrator/tools/graph-manifest.json';
  assert.equal(stampProblems(`M\t${manifest}`, patch(manifest, '-  "sha256": "aa",', '+  "sha256": "bb",')).length, 3);
  assert.equal(stampProblems('M\tpackage.json', patch('package.json', '--- a/x', '+++ b/x')).length, 2);
});

test('only a successful run whose complete job passed the reconciliation is a full gate', () => {
  const run = { status: 'completed', conclusion: 'success', event: 'push' };
  const complete = (steps, conclusion = 'success') => [
    { name: 'changes', conclusion: 'success' },
    { name: 'complete', conclusion, steps },
  ];
  const reconciled = [{ name: RECONCILE_STEP, conclusion: 'success' }];
  assert.equal(provesFull(run, complete(reconciled)), true);
  assert.equal(provesFull({ ...run, event: 'workflow_dispatch' }, complete(reconciled)), true);
  // a pull request's run and a generated release commit's skip the reconciliation
  assert.equal(provesFull(run, complete([{ name: RECONCILE_STEP, conclusion: 'skipped' }])), false);
  assert.equal(provesFull({ ...run, event: 'pull_request' }, complete(reconciled)), false);
  assert.equal(provesFull({ ...run, event: 'workflow_call' }, complete(reconciled)), false);
  assert.equal(provesFull({ status: 'completed', conclusion: 'success' }, complete(reconciled)), false);
  assert.equal(provesFull({ ...run, conclusion: 'failure' }, complete(reconciled)), false);
  assert.equal(provesFull({ ...run, status: 'in_progress', conclusion: null }, complete(reconciled)), false);
  assert.equal(provesFull(run, complete(reconciled, 'failure')), false);
  assert.equal(provesFull(run, [{ name: 'changes', conclusion: 'success' }]), false);
});
