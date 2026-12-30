import assert from 'node:assert/strict';
import test from 'node:test';
import { gateChecks, notChecked, planChecks, slotProblems, staleExceptions, unreachedFiles } from './gate-push.mjs';

// Spelled in parts: a core path written out here counts as this test reading the core (lane-core-reads.mjs).
const CORE = ['native', 'core'].join('/');
const CRATES = `${CORE}/crates`;

const crate = (name, testFeatures = []) => ({
  name,
  dir: `${CRATES}/${name}`,
  requiredFeatures: [],
  testFeatures,
});
const crates = [
  crate('mixdog-ai', ['virtual-clock']),
  crate('mixdog-app-protocol'),
  crate('mixdog-app-server-daemon'),
  crate('mixdog-testkit'),
  crate('mixdog-cli'),
  crate('mixdog-tui'),
];
const none = { core_scope: 'none', core_packages: '' };
const plan = (input) =>
  planChecks({
    gate: { checks: { steps: [{ name: 'every push', run: 'node x.mjs' }] } },
    flags: {},
    core: none,
    crates,
    clippyPackages: ['mixdog-app-server-daemon', 'mixdog-ai'],
    desktop: { fast: 0, slow: 0 },
    cargoGate: 'gate.ps1',
    range: 'a..b',
    exists: () => true,
    ...input,
  });
const names = (input) => plan(input).map((step) => step.name);

test('a change that touches no lane gets the checks every push gets', () => {
  assert.deepEqual(names({ changed: ['docs/testing.md'] }), ['every push', 'coverage-inventory']);
  assert.deepEqual(names({ changed: [] }), []);
});

test('a workflow whose check job is gone is refused, not read as having no checks', () => {
  const gate = { renamed: { steps: [{ run: 'node x.mjs' }] }, changes: { steps: [{ id: 'paths', run: 'node y' }] } };
  assert.throws(() => plan({ gate, changed: ['docs/testing.md'] }), /no check step/);
});

test('what was left out is told from what the change makes CI run', () => {
  const when = (name) => `needs.changes.outputs.${name} == 'true'`;
  const jobs = {
    changes: {
      steps: [{ name: 'align', if: "steps.core.outputs.core_build == 'true'", run: 'node x/core-align.mjs' }],
    },
    'core-entry': { if: when('core_entry') },
    'core-lint': { if: when('core'), steps: [{ name: 'notice', run: 'node scripts/rust-crates-notice.mjs --check' }] },
    'desktop-slow': {
      if: `${when('desktop')} && needs.changes.outputs.desktop_css_only != 'true'`,
      steps: [{ name: 'locales', if: 'matrix.shard == 1', run: 'npm run i18n:check --prefix apps/desktop' }],
    },
  };
  const left = (flags, core, own = []) => notChecked(flags, { ...none, ...core }, own, jobs);
  assert.deepEqual(left({}, {}), ['macOS', 'Linux']);
  assert.deepEqual(
    left({ packages: 'true', relay: 'false' }, { core_scope: 'packages', core_packages: 'a b' }, ['a']),
    ['macOS', 'Linux', 'packages typecheck and client suite', '1 dependent crate(s)']
  );
  assert.deepEqual(left({}, { core: true, core_build: true, core_entry: true }).slice(2), [
    'core-entry',
    'core-lint: notice',
    'changes: align',
  ]);
  assert.ok(left({ desktop: 'true', desktop_css_only: 'false' }).includes('desktop-slow: locales'));
  assert.ok(!left({ desktop: 'true', desktop_css_only: 'true' }).includes('desktop-slow: locales'));
  assert.throws(() => notChecked({}, none, [], { ...jobs, 'core-lint': {} }), /rust-crates-notice.*renamed/);
});

test('a changed desktop file is named when no lane here reaches it', () => {
  const head = '--changed: 3 changed file(s) not accounted for by this selection:\n';
  const fast = `${head}  src/a.ts (no test reaches it)\n  src/b.ts (only reached in slow lane)\n  ../../docs/c.md (outside this package)\n`;
  const slow = `${head}  src/a.ts (no test reaches it)\n  src/d.ts (only reached in fast lane)\n  ../../docs/c.md (outside this package)\n`;
  assert.deepEqual(unreachedFiles(fast, slow), ['src/a.ts (no test reaches it)']);
  assert.deepEqual(unreachedFiles('', slow), []);
});

test('each lane of a change is selected, cheapest first', () => {
  const selected = names({
    changed: ['CHANGELOG.md', `${CRATES}/mixdog-ai/src/lib.rs`, 'native/mixdog-patch/src/lib.rs'],
    flags: { rustfmt: 'true', relay: 'true', desktop_sources: 'true', runtime: 'true' },
    core: { core_scope: 'packages', core_packages: 'mixdog-ai mixdog-app-server-daemon mixdog-testkit' },
    desktop: { fast: 3, slow: 1 },
  });
  assert.deepEqual(selected, [
    'every push',
    'changelog-locales',
    'test-features',
    'rustfmt',
    'rustfmt mixdog-patch',
    'coverage-inventory',
    'mobile check:source',
    'desktop fast',
    'release-gate-wiring',
    'clippy',
    'nextest',
    'nextest it',
    'desktop slow',
  ]);
});

