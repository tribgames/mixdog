import assert from 'node:assert/strict';
import {
  existsSync,
  mkdirSync,
  mkdtempSync,
  readdirSync,
  readFileSync,
  rmSync,
  statSync,
  utimesSync,
  writeFileSync,
} from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join } from 'node:path';
import test from 'node:test';

import {
  checkMetadata,
  keptPackages,
  keptUnits,
  parseLsFiles,
  planTimes,
  restore,
  stash,
  timedPath,
  warnedPackages,
} from './lint-check-cache.mjs';

const UNIT = '0123456789abcdef';
const RUN = '1111111111111111';
const ORPHAN = 'fedcba9876543210';
const THIRD = 'aaaaaaaaaaaaaaaa';

const seconds = (path) => statSync(path).mtimeMs / 1000;

function put(root, path, text = 'x') {
  mkdirSync(dirname(join(root, path)), { recursive: true });
  writeFileSync(join(root, path), text);
}

test('the index listing keeps regular files only', () => {
  const files = parseLsFiles(
    '100644 b1 0\ta/x.rs\u0000100755 b2 0\trun.sh\u0000120000 b3 0\tlink\u0000160000 b4 0\tsub\u0000'
  );
  assert.deepEqual(
    [...files],
    [
      ['a/x.rs', 'b1'],
      ['run.sh', 'b2'],
    ]
  );
});

// Run 50713810678: the registry crates over vendored path crates (jsonschema over vendor/fancy-regex, ast-grep-config over
// vendor/ast-grep-core, rtc-datachannel over vendor/rtc-sctp) were left to the dependency cache, older there than the
// vendored units kept here, so cargo checked them and every crate above them again on each run.
test('the kept packages are the path packages and every package that depends on one, through any chain or cycle', () => {
  const ws = 'path+file:///D:/a/mixdog/mixdog/native/core/crates/mixdog-core#0.1.0';
  const vendored = 'path+file:///D:/a/mixdog/mixdog/native/core/vendor/fancy-regex#0.17.0';
  const reg = (name) => `registry+https://github.com/rust-lang/crates.io-index#${name}@1.0.0`;
  const metadata = {
    packages: [
      { id: ws, source: null },
      { id: vendored, source: null },
      { id: reg('jsonschema'), source: 'registry+https://github.com/rust-lang/crates.io-index' },
      { id: reg('over-jsonschema'), source: 'registry+https://github.com/rust-lang/crates.io-index' },
      { id: reg('cycle-a'), source: 'registry+https://github.com/rust-lang/crates.io-index' },
      { id: reg('cycle-b'), source: 'registry+https://github.com/rust-lang/crates.io-index' },
      { id: reg('serde'), source: 'registry+https://github.com/rust-lang/crates.io-index' },
    ],
    resolve: {
      nodes: [
        { id: ws, deps: [{ pkg: reg('over-jsonschema') }, { pkg: reg('serde') }] },
        { id: vendored, deps: [{ pkg: reg('serde') }] },
        { id: reg('jsonschema'), deps: [{ pkg: vendored }, { pkg: reg('serde') }] },
        { id: reg('over-jsonschema'), deps: [{ pkg: reg('jsonschema') }] },
        { id: reg('cycle-a'), deps: [{ pkg: reg('cycle-b') }] },
        { id: reg('cycle-b'), deps: [{ pkg: reg('cycle-a') }, { pkg: vendored }] },
        { id: reg('serde'), deps: [] },
      ],
    },
  };
  assert.deepEqual(
    [...keptPackages(metadata)].sort(),
    [ws, vendored, reg('jsonschema'), reg('over-jsonschema'), reg('cycle-a'), reg('cycle-b')].sort()
  );
});

