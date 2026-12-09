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

  // a graph-manifest.json update of version, immutable release URLs, and 64-hex sha256 pointers is accepted
  const graphManifest = 'src/runtime/agent/orchestrator/tools/graph-manifest.json';
  const hexA = '0'.repeat(64);
  const hexB = 'a'.repeat(64);
  assert.deepEqual(
    stampProblems(
      `M\t${graphManifest}`,
      patch(
        graphManifest,
        '-  "version": "0.1.37",',
        '+  "version": "0.1.38",',
        '-      "url": "https://github.com/tribgames/mixdog/releases/download/graph-v0.1.37/mixdog-graph-darwin-arm64",',
        '+      "url": "https://github.com/tribgames/mixdog/releases/download/graph-v0.1.38/mixdog-graph-darwin-arm64",',
        `-      "sha256": "${hexA}"`,
        `+      "sha256": "${hexB}"`,
        '-      "url": "https://github.com/tribgames/mixdog/releases/download/graph-v0.1.37/mixdog-graph-win32-x64.exe",',
        '+      "url": "https://github.com/tribgames/mixdog/releases/download/graph-v0.1.38/mixdog-graph-win32-x64.exe",'
      )
    ),
    []
  );

  // tampered graph-manifest.json lines (non-release URL, bad platform/extension, short sha256, structural or comment edits) are rejected
  assert.equal(
    stampProblems(
      `M\t${graphManifest}`,
      patch(graphManifest, '+      "url": "https://evil.example/graph-v0.1.38/mixdog-graph-linux-x64",')
    ).length,
    1
  );
  assert.equal(
    stampProblems(
      `M\t${graphManifest}`,
      patch(
        graphManifest,
        '+      "url": "https://github.com/tribgames/mixdog/releases/download/graph-v0.1.38/mixdog-graph-darwin-arm64.exe",'
      )
    ).length,
    1
  );
  assert.equal(
    stampProblems(`M\t${graphManifest}`, patch(graphManifest, '-  "sha256": "aa",', '+  "sha256": "bb",')).length,
    2
  );
  assert.equal(
    stampProblems(`M\t${graphManifest}`, patch(graphManifest, '+  "_comment": "other",')).length,
    1
  );
  assert.equal(stampProblems(`M\t${graphManifest}`, patch(graphManifest, '+    "freebsd-x64": {')).length, 1);
  assert.equal(stampProblems(`A\t${graphManifest}`, '').length, 1);

  // runtime and voice runtime manifests swap live runtime binaries and must still run the full gate
  for (const runtimeManifest of [
    'src/runtime/memory/data/runtime-manifest.json',
    'src/runtime/channels/data/voice-runtime-manifest.json',
  ])
    assert.equal(
      stampProblems(
        `M\t${runtimeManifest}`,
        patch(runtimeManifest, `-  "sha256": "${hexA}"`, `+  "sha256": "${hexB}"`)
      ).length,
      3,
      runtimeManifest
    );

  // a removed line that reads like a patch header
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