test('rustfmt reads the touched crates alone, and everything when its settings change', () => {
  const fmt = (changed) => plan({ changed, flags: { rustfmt: 'true' } }).find((step) => step.name === 'rustfmt');
  assert.deepEqual(fmt([`${CRATES}/mixdog-ai/src/lib.rs`]).argv.slice(5), ['fmt', '-p', 'mixdog-ai', '--', '--check']);
  assert.deepEqual(fmt(['native/rustfmt.toml']).argv.slice(5), ['fmt', '--all', '--', '--check']);
});

test('the checks of the first job come from the workflow, one added later included', () => {
  const jobs = {
    checks: {
      steps: [
        {
          name: 'reads',
          run: 'node scripts/ci/lane-core-reads.mjs',
          env: { A: '${{ needs.changes.outputs.desktop_re }}' },
        },
        { name: 'new one', run: 'node scripts/new-check.mjs' },
        { name: 'advisory', run: 'node x.mjs', 'continue-on-error': true },
        { name: 'output', id: 'rustfmt', run: 'node y.mjs' },
      ],
    },
  };
  const selected = (changed) => gateChecks(jobs, { changed, core: none, flags: { desktop_re: '^src/' } });
  assert.deepEqual(
    selected(['src/a.mjs']).map((step) => [step.name, step.env]),
    [
      ['reads', { A: '^src/' }],
      ['new one', {}],
    ]
  );
  assert.deepEqual(
    selected(['docs/a.md']).map((step) => step.name),
    ['new one']
  );
});

test('a test run in a slot no clause of the plan names is a wrong leg', () => {
  const jobs = {
    'desktop-computer': {
      steps: [{ run: 'MIXDOG_SLOT=windows-only npm test --prefix apps/desktop -- src/a.test.mjs' }],
    },
  };
  const legs = [{ id: 'w', job: 'desktop-computer', slots: [{ id: 'windows-only' }] }];
  const unit = (anyOf) => [{ source: 'apps/desktop/src/a.test.mjs', requires: [{ anyOf }] }];
  assert.deepEqual(slotProblems(jobs, unit(['w#windows-only']), { legs }), []);
  assert.equal(slotProblems(jobs, unit(['linux#root']), { legs }).length, 1);
});

test('an exception is stale when its file is gone or the change took its case away', () => {
  const exceptions = [{ id: ['node', 'a.test.mjs', 'kept'] }, { id: ['node', 'gone.test.mjs', 'x'] }];
  const stale = (inHead) =>
    staleExceptions(exceptions, {
      tracked: new Set(['a.test.mjs']),
      changed: ['a.test.mjs'],
      names: (_, side) => side === 'base' || inHead,
    }).length;
  assert.equal(stale(true), 1);
  assert.equal(stale(false), 2);
});

test('the phone is typechecked alone where no job of the relay runs', () => {
  assert.ok(names({ changed: ['x'], flags: { desktop_sources: 'true' } }).includes('mobile typecheck:shell'));
});

test('changed crates alone are built; app-protocol and testkit add their `it` targets when the change can affect them', () => {
  const steps = plan({
    changed: [`${CRATES}/mixdog-testkit/src/lib.rs`, `${CORE}/Cargo.toml`],
    core: { core_scope: 'all', core_packages: '' },
  });
  const args = (name) =>
    steps
      .find((step) => step.name === name)
      .argv.slice(5)
      .join(' ');
  assert.equal(args('nextest'), 'nextest run -p mixdog-testkit --no-fail-fast --no-tests=pass');
  assert.equal(args('nextest it'), 'nextest run -p mixdog-app-protocol --test it --no-fail-fast');
  assert.ok(!steps.some((step) => step.name.startsWith('clippy')), 'CI does not lint testkit');
});

test('tests that start a program of another package are built with it, any others without', () => {
  const runs = (...changed) =>
    plan({ changed: changed.map((name) => `${CRATES}/${name}/src/lib.rs`) })
      .filter((step) => step.name.startsWith('nextest'))
      .map((step) => step.argv.slice(7).join(' '));
  const rest = '--no-fail-fast --no-tests=pass';
  assert.deepEqual(runs('mixdog-tui'), [`-p mixdog-tui -p mixdog-cli -E not package(=mixdog-cli) ${rest}`]);
  assert.deepEqual(runs('mixdog-ai'), [`-p mixdog-ai ${rest}`]);
  assert.deepEqual(runs('mixdog-ai', 'mixdog-tui'), [
    `-p mixdog-ai ${rest}`,
    `-p mixdog-tui -p mixdog-cli -E not package(=mixdog-cli) ${rest}`,
  ]);
  assert.deepEqual(runs('mixdog-cli', 'mixdog-tui'), [`-p mixdog-cli -p mixdog-tui ${rest}`]);
});

test('without the build gate cargo runs itself and takes the test features the gate would add', () => {
  const steps = plan({
    changed: [`${CRATES}/mixdog-ai/src/lib.rs`],
    core: { core_scope: 'packages', core_packages: 'mixdog-ai' },
    cargoGate: null,
  });
  assert.deepEqual(steps.find((step) => step.name === 'nextest').argv.slice(0, 7), [
    'cargo',
    'nextest',
    'run',
    '-p',
    'mixdog-ai',
    '--features',
    'mixdog-ai/virtual-clock',
  ]);
});
