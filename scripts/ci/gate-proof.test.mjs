import assert from 'node:assert/strict';
import test from 'node:test';

import { RECONCILE_STEP, provesFull, stampProblems } from './gate-proof.mjs';

const patch = (path, ...lines) =>
  [`diff --git a/${path} b/${path}`, `--- a/${path}`, `+++ b/${path}`, '@@ -1 +1 @@', ...lines].join('\n');

const json = (value) => `${JSON.stringify(value, null, 2)}\n`;
const pkg = (version) => json({ name: 'mixdog', version, dependencies: { left: '^1.0.0' } });
const lock = (version, left = '1.0.0') =>
  json({
    name: 'mixdog',
    version,
    lockfileVersion: 3,
    packages: { '': { name: 'mixdog', version }, 'node_modules/left': { version: left } },
  });
const lockEntry = (name, version, source) =>
  ['[[package]]', `name = "${name}"`, `version = "${version}"`, ...(source ? [`source = "${source}"`] : []), ''].join(
    '\n'
  );
const coreLock = ({ app = '1.5.2', graph = '0.1.37', library = '0.0.0', serde = '1.0.0' } = {}) =>
  [
    lockEntry('mixdog-cli', app),
    lockEntry('mixdog-core', library),
    lockEntry('mixdog-entry', app),
    lockEntry('mixdog-graph', graph),
    lockEntry('serde', serde, 'registry+https://github.com/rust-lang/crates.io-index'),
  ].join('\n');
const changelog = (heading = '') =>
  `# Changelog\n\n## Unreleased\n\n${heading}- Fixed a thing.\n\n## v1.5.2 - 2026-11-30\n\n- Old.\n`;
const BASE = {
  'package.json': pkg('1.5.2'),
  'package-lock.json': lock('1.5.2'),
  'apps/desktop/package.json': pkg('1.5.2'),
  'apps/desktop/package-lock.json': lock('1.5.2'),
  'apps/relay/package.json': pkg('1.5.2'),
  'apps/relay/package-lock.json': lock('1.5.2'),
  'native/core/Cargo.toml':
    '[workspace]\nmembers = ["crates/*"]\n\n[workspace.package]\nversion = "1.5.2" # == root package.json version\nedition = "2021"\n',
  'native/core/Cargo.lock': coreLock(),
  'native/mixdog-spawn/Cargo.lock': lockEntry('mixdog-core', '0.0.0'),
  'native/mixdog-graph/Cargo.toml': '[package]\nname = "mixdog-graph"\nversion = "0.1.37"\n',
  'native/core/crates/mixdog-graph/Cargo.toml': '[package]\nname = "mixdog-graph"\nversion = "0.1.37"\n',
  'native/mixdog-graph/Cargo.lock': lockEntry('mixdog-graph', '0.1.37'),
  'CHANGELOG.md': changelog(),
  'changelog/ko.md': changelog(),
};
// What deploy.yml prepare-app commits for 1.5.3 from a base dated 2026-12-02.
const APP_STAMP = {
  'package.json': pkg('1.5.3'),
  'package-lock.json': lock('1.5.3'),
  'apps/desktop/package.json': pkg('1.5.3'),
  'apps/desktop/package-lock.json': lock('1.5.3'),
  'apps/relay/package.json': pkg('1.5.3'),
  'apps/relay/package-lock.json': lock('1.5.3'),
  'native/core/Cargo.toml': BASE['native/core/Cargo.toml'].replace('"1.5.2"', '"1.5.3"'),
  'native/core/Cargo.lock': coreLock({ app: '1.5.3' }),
  'CHANGELOG.md': changelog('## v1.5.3 - 2026-12-02\n\n'),
  'changelog/ko.md': changelog('## v1.5.3 - 2026-12-02\n\n'),
};
// What deploy.yml native-commit commits for graph 0.1.38.
const GRAPH_STAMP = {
  'native/mixdog-graph/Cargo.toml': BASE['native/mixdog-graph/Cargo.toml'].replace('0.1.37', '0.1.38'),
  'native/core/crates/mixdog-graph/Cargo.toml': BASE['native/core/crates/mixdog-graph/Cargo.toml'].replace(
    '0.1.37',
    '0.1.38'
  ),
  'native/mixdog-graph/Cargo.lock': lockEntry('mixdog-graph', '0.1.38'),
};

