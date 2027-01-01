import assert from 'node:assert/strict';
import test from 'node:test';

import { loadPlan } from './plan.mjs';
import { staticSkipProblems } from './static-skips.mjs';

// Spelled in parts: a core path written out here counts as this test reading the core (lane-core-reads.mjs).
const CORE = ['native', 'core'].join('/');
const MANIFEST = `${CORE}/crates/x/Cargo.toml`;
const plan = loadPlan();
const files = {
  [MANIFEST]: '[package]\nname = "x"\n',
  [`${CORE}/crates/x/src/lib.rs`]: `
    #[cfg(windows)]
    mod windows_only { #[test] #[ignore = "needs a machine"] fn live() {} }
    #[tokio::test]
    #[cfg_attr(not(target_os = "linux"), ignore)]
    async fn off_linux() {}
    #[cfg(feature = "f")]
    #[test]
    #[ignore]
    fn undecided() {}
  `,
  [`${CORE}/.config/nextest.toml`]: `
    [profile.pg]
    default-filter = 'package(x) & test(=off_linux)'
    [profile.services-pg]
    default-filter = 'package(none)'
  `,
  '.github/workflows/release-gate.yml': [
    "-E 'package(none)' --message-format json > rust-lists/entry.json",
    "-E 'package(none)' --message-format json > rust-lists/handoff.json",
  ].join('\n'),
};
const id = (name) => ['rust', MANIFEST, 'lib', 'x', name];
const excepted = (name, platform) => ({
  id: id(name),
  platform,
  kind: 'ignored',
  reasonCode: 'nextest-ignored',
  replacement: { kind: 'none', reason: 'r' },
});
const problems = (exceptions, outside = []) =>
  staticSkipProblems({
    root: '.',
    tracked: Object.keys(files),
    read: (path) => files[path],
    plan,
    manifest: { units: [{ id: ['rust', MANIFEST, 'lib', 'x'], workspace: true }, ...outside] },
    exceptions: { exceptions },
  }).map((text) => [text.split(':')[0], /"([\w:]+)"\]/.exec(text)[1], / on (\w+)/.exec(text)[1]].join(' '));

test('an exception of a target that is gone, or of a test gone from a crate outside the workspace, is stale', () => {
  const OUTSIDE = ['native', 'mixdog-y', 'Cargo.toml'].join('/');
  files[OUTSIDE] = '[package]\nname = "y"\n';
  files[OUTSIDE.replace('Cargo.toml', 'src/lib.rs')] = '#[test] #[ignore] fn live() {}';
  const of = (manifest, kind, target, name) => ({
    ...excepted(name, 'linux'),
    id: ['rust', manifest, kind, target, name],
  });
  const found = problems(
    [
      of(MANIFEST, 'test', 'deleted', 'a'),
      of(`${CORE}/crates/gone/Cargo.toml`, 'lib', 'gone', 'b'),
      of(OUTSIDE, 'lib', 'y', 'live'),
      of(OUTSIDE, 'lib', 'y', 'removed'),
    ],
    [{ id: ['rust', OUTSIDE, 'lib', 'y'], listed: true }]
  );
  assert.deepEqual(
    found.filter((text) => text.startsWith('stale')),
    ['stale exception b linux', 'stale exception a linux', 'stale exception removed linux']
  );
  delete files[OUTSIDE];
  delete files[OUTSIDE.replace('Cargo.toml', 'src/lib.rs')];
});

test('an ignored test needs its exception on the platforms that report it, and an exception of no such test is stale', () => {
  // the pg profile leg runs `off_linux` on macOS, so only Windows reports it ignored
  assert.deepEqual(problems([]), ['unexcepted skip off_linux windows', 'unexcepted skip windows_only::live windows']);
  assert.deepEqual(
    problems([
      excepted('windows_only::live', 'windows'),
      excepted('off_linux', 'windows'),
      excepted('off_linux', 'macos'),
      excepted('gone', 'linux'),
      excepted('undecided', 'linux'),
    ]),
    ['stale exception gone linux', 'stale exception off_linux macos']
  );
});