test('a package with a warning is not kept: cargo would find it fresh and the warning would not come again', () => {
  const dir = mkdtempSync(join(tmpdir(), 'lint-check-warned-'));
  try {
    const file = join(dir, 'clippy-warnings.log');
    assert.deepEqual(warnedPackages(file), new Set(), 'no file: no crate warned');
    writeFileSync(file, 'crate-a (crate_a)\ncrate-a (it)\n');
    const metadata = {
      packages: [
        { id: 'a', name: 'crate-a', source: null },
        { id: 'b', name: 'crate-b', source: null },
      ],
      resolve: { nodes: [{ id: 'b', deps: [{ pkg: 'a' }] }] },
    };
    assert.deepEqual([...keptPackages(metadata, warnedPackages(file))], ['b']);
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});

// Run 50717525598: metadata over every platform asked for crates no runner downloads, offline.
test('the metadata is of the check alone: its features, on the host rustc names, never a foreign platform', () => {
  const calls = [];
  const metadata = { packages: [], resolve: { nodes: [] } };
  const run = (program, args, options) => {
    calls.push([program, args, options]);
    if (program === 'rustc')
      return 'rustc 1.99.1 (58cf8f9c3 2026-10-13)\r\nhost: x86_64-pc-windows-msvc\r\nrelease: 1.99.1\r\n';
    if (!args.includes('--filter-platform') || args.includes('--all-features'))
      throw new Error('error: failed to download `android_system_properties v0.1.6`');
    return JSON.stringify(metadata);
  };
  const manifestPath = join(tmpdir(), 'repo', 'native', 'core', 'Cargo.toml');
  assert.deepEqual(checkMetadata({ manifestPath, features: 'a/test-support,b/fake-core', run }), metadata);
  const [, args, options] = calls.at(-1);
  assert.deepEqual(args, [
    'metadata',
    '--locked',
    '--offline',
    '--format-version',
    '1',
    '--filter-platform',
    'x86_64-pc-windows-msvc',
    '--features',
    'a/test-support,b/fake-core',
    '--manifest-path',
    manifestPath,
  ]);
  assert.equal(options.cwd, dirname(manifestPath));
  checkMetadata({ manifestPath, platform: 'aarch64-apple-darwin', run });
  assert.deepEqual(calls.at(-1)[1].slice(5, 8), ['--filter-platform', 'aarch64-apple-darwin', '--manifest-path']);
  assert.throws(() => checkMetadata({ manifestPath, run: () => 'rustc 1.99.1\n' }), /names no host/);
});

test('the units of the kept packages a check names, fresh or rebuilt; the others are left to the dependency cache', () => {
  const ws = 'path+file:///D:/a/mixdog/mixdog/native/core/crates/mixdog-core#0.1.0';
  const over = 'registry+https://github.com/rust-lang/crates.io-index#jsonschema@0.60.2';
  const OVER = 'bbbbbbbbbbbbbbbb';
  const messages = [
    JSON.stringify({
      reason: 'compiler-artifact',
      package_id: ws,
      fresh: true,
      filenames: [`D:\\t\\debug\\deps\\libmixdog_core-${UNIT}.rmeta`],
    }),
    JSON.stringify({
      reason: 'compiler-artifact',
      package_id: ws,
      fresh: false,
      filenames: [`/t/debug/build/mixdog-core-${RUN}/build-script-build`],
    }),
    JSON.stringify({
      reason: 'build-script-executed',
      package_id: ws,
      out_dir: `/t/debug/build/mixdog-core-${ORPHAN}/out`,
    }),
    JSON.stringify({
      reason: 'compiler-artifact',
      package_id: over,
      fresh: true,
      filenames: [`/t/debug/deps/libjsonschema-${OVER}.rmeta`],
    }),
    JSON.stringify({
      reason: 'compiler-artifact',
      package_id: 'registry+https://github.com/rust-lang/crates.io-index#serde@1.0.0',
      fresh: false,
      filenames: [`/t/debug/deps/libserde-${THIRD}.rmeta`],
    }),
    'warning: rendered text is not a message',
  ].join('\n');
  const kept = new Set([ws, over]);
  const { hashes, rebuilt } = keptUnits(messages, kept);
  assert.deepEqual([...hashes].sort(), [ORPHAN, OVER, RUN, UNIT].sort());
  assert.equal(rebuilt, 1);
  assert.equal(keptUnits(messages.split('\n')[0], kept).rebuilt, 0, 'an all-fresh check rebuilt nothing');
});

test('a file keeps its time only with its recorded blob; a directory only when nothing under it changed', () => {
  const record = {
    files: {
      'a/b/same.rs': ['s', 100],
      'a/b/edit.rs': ['old', 100],
      'c/gone.rs': ['g', 100],
      'c/d/kept.rs': ['k', 100],
    },
    dirs: { a: 90, 'a/b': 91, c: 92, 'c/d': 93 },
  };
  const current = new Map([
    ['a/b/same.rs', 's'],
    ['a/b/edit.rs', 'new'],
    ['c/d/kept.rs', 'k'],
    ['e/added.rs', 'n'],
  ]);
  const plan = planTimes(current, record);
  assert.deepEqual(plan.kept, [
    ['a/b/same.rs', 100],
    ['c/d/kept.rs', 100],
  ]);
  assert.deepEqual(plan.changed, ['a/b/edit.rs', 'e/added.rs']);
  assert.deepEqual(plan.keptDirs, [['c/d', 93]]);
  assert.deepEqual(plan.changedDirs.sort(), ['a', 'a/b', 'c', 'e']);
  const cold = planTimes(current, null);
  assert.equal(cold.kept.length + cold.keptDirs.length, 0, 'without a record every time is new');
});

test('stash keeps the checked units and their sources times; restore puts them back and dates only the changes later', () => {
  const base = mkdtempSync(join(tmpdir(), 'lint-check-cache-'));
  try {
    const root = join(base, 'repo');
    const target = join(root, 'native/core/target');
    const stashDir = join(base, 'temp', 'units');
    for (const path of ['crates/x/src/lib.rs', 'crates/x/src/edit.rs', 'crates/y/src/lib.rs']) put(root, path);
    put(target, `debug/deps/libx-${UNIT}.rmeta`);
    put(target, `debug/deps/x-${UNIT}.d`);
    put(target, `debug/.fingerprint/x-${UNIT}/lib-x`);
    put(target, `debug/build/x-${RUN}/output`);
    put(target, `debug/.fingerprint/x-${ORPHAN}/lib-x`);
    put(target, `debug/deps/libserde-${THIRD}.rmeta`);
    const checked = 1_700_000_000;
    for (const path of [
      'crates/x/src/lib.rs',
      'crates/x/src/edit.rs',
      'crates/y/src/lib.rs',
      'crates/x/src',
      'crates/x',
      'crates/y/src',
      'crates/y',
      'crates',
    ])
      utimesSync(join(root, path), checked, checked);
    const files = new Map([
      ['crates/x/src/lib.rs', 'l'],
      ['crates/x/src/edit.rs', 'e1'],
      ['crates/y/src/lib.rs', 'y'],
    ]);
    const timed = Object.fromEntries([...files.keys()].map((path) => [path, checked]));
    const done = stash({
      root,
      target,
      profile: 'debug',
      stashDir,
      hashes: new Set([UNIT, RUN]),
      files,
      attributes: 'A',
      timed,
    });
    assert.equal(done.moved, 4);
    assert.ok(!existsSync(join(target, `debug/deps/libx-${UNIT}.rmeta`)), 'a checked unit leaves the build folder');
    assert.ok(existsSync(join(target, `debug/.fingerprint/x-${ORPHAN}`)), 'a unit outside the graph is not kept');
    assert.ok(
      existsSync(join(target, `debug/deps/libserde-${THIRD}.rmeta`)),
      'the dependencies stay for their own cache'
    );
    const record = JSON.parse(readFileSync(join(stashDir, 'record.json'), 'utf8'));
    assert.deepEqual(record.files['crates/x/src/lib.rs'], ['l', checked]);
    assert.equal(record.dirs['crates/x/src'], checked);

    // The next run: a new checkout (every time new), one file edited, the units stashed long after the record's times.
    const unitTime = checked + 500;
    const age = (path) => {
      if (statSync(path).isDirectory()) for (const entry of readdirSync(path)) age(join(path, entry));
      utimesSync(path, unitTime - 50, unitTime - 50);
    };
    age(join(stashDir, 'units'));
    utimesSync(join(stashDir, 'units/debug/deps', `libx-${UNIT}.rmeta`), unitTime, unitTime);
    const checkout = checked + 100;
    for (const path of [
      'crates/x/src/lib.rs',
      'crates/x/src/edit.rs',
      'crates/y/src/lib.rs',
      'crates/x/src',
      'crates/x',
      'crates/y/src',
      'crates/y',
      'crates',
    ])
      utimesSync(join(root, path), checkout, checkout);
    const next = new Map(files).set('crates/x/src/edit.rs', 'e2');
    const back = restore({
      root,
      target,
      profile: 'debug',
      stashDir,
      files: next,
      attributes: 'A',
      now: checkout * 1000,
    });
    assert.equal(back.moved, 4);
    assert.ok(existsSync(join(target, `debug/deps/libx-${UNIT}.rmeta`)));
    assert.ok(!existsSync(stashDir));
    assert.equal(seconds(join(root, 'crates/x/src/lib.rs')), checked);
    assert.equal(seconds(join(root, 'crates/y/src')), checked);
    assert.equal(
      seconds(join(root, 'crates/x/src/edit.rs')),
      unitTime + 1,
      'a change is later than every restored unit'
    );
    assert.equal(seconds(join(root, 'crates/x/src')), unitTime + 1);
    assert.equal(seconds(join(root, 'crates')), unitTime + 1);
    assert.deepEqual(JSON.parse(readFileSync(timedPath(stashDir), 'utf8')), {
      'crates/x/src/lib.rs': checked,
      'crates/y/src/lib.rs': checked,
      'crates/x/src/edit.rs': unitTime + 1,
    });

    // A file the run modified after the restore is not recorded: its next checkout is new again.
    writeFileSync(join(root, 'crates/y/src/lib.rs'), 'built');
    const timedNext = JSON.parse(readFileSync(timedPath(stashDir), 'utf8'));
    stash({
      root,
      target,
      profile: 'debug',
      stashDir,
      hashes: new Set([UNIT]),
      files: next,
      attributes: 'A',
      timed: timedNext,
    });
    const kept = JSON.parse(readFileSync(join(stashDir, 'record.json'), 'utf8'));
    assert.deepEqual(Object.keys(kept.files).sort(), ['crates/x/src/edit.rs', 'crates/x/src/lib.rs']);

    // A record taken under other attributes puts nothing back and restores no time.
    const other = restore({
      root,
      target,
      profile: 'debug',
      stashDir,
      files: next,
      attributes: 'B',
      now: (unitTime + 10) * 1000,
    });
    assert.deepEqual(other, { moved: 0, kept: 0, changed: 3 });
    assert.ok(!existsSync(join(target, `debug/deps/libx-${UNIT}.rmeta`)));
    assert.equal(seconds(join(root, 'crates/x/src/lib.rs')), unitTime + 10);
  } finally {
    rmSync(base, { recursive: true, force: true });
  }
});