/** `git diff -U0` of one file: the changed runs of lines, each as its own hunk. */
function diffOf(path, before, after) {
  const a = before.split('\n');
  const b = after.split('\n');
  const lcs = Array.from({ length: a.length + 1 }, () => new Array(b.length + 1).fill(0));
  for (let i = a.length - 1; i >= 0; i--)
    for (let j = b.length - 1; j >= 0; j--)
      lcs[i][j] = a[i] === b[j] ? lcs[i + 1][j + 1] + 1 : Math.max(lcs[i + 1][j], lcs[i][j + 1]);
  const lines = [`diff --git a/${path} b/${path}`, `--- a/${path}`, `+++ b/${path}`];
  let i = 0;
  let j = 0;
  while (i < a.length || j < b.length) {
    if (i < a.length && j < b.length && a[i] === b[j]) {
      i++;
      j++;
      continue;
    }
    const removed = [];
    const added = [];
    while (i < a.length && (j >= b.length || (a[i] !== b[j] && lcs[i + 1][j] >= lcs[i][j + 1]))) removed.push(a[i++]);
    while (j < b.length && (i >= a.length || a[i] !== b[j])) added.push(b[j++]);
    lines.push('@@ -1 +1 @@', ...removed.map((line) => `-${line}`), ...added.map((line) => `+${line}`));
  }
  return lines.join('\n');
}

/** The proof's view of a release commit made of `changes` over BASE. */
function judge(changes, { date = '2026-12-02', extraPatch = '', base = BASE, ...provenance } = {}) {
  const head = { ...base, ...changes };
  const paths = Object.keys(changes).filter((path) => changes[path] !== base[path]);
  return stampProblems({
    nameStatus: paths.map((path) => `M\t${path}`).join('\n'),
    patch: [...paths.map((path) => diffOf(path, base[path], head[path])), extraPatch].join('\n'),
    read: (side, path) => {
      const text = (side === 'base' ? base : head)[path];
      if (text === undefined) throw new Error(`${side} has no ${path}`);
      return text;
    },
    date,
    ...provenance,
  });
}

test('the writers deploy.yml runs make a stamp the proof accepts', () => {
  assert.deepEqual(judge(APP_STAMP), []);
  assert.deepEqual(
    judge({ ...GRAPH_STAMP, ...APP_STAMP, 'native/core/Cargo.lock': coreLock({ app: '1.5.3', graph: '0.1.38' }) }),
    []
  );
  assert.deepEqual(judge({}), [], 'a release commit that is its base');
});

test('a version-shaped line outside the entries the writers stamp is not a stamp', () => {
  // a dependency's version in a package lock
  assert.match(
    judge({ ...APP_STAMP, 'package-lock.json': lock('1.5.3', '1.0.1') }).join('\n'),
    /package-lock\.json is not the base's copy/
  );
  // a registry crate, and a library crate the writers leave at 0.0.0, in the core's lock
  assert.match(
    judge({ ...APP_STAMP, 'native/core/Cargo.lock': coreLock({ app: '1.5.3', serde: '1.0.1' }) }).join('\n'),
    /Cargo\.lock is not/
  );
  assert.match(
    judge({ ...APP_STAMP, 'native/core/Cargo.lock': coreLock({ app: '1.5.3', library: '1.5.3' }) }).join('\n'),
    /Cargo\.lock is not/
  );
  // a lock no writer touches
  assert.match(
    judge({ ...APP_STAMP, 'native/mixdog-spawn/Cargo.lock': lockEntry('mixdog-core', '0.0.1') }).join('\n'),
    /not a file the deploy stamps/
  );
  // a package stamped with another version than the release's
  assert.match(
    judge({ ...APP_STAMP, 'apps/desktop/package.json': pkg('1.5.4') }).join('\n'),
    /apps\/desktop\/package\.json is not/
  );
  // the graph tool's lock entry moved without its manifest
  assert.ok(judge({ ...APP_STAMP, 'native/mixdog-graph/Cargo.lock': lockEntry('mixdog-graph', '0.1.38') }).length > 0);
});

test('a changelog edit other than the release heading under Unreleased is not a stamp', () => {
  // an earlier release's heading removed
  const removed = changelog('## v1.5.3 - 2026-12-02\n\n').replace('## v1.5.2 - 2026-11-30\n\n', '');
  assert.ok(judge({ ...APP_STAMP, 'CHANGELOG.md': removed }).length > 0);
  // a heading dated otherwise than the base commit
  assert.match(judge(APP_STAMP, { date: '2026-12-03' }).join('\n'), /CHANGELOG\.md is not/);
});

test('a file mode change is not a stamp', () => {
  const mode = ['diff --git a/package.json b/package.json', 'old mode 100644', 'new mode 100755'].join('\n');
  assert.match(judge(APP_STAMP, { extraPatch: mode }).join('\n'), /package\.json: a file mode change/);
});

test('a release stamp is version lines and dated changelog headings, and nothing else', () => {
  // The lines of `text` judged, over a head whose stamped files are APP_STAMP's.
  const byLines = (nameStatus, text) =>
    stampProblems({
      nameStatus,
      patch: text,
      read: (side, path) => (side === 'base' ? BASE : { ...BASE, ...APP_STAMP })[path],
      date: '2026-12-02',
    });
  // a source file, a script line in a stamped package, a file added or removed
  assert.equal(byLines('M\tsrc/app.mjs', patch('src/app.mjs', '+x')).length, 1);
  assert.equal(byLines('M\tpackage.json', patch('package.json', '+    "postinstall": "node x.mjs",')).length, 1);
  assert.equal(byLines('A\tpackage.json', '').length, 1);
  assert.equal(byLines('D\tCHANGELOG.md', '').length, 1);
  // runtime and voice runtime manifests swap live runtime binaries and must still run the full gate
  for (const runtimeManifest of [
    'src/runtime/memory/data/runtime-manifest.json',
    'src/runtime/channels/data/voice-runtime-manifest.json',
  ])
    assert.match(byLines(`M\t${runtimeManifest}`, '').join('\n'), /not a file the deploy stamps/, runtimeManifest);
  // a removed line that reads like a patch header
  assert.equal(byLines('M\tpackage.json', patch('package.json', '--- a/x', '+++ b/x')).length, 2);
});

test('a resumed version folds its Unreleased notes under its heading, and nothing else', () => {
  // A deploy resumed at 1.5.3 (tag without a public release): the base already carries the heading and new recovery notes.
  const resumed = (notes, heading = '## v1.5.3 - 2026-12-01') =>
    `# Changelog\n\n## Unreleased\n\n${notes}${heading}\n\n- Shipped.\n\n## v1.5.2 - 2026-11-30\n\n- Old.\n`;
  const base = { ...BASE, ...APP_STAMP, 'CHANGELOG.md': resumed('- Recovery fix.\n\n') };
  const folded =
    '# Changelog\n\n## Unreleased\n\n## v1.5.3 - 2026-12-01\n\n- Recovery fix.\n\n- Shipped.\n\n## v1.5.2 - 2026-11-30\n\n- Old.\n';
  assert.deepEqual(judge({ 'CHANGELOG.md': folded }, { base }), []);
  // the notes changed on the way, or the heading's date moved
  assert.match(
    judge({ 'CHANGELOG.md': folded.replace('Recovery fix', 'Other fix') }, { base }).join('\n'),
    /CHANGELOG\.md is not/
  );
  assert.ok(judge({ 'CHANGELOG.md': folded.replace('2026-12-01', '2026-12-02') }, { base }).length > 0);
});

test('the graph manifest is accepted only as graph-release.yml writes it for the published release of this source', () => {
  const MANIFEST = 'src/runtime/agent/orchestrator/tools/graph-manifest.json';
  const FILES = { 'darwin-arm64': 'mixdog-graph-darwin-arm64', 'win32-x64': 'mixdog-graph-win32-x64.exe' };
  const manifest = (version, digests) =>
    json({
      version,
      _comment: 'Synced from immutable graph-v release assets.',
      assets: Object.fromEntries(
        Object.entries(FILES).map(([platform, file]) => [
          platform,
          {
            url: `https://github.com/tribgames/mixdog/releases/download/graph-v${version}/${file}`,
            sha256: digests[file],
          },
        ])
      ),
    });
  const old = { 'mixdog-graph-darwin-arm64': '1'.repeat(64), 'mixdog-graph-win32-x64.exe': '2'.repeat(64) };
  const published = { 'mixdog-graph-darwin-arm64': 'a'.repeat(64), 'mixdog-graph-win32-x64.exe': 'b'.repeat(64) };
  const base = { ...BASE, [MANIFEST]: manifest('0.1.37', old) };
  const stamp = {
    ...GRAPH_STAMP,
    ...APP_STAMP,
    'native/core/Cargo.lock': coreLock({ app: '1.5.3', graph: '0.1.38' }),
    [MANIFEST]: manifest('0.1.38', published),
  };
  const release = { tag: 'graph-v0.1.38', commit: 'native', assets: published };
  const provenance = (overrides = {}) => ({
    base,
    graphRelease: release,
    chain: ['app', 'native', 'base'],
    tree: (commit) => (commit === 'elsewhere' ? 'other-tree' : 'graph-tree'),
    ...overrides,
  });
  assert.deepEqual(judge(stamp, provenance()), []);

  // a digest moved without a release: the published release of the unchanged version records the old digests
  const swapped = { [MANIFEST]: manifest('0.1.37', { ...old, 'mixdog-graph-darwin-arm64': 'c'.repeat(64) }) };
  const unchanged = { tag: 'graph-v0.1.37', commit: 'base', assets: old };
  assert.match(judge(swapped, provenance({ graphRelease: unchanged })).join('\n'), /graph-manifest\.json is not/);
  assert.match(judge(swapped, provenance({ graphRelease: null })).join('\n'), /no published graph-v0\.1\.37 release/);
  // a digest other than the one GitHub records for the release's asset
  assert.match(
    judge(
      { ...stamp, [MANIFEST]: manifest('0.1.38', { ...published, 'mixdog-graph-win32-x64.exe': 'd'.repeat(64) }) },
      provenance()
    ).join('\n'),
    /graph-manifest\.json is not/
  );
  // a release whose tag names a commit outside this release, or built from another graph source
  assert.match(
    judge(stamp, provenance({ graphRelease: { ...release, commit: 'stranger' } })).join('\n'),
    /not a commit of this release/
  );
  assert.match(
    judge(
      stamp,
      provenance({ chain: ['app', 'elsewhere', 'base'], graphRelease: { ...release, commit: 'elsewhere' } })
    ).join('\n'),
    /another native\/mixdog-graph/
  );
  // an asset the release does not hold
  assert.match(
    judge(
      stamp,
      provenance({ graphRelease: { ...release, assets: { 'mixdog-graph-darwin-arm64': 'a'.repeat(64) } } })
    ).join('\n'),
    /records no digest for mixdog-graph-win32-x64\.exe/
  );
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
