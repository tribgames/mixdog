import assert from 'node:assert/strict';
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync, realpathSync, lstatSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join, dirname, relative } from 'node:path';
import test from 'node:test';
import { fileURLToPath } from 'node:url';

import { parse } from 'yaml';

import {
  devTestSources,
  gateRunners,
  readWorkspace,
  SYSTEMS,
  STORE_BUILDS,
  selectCore,
  TESTS_PER_LEG,
  WINDOWS_DEV_STORE,
} from './core-select.mjs';
import { INPUT_READERS, TEST_PROGRAMS } from './core-inputs.mjs';
import { devStoreProblem } from './dev-store.mjs';

const REPOSITORY = fileURLToPath(new URL('../..', import.meta.url));
const root = realpathSync(mkdtempSync(join(tmpdir(), 'core-select-')));
test.after(() => {
  assert.equal(realpathSync(dirname(root)), realpathSync(tmpdir()));
  assert.equal(lstatSync(root).isSymbolicLink(), false);
  rmSync(root, { recursive: true, force: true });
});

function file(path, text) {
  const full = join(root, path);
  assert.ok(!relative(root, full).startsWith('..'));
  mkdirSync(join(full, '..'), { recursive: true });
  writeFileSync(full, text);
}
const tests = (n) => Array.from({ length: n }, (_, i) => `#[test]\nfn t${i}() {}\n`).join('');
const crate = (name, deps = []) => ({
  name,
  manifest_path: join(root, 'native/core/crates', name, 'Cargo.toml'),
  dependencies: deps.map((dep) => ({ name: dep })),
  targets: name === 'mixdog-relay' ? [{ kind: ['test'], 'required-features': ['test-support'] }] : [],
});
const metadata = {
  packages: [
    crate('alpha'),
    crate('beta', ['alpha']),
    crate('gamma', ['beta', 'serde']),
    crate('delta'),
    crate('mixdog-workspace-hack'),
  ],
};
file('native/core/crates/alpha/src/lib.rs', tests(3));
file('native/core/crates/alpha/tests/it.rs', tests(2));
file('native/core/crates/beta/src/lib.rs', tests(1));
file('native/core/crates/beta/tests/wire.rs', 'let p = root.join("benchmarks").join("recorded").join("wire.json");\n');
file(
  'native/core/crates/gamma/src/lib.rs',
  'const RULES: &str = include_str!("../../../../../src/defaults/rules.json");\n'
);
file('native/core/crates/delta/src/lib.rs', '#[tokio::test]\nasync fn d() {}\n');
file(
  'native/core/crates/delta/src/fixtures_tests.rs',
  'let dir = base.join("fixtures/delta-set");\n#[test]\nfn f() {}\n'
);
file('native/core/crates/mixdog-workspace-hack/src/lib.rs', '');

const select = (changed, extra = {}) => selectCore({ root, changed, metadata, ...extra });
const packages = (result) => result.core_packages.split(' ').filter(Boolean);

test('a changed library selects its crate and every crate that depends on it, through the chain', () => {
  const result = select(['native/core/crates/alpha/src/lib.rs']);
  assert.equal(result.core_scope, 'packages');
  assert.deepEqual(packages(result), ['alpha', 'beta', 'gamma']);
  assert.equal(result.core_archive_args, '-p alpha -p beta -p gamma');
  assert.equal(result.core_filter, 'package(=alpha) | package(=beta) | package(=gamma)');
});

test('a changed leaf crate selects only itself', () => {
  assert.deepEqual(packages(select(['native/core/crates/gamma/src/lib.rs'])), ['gamma']);
});

test("a change to a crate's own test target tests that crate alone: no dependent compiles it", () => {
  assert.deepEqual(packages(select(['native/core/crates/alpha/tests/it.rs'])), ['alpha']);
  assert.deepEqual(packages(select(['native/core/crates/delta/src/fixtures_tests.rs'])), ['delta']);
});

test("a crate's manifest is not a test-only file: it reaches the crates above", () => {
  assert.deepEqual(packages(select(['native/core/crates/beta/Cargo.toml'])), ['beta', 'gamma']);
});

test('shared fixtures and product inputs select all even when a literal reader is known', () => {
  for (const path of [
    `native/core/${'fixtures'}/delta-set/golden.json`,
    'benchmarks/token-lang/suite.json',
    'src/defaults/rules.json',
  ])
    assert.equal(select([path]).core_scope, 'all');
});

test('a core input selects the whole workspace, never nothing, while a listed reader of it is no crate of the workspace', () => {
  for (const path of [
    `native/core/${'fixtures'}/orphan/x.json`,
    'src/unread/file.mjs',
    'packages/protocol/src/index.ts',
    'apps/relay/deploy/coturn/turnserver.conf',
    'apps/desktop/src/shared/native-ui-catalogs.json',
    'apps/desktop/src/main/browser/fixtures/approval-classification.json',
  ]) {
    const result = select([path]);
    assert.equal(result.core_scope, 'all', path);
    assert.equal(result.core_archive_args, '--workspace');
    assert.equal(result.core_filter, 'all()');
    assert.equal(result.core_packages, '');
  }
});

test('an input with listed readers selects those crates, and the dependents of a crate whose build reads it', () => {
  const listed = [...new Set(INPUT_READERS.flatMap((entry) => [...(entry.product ?? []), ...(entry.tests ?? [])]))];
  const graph = {
    packages: [
      ...listed.map((name) => crate(name)),
      crate('above-services', ['mixdog-services']),
      crate('above-relay', ['mixdog-relay']),
    ],
  };
  for (const name of [...listed, 'above-services', 'above-relay']) file(`native/core/crates/${name}/src/lib.rs`, '');
  const pick = (changed) => select(changed, { metadata: graph });
  assert.deepEqual(packages(pick(['apps/relay/deploy/coturn/turnserver.conf'])), ['mixdog-relay']);
  assert.deepEqual(packages(pick(['packages/protocol/src/index.ts'])), [
    'mixdog-app-protocol',
    'mixdog-cli',
    'mixdog-entry',
    'mixdog-office',
    'mixdog-tui',
  ]);
  const manifest = packages(pick(['src/runtime/memory/data/runtime-manifest.json']));
  assert.ok(manifest.includes('mixdog-services') && manifest.includes('above-services'), manifest.join(' '));
  assert.ok(!packages(pick(['src/runtime/shared/config.mjs'])).includes('mixdog-services'));
  assert.deepEqual(packages(pick(['package-lock.json'])), [
    'mixdog-cli',
    'mixdog-entry',
    'mixdog-office',
    'mixdog-tui',
  ]);
  // an input no entry names, beside one that is listed, still selects every crate
  assert.equal(pick(['packages/protocol/src/index.ts', 'scripts/rust-crates-notice.mjs']).core_scope, 'all');
});

test("the build's own inputs and the gate itself reach every crate", () => {
  for (const path of [
    'native/core/Cargo.lock',
    'native/core/Cargo.toml',
    'native/core/.config/nextest.toml',
    'native/core/.cargo/config.toml',
    'native/core/build-support/dev_only.rs',
    'native/core/crates/mixdog-workspace-hack/Cargo.toml',
    'rust-toolchain.toml',
    '.github/workflows/release-gate.yml',
    '.github/actions/install-nextest/action.yml',
    'scripts/ci/core-select.mjs',
  ]) {
    assert.equal(select([path]).core_scope, 'all', path);
  }
});

test('a Node or benchmark test file outside the crates selects no archive build', () => {
  for (const path of [
    'scripts/ci/core-select.test.mjs',
    'scripts/rust-core/tree-helper.test.mjs',
    'src/runtime/x.test.mjs',
    'benchmarks/token-lang/measure-exec.test.mjs',
    'benchmarks/terminal-bench-2.1/harness/tests/test_x.py',
  ])
    assert.equal(select([path]).core_build, false, path);
  assert.equal(select(['benchmarks/token-lang/fixture.json']).core_scope, 'all');
});

test('the standalone nextest config does not select workspace builds or tests', () => {
  const config = 'native/.config/nextest-standalone.toml';
  assert.equal(select([config]).core_build, false);
  assert.deepEqual(packages(select([config, 'native/core/crates/delta/src/lib.rs'])), ['delta']);
});

test('a path outside the core inputs selects no core job, on a pull request and on a push', () => {
  for (const path of [
    'docs/internal/plan.md',
    'apps/desktop/src/renderer/app.tsx',
    'apps/relay/server.mjs',
    '.github/workflows/mobile-ios.yml',
    'CHANGELOG.md',
    'removed-shared-input.json',
  ]) {
    const result = select([path]);
    assert.equal(result.core_scope, 'none', path);
    assert.equal(result.core_build, false);
    assert.deepEqual(JSON.parse(result.core_systems), []);
  }
});

test('outside the full gate the core runs on Linux: the crates a change can affect, every crate for an input outside them', () => {
  for (const [path, scope] of [
    ['native/core/crates/delta/src/lib.rs', 'packages'],
    ['src/defaults/rules.json', 'all'],
    ['rust-toolchain.toml', 'all'],
  ]) {
    const result = select([path]);
    assert.equal(result.core_scope, scope, path);
    assert.deepEqual(JSON.parse(result.core_systems), ['linux']);
    assert.deepEqual([result.core_macos, result.core_windows], [false, false]);
    assert.deepEqual(JSON.parse(result.build_matrix_linux).include, [{ os: 'linux', runner: 'ubuntu-22.04' }]);
    assert.deepEqual(
      JSON.parse(result.core_real_matrix).include.map((entry) => entry.os),
      ['linux']
    );
  }
  assert.deepEqual(packages(select(['native/core/crates/delta/src/lib.rs'])), ['delta']);
});

test("a push's system-specific change tests its own crate, not the dependents, on the systems it is for", () => {
  const lib = 'native/core/crates/alpha/src/lib.rs';
  const on = (paths, text = '') => {
    const result = select(paths, { systemText: () => text });
    return [result.core_macos, result.core_windows, result.core_system_filter];
  };
  const mac = [true, false, 'package(=alpha)'];
  const windows = [false, true, 'package(=alpha)'];
  const both = [true, true, 'package(=alpha)'];
  const none = [false, false, ''];
  for (const [text, wanted] of [
    ['pub fn f() {}', none],
    ['#[cfg(test)]\nmod t {}\n#[cfg(not(feature = "x"))]\nfn f() {}', none],
    ['#[cfg(target_os = "linux")]\nfn f() {}', none],
    ['#[cfg(windows)]\nfn f() {}', windows],
    ['#[cfg(unix)]\nfn f() {}', mac],
    ['if cfg!(target_os = "macos") {}', mac],
    ['#[cfg_attr(\n    not(windows),\n    allow(dead_code)\n)]\nfn f() {}', both],
    ["[target.'cfg(windows)'.dependencies]", windows],
    // git gave no text
    [null, both],
  ])
    assert.deepEqual(on([lib], text), wanted, String(text));
  assert.deepEqual(on(['native/core/crates/alpha/src/exec/macos.rs']), mac);
  assert.deepEqual(on(['native/core/crates/alpha/src/sys_windows.rs']), windows);
  for (const area of ['process.rs', 'terminal/mod.rs', 'paths.rs', 'server_ensure/install.rs', 'voice/installer.rs'])
    assert.deepEqual(on([`native/core/crates/alpha/src/${area}`]), both, area);
  assert.deepEqual(on(['docs/windows.md', 'apps/desktop/src/main/terminal/x.ts']), none);
  // The dependents are tested on Linux alone; a pull request asks for no other system, the full gate for every crate on each.
  assert.deepEqual(packages(select([lib], { systemText: () => null })), ['alpha', 'beta', 'gamma']);
  assert.deepEqual([select([lib]).core_macos, select([lib]).core_windows], [false, false]);
  const all = select([lib], { all: true, systemText: () => null });
  assert.deepEqual([all.core_system_args, all.core_system_filter], ['--workspace', 'all()']);
  // Where each builds: the project's own machine while it is on; Linux keeps its own as in any other push.
  const own = select([lib], {
    systemText: () => null,
    ownMachines: ['mixdog-pc', 'mixdog-m4-build', 'mixdog-pc-linux'],
  });
  assert.deepEqual([own.macos_build, own.windows_build], ['mixdog-m4-build', 'mixdog-pc']);
  assert.equal(JSON.parse(own.test_matrix_linux).include[0].runner, 'mixdog-pc-linux');
});

test("a source without a `cfg` of its own is for the systems its module's declarations are gated for", () => {
  const dir = 'native/core/crates/gated/src';
  file(
    `${dir}/lib.rs`,
    [
      '// #[cfg(windows)] mod plain;',
      'pub mod plain;',
      '#[cfg(windows)]\npub mod live;',
      '#[cfg(target_os = "macos")]\n#[path = "other/named.rs"]\nmod renamed;',
      '#[cfg(target_os = "macos")]\nmod inline {\n    pub mod inside;\n}',
      'mod whole;',
    ].join('\n')
  );
  file(`${dir}/live/mod.rs`, 'mod deep;');
  file(`${dir}/whole.rs`, '#![cfg(windows)]\nmod part;');
  for (const path of ['plain.rs', 'live/deep.rs', 'other/named.rs', 'inline/inside.rs', 'whole/part.rs', 'orphan.rs'])
    file(`${dir}/${path}`, 'pub fn f() {}\n');
  const graph = { packages: [crate('gated')] };
  const on = (path) => {
    const result = select([`${dir}/${path}`], { metadata: graph, systemText: () => 'pub fn f() {}' });
    return [result.core_macos, result.core_windows];
  };
  for (const [path, wanted] of [
    ['plain.rs', [false, false]],
    ['orphan.rs', [false, false]],
    ['live/deep.rs', [false, true]],
    ['other/named.rs', [true, false]],
    ['inline/inside.rs', [true, false]],
    ['whole/part.rs', [false, true]],
  ])
    assert.deepEqual(on(path), wanted, path);
});

test('clippy and the plain compile run where the archive is built; doctests only for the doctest packages the selection holds', () => {
  file('native/core/crates/mixdog-core-api/src/lib.rs', '/// ```\n/// assert!(true);\n/// ```\npub fn f() {}\n');
  const withDoc = { packages: [...metadata.packages, crate('mixdog-core-api', ['alpha'])] };
  const lint = (result) => JSON.parse(result.lint_matrix).include.map((entry) => entry.os);
  assert.deepEqual(lint(select(['native/core/crates/delta/src/lib.rs'], { metadata: withDoc })), ['linux']);
  assert.deepEqual(lint(select([], { all: true, metadata: withDoc })), ['linux', 'macos', 'windows']);
  assert.deepEqual(lint(select(['docs/notes.md'], { metadata: withDoc })), []);
  assert.deepEqual(
    JSON.parse(select(['native/core/crates/delta/src/lib.rs'], { metadata: withDoc }).core_doctests),
    []
  );
  assert.deepEqual(JSON.parse(select(['native/core/crates/alpha/src/lib.rs'], { metadata: withDoc }).core_doctests), [
    'mixdog-core-api',
  ]);
  assert.deepEqual(JSON.parse(select([], { all: true, metadata: withDoc }).core_doctests), ['mixdog-core-api']);
  rmSync(join(root, 'native/core/crates/mixdog-core-api'), { recursive: true });
});

test("a stored program's key moves with the inputs its build compiles, and with no other crate", () => {
  const where = realpathSync(mkdtempSync(join(tmpdir(), 'core-store-')));
  try {
    const member = (name, deps = []) => ({
      name,
      manifest_path: join(where, 'native/core/crates', name, 'Cargo.toml'),
      dependencies: deps.map(([dep, kind = null]) => ({ name: dep, kind })),
    });
    const meta = {
      packages: [
        member('mixdog-cli', [['alpha'], ['mixdog-mcp'], ['codegen', 'build'], ['probe', 'dev']]),
        member('mixdog-relay'),
        member('alpha'),
        member('mixdog-mcp'),
        member('codegen'),
        member('probe'),
        member('named'),
        member('zeta'),
      ],
    };
    for (const crate of meta.packages) {
      const dir = join(where, 'native/core/crates', crate.name, 'src');
      mkdirSync(dir, { recursive: true });
      // a real reach into `named`; `zeta` only named in a comment and a string
      const cli =
        '// like native/core/crates/zeta\nconst PAGE: &str = include_str!("../../named/page.html");\nconst NAME: &str = "crates/zeta";\n' +
        'const MANIFEST: &str = include_str!("../../../../../src/runtime/manifest.json");\n';
      writeFileSync(join(dir, 'lib.rs'), crate.name === 'mixdog-cli' ? cli : '');
    }
    // a reach from a test file the program's build does not compile
    mkdirSync(join(where, 'native/core/crates/alpha/tests'), { recursive: true });
    writeFileSync(join(where, 'native/core/crates/alpha/tests/it.rs'), '#[path = "../../zeta/src/lib.rs"] mod zeta;\n');
    // a crate outside the workspace (not in `cargo metadata`), built from a standalone tool's sources
    const write = (path, text) => {
      mkdirSync(join(where, path, '..'), { recursive: true });
      writeFileSync(join(where, path), text);
    };
    write('native/core/Cargo.toml', '[workspace.dependencies]\nshim = { path = "crates/shim" }\n');
    write('native/core/crates/mixdog-cli/Cargo.toml', '[dependencies]\nshim.workspace = true\n');
    write('native/core/crates/shim/Cargo.toml', '[lib]\npath = "../../../mixdog-tool/src/lib.rs"\n');
    write('native/core/crates/shim/build.rs', '');
    write('native/mixdog-tool/src/lib.rs', 'mod inner;\n');
    write('native/mixdog-tool/src/inner.rs', '');
    write('native/core/crates/alpha/src/exec/tests.rs', '#[test] fn local() {}');
    // a support module its crate's tests alone compile (#[cfg(test)]), and one the product compiles
    write('native/core/crates/alpha/src/lib.rs', 'mod voice;\n');
    write(
      'native/core/crates/alpha/src/voice/mod.rs',
      '#[cfg(test)]\nmod whisper_test_support;\nmod plain_test_support;\n'
    );
    write('native/core/crates/alpha/src/voice/whisper_test_support.rs', '');
    write('native/core/crates/alpha/src/voice/plain_test_support.rs', '');
    // an OUT_DIR include resolves to the crate root, so included() matches every file of mixdog-mcp
    write(
      'native/core/crates/mixdog-mcp/src/lib.rs',
      'include!(concat!(env!("OUT_DIR"), "/google_client.rs"));\n#[cfg(test)]\nmod client_test_support;\n'
    );
    write('native/core/crates/mixdog-mcp/src/client_test_support.rs', '');
    write('native/core/crates/mixdog-mcp/tests/it/main.rs', 'mod flow;\n');
    write('native/core/crates/mixdog-mcp/tests/it/flow.rs', '#[test] fn flow() {}');
    const files = [
      'native/core/Cargo.toml',
      'native/core/crates/mixdog-cli/Cargo.toml',
      'native/core/crates/shim/Cargo.toml',
      'native/core/crates/shim/build.rs',
      'native/mixdog-tool/src/lib.rs',
      'native/mixdog-tool/src/inner.rs',
      ...meta.packages.map((crate) => `native/core/crates/${crate.name}/src/lib.rs`),
      'native/core/crates/alpha/tests/it.rs',
      'native/core/crates/alpha/src/exec/tests.rs',
      'native/core/crates/alpha/src/voice/mod.rs',
      'native/core/crates/alpha/src/voice/whisper_test_support.rs',
      'native/core/crates/alpha/src/voice/plain_test_support.rs',
      'native/core/crates/mixdog-mcp/src/client_test_support.rs',
      'native/core/crates/mixdog-mcp/tests/it/main.rs',
      'native/core/crates/mixdog-mcp/tests/it/flow.rs',
      'native/core/Cargo.lock',
      'src/runtime/manifest.json',
      'src/runtime/unread.json',
      'scripts/ci/gate.mjs',
      'docs/notes.md',
    ];
    const stage = (changed = '') =>
      files.map((path, i) => `100644 ${(path === changed ? 'f' : String(i % 10)).repeat(40)} 0\t${path}`);
    const keys = (changed) => selectCore({ root: where, changed: [], metadata: meta, stage: stage(changed) });
    const base = keys();
    assert.notEqual(base.store_key_mixdogd, base.store_key_mixdogd_dev);
    for (const path of [
      'native/core/crates/alpha/tests/it.rs',
      'native/core/crates/alpha/src/exec/tests.rs',
      'native/core/crates/alpha/src/voice/whisper_test_support.rs',
      'native/core/crates/mixdog-mcp/tests/it/main.rs',
      'native/core/crates/mixdog-mcp/tests/it/flow.rs',
    ]) {
      const edited = keys(path);
      assert.equal(edited.store_key_mixdogd_dev, base.store_key_mixdogd_dev, `dev controls rebuild for ${path}`);
      assert.equal(edited.store_key_mixdogd_nonshipping, base.store_key_mixdogd_nonshipping);
      assert.equal(edited.store_key_mixdogd, base.store_key_mixdogd, 'the shipping key leaves test sources out too');
    }
    const plain = keys('native/core/crates/alpha/src/voice/plain_test_support.rs');
    assert.notEqual(
      plain.store_key_mixdogd,
      base.store_key_mixdogd,
      'a test-named module outside #[cfg(test)] is product'
    );
    assert.notEqual(plain.store_key_mixdogd_dev, base.store_key_mixdogd_dev);
    // a #[cfg(test)] module of a crate whose include!() may read any of its files is not proved test-only
    const reached = keys('native/core/crates/mixdog-mcp/src/client_test_support.rs');
    assert.notEqual(reached.store_key_mixdogd_dev, base.store_key_mixdogd_dev);
    // and a build that compiles the left-out module is not kept under the key
    const depInfo = (file) => () =>
      `mixdogd: ${['mixdog-cli/src/main.rs', file].map((path) => join(where, 'native/core/crates', path)).join(' ')}`;
    const left = devTestSources({ root: where, metadata: meta });
    assert.match(
      devStoreProblem(where, ['mixdogd'], depInfo('alpha/src/voice/whisper_test_support.rs'), left),
      /reads native\/core\/crates\/alpha\/src\/voice\/whisper_test_support\.rs/
    );
    assert.equal(devStoreProblem(where, ['mixdogd'], depInfo('alpha/src/voice/plain_test_support.rs'), left), null);
    const production = keys('native/core/crates/alpha/src/lib.rs');
    assert.notEqual(production.store_key_mixdogd_dev, base.store_key_mixdogd_dev);
    assert.notEqual(production.store_key_mixdogd_nonshipping, base.store_key_mixdogd_nonshipping);
    for (const path of [
      'native/core/crates/alpha/src/lib.rs',
      'native/core/crates/codegen/src/lib.rs',
      'native/core/crates/named/src/lib.rs',
      'native/core/Cargo.lock',
      'src/runtime/manifest.json',
      'native/core/crates/shim/build.rs',
      'native/mixdog-tool/src/lib.rs',
      'native/mixdog-tool/src/inner.rs',
    ])
      assert.notEqual(keys(path).store_key_mixdogd, base.store_key_mixdogd, path);
    assert.equal(keys('native/mixdog-tool/src/inner.rs').store_key_relay, base.store_key_relay);
    // a dev-dependency, a crate the build does not reach, a core input no compiled source reads, this gate's scripts
    for (const path of [
      'native/core/crates/probe/src/lib.rs',
      'native/core/crates/zeta/src/lib.rs',
      'src/runtime/unread.json',
      'scripts/ci/gate.mjs',
      'docs/notes.md',
    ])
      assert.equal(keys(path).store_key_mixdogd, base.store_key_mixdogd, path);
    assert.equal(
      keys('src/runtime/manifest.json').store_key_relay,
      base.store_key_relay,
      'the relay reads no manifest'
    );
    assert.equal(keys('native/core/crates/alpha/src/lib.rs').store_key_relay, base.store_key_relay);
    assert.equal(select([]).store_key_mixdogd, undefined, 'no key without the tracked files');
    // the build spec is in the key: a build given another profile or features is another program
    for (const [field, value] of [
      ['profile', 'release-lto'],
      ['features', ['extra']],
      ['wrapper', 'sccache'],
    ]) {
      const kept = STORE_BUILDS.mixdogd[field];
      STORE_BUILDS.mixdogd[field] = value;
      try {
        const changed = keys();
        assert.notEqual(changed.store_key_mixdogd, base.store_key_mixdogd, field);
        assert.equal(changed.store_key_relay, base.store_key_relay, field);
      } finally {
        STORE_BUILDS.mixdogd[field] = kept;
      }
    }
    assert.notEqual(
      base.store_key_mixdogd_nonshipping,
      base.store_key_mixdogd,
      'the dev profile is not the release one'
    );
  } finally {
    rmSync(where, { recursive: true, force: true });
  }
});

test('a dev key may omit test edits only when every cached program excludes those sources', () => {
  const rule = (...files) =>
    `program: ${files.map((file) => join(root, 'native/core/crates', file).replaceAll(' ', '\\ ')).join(' ')}`;
  const devTestSource = devTestSources({ root, metadata });
  const check = (extra) =>
    devStoreProblem(
      root,
      ['mixdogd', 'mixdog'],
      (name) => (name === 'mixdogd' ? rule('mixdog-cli/src/main.rs') : rule('mixdog-entry/src/main.rs', extra)),
      devTestSource
    );
  assert.equal(check('mixdog-core-session/src/session/tests.rs'), null);
  // session::tests' submodules are linked too (run 50692425438 refused to save over approvals.rs): their contents stay keyed
  const linked = 'mixdog-core-session/src/session/tests/approvals.rs';
  assert.equal(check(linked), null);
  assert.equal(devTestSource(`native/core/crates/${linked}`), false);
  assert.equal(devTestSource('native/core/crates/alpha/tests/it.rs'), true);
  assert.equal(devTestSource('native/core/crates/unowned/tests/it.rs'), false, 'a file no crate owns stays keyed');
  assert.match(check('alpha/src/exec/tests.rs'), /mixdog reads native\/core\/crates\/alpha\/src\/exec\/tests\.rs/);
  assert.match(
    devStoreProblem(root, ['mixdogd'], () => '', devTestSource),
    /missing main source/
  );
});

test('a busy own machine is still chosen; an offline one is not', () => {
  const runners = [
    { name: 'mixdog-m4-build', status: 'online', busy: true },
    { name: 'mixdog-m4-build2', status: 'online', busy: true },
    { name: 'mixdog-m4-gate', status: 'offline', busy: false },
    { name: 'mixdog-pc', status: 'online', busy: true },
  ];
  assert.deepEqual(gateRunners(runners), ['mixdog-m4-build', 'mixdog-m4-build2', 'mixdog-pc']);
  const push = select([], { all: true, ownMachines: gateRunners(runners) });
  assert.deepEqual(
    [push.macos_build, push.macos_side, push.windows_build],
    ['mixdog-m4-build', 'mixdog-m4-build2', 'mixdog-pc']
  );
});

test("a push's job does not choose the signing Mac while it is busy or a release runs or waits", () => {
  const macReal = (busy, options) => {
    const runners = [
      { name: 'mixdog-m4-build2', status: 'online', busy: true },
      { name: 'mixdog-m4-gate', status: 'online', busy },
    ];
    const { core_real_matrix } = select([], { all: true, ownMachines: gateRunners(runners, options) });
    return JSON.parse(core_real_matrix).include.find(({ os }) => os === 'macos').runner;
  };
  assert.equal(macReal(false, { event: 'push', releasing: false }), 'mixdog-m4-gate');
  assert.equal(macReal(true, { event: 'push', releasing: false }), 'mixdog-m4-build2');
  assert.equal(macReal(false, { event: 'push', releasing: true }), 'mixdog-m4-build2');
  assert.equal(macReal(true, { event: 'workflow_dispatch' }), 'mixdog-m4-gate');
});

test('the full gate (a call, a manual full run) selects every crate on the three systems whatever changed', () => {
  const result = select([], { all: true });
  assert.equal(result.core_scope, 'all');
  assert.equal(result.core_tests, 3 + 2 + 1 + 1 + 1 + 0);
  assert.deepEqual(JSON.parse(result.core_systems), ['linux', 'macos', 'windows']);
  assert.deepEqual([result.core_macos, result.core_windows], [true, true]);
  // Linux's archive is one build on one runner; macOS and Windows each build in the job that tests
  assert.deepEqual(
    JSON.parse(result.build_matrix_linux).include.map((entry) => entry.os),
    ['linux']
  );
  assert.equal(result.macos_build, 'macos-15');
  assert.equal(result.windows_build, 'windows-2022');
  // a system whose own build runner is online builds there, and mixdog-m4-gate never builds core-tests
  const buildRunners = (ownMachines) => {
    const run = select([], { all: true, ownMachines });
    return [JSON.parse(run.build_matrix_linux).include[0].runner, run.macos_build, run.windows_build];
  };
  assert.deepEqual(buildRunners([]), ['ubuntu-22.04', 'macos-15', 'windows-2022']);
  assert.deepEqual(buildRunners(['mixdog-m4-gate']), ['ubuntu-22.04', 'macos-15', 'windows-2022']);
  assert.deepEqual(buildRunners(['mixdog-m4-build']), ['ubuntu-22.04', 'mixdog-m4-build', 'windows-2022']);
  assert.deepEqual(buildRunners(['mixdog-pc', 'mixdog-m4-build', 'another']), [
    'ubuntu-22.04',
    'mixdog-m4-build',
    'mixdog-pc',
  ]);
  assert.deepEqual(buildRunners(['mixdog-pc2']), ['ubuntu-22.04', 'macos-15', 'windows-2022']);
  assert.deepEqual(buildRunners(['mixdog-pc-linux']), ['mixdog-pc-linux', 'macos-15', 'windows-2022']);
  // macOS gate jobs split across mixdog-m4-build (core-tests), mixdog-m4-build2 (side and lint),
  // and mixdog-m4-gate (core-real on non-release runs, kept free on release calls for signing/packaging: theirs joins the side jobs);
  // lint never takes mixdog-m4-gate while core-real (macos) of the run is there
  const macRunners = (ownMachines, extra = {}) => {
    const run = select([], { all: true, ownMachines, ...extra });
    const of = (matrix) => JSON.parse(run[matrix]).include.find((entry) => entry.os === 'macos').runner;
    return [run.macos_build, run.macos_side, of('lint_matrix'), of('core_real_matrix')];
  };
  assert.deepEqual(macRunners([]), ['macos-15', 'macos-15', 'macos-15', 'macos-15']);
  assert.deepEqual(macRunners(['mixdog-m4-gate']), ['macos-15', 'macos-15', 'macos-15', 'mixdog-m4-gate']);
  assert.deepEqual(macRunners(['mixdog-m4-gate', 'mixdog-m4-build', 'mixdog-m4-build2', 'mixdog-pc']), [
    'mixdog-m4-build',
    'mixdog-m4-build2',
    'mixdog-m4-build2',
    'mixdog-m4-gate',
  ]);
  assert.deepEqual(macRunners(['mixdog-m4-build']), ['mixdog-m4-build', 'macos-15', 'macos-15', 'macos-15']);
  // without the signing Mac, core-real takes the release's Mac
  assert.deepEqual(macRunners(['mixdog-m4-build2']), [
    'macos-15',
    'mixdog-m4-build2',
    'mixdog-m4-build2',
    'mixdog-m4-build2',
  ]);
  // a release commit whose base passed the full gate: no crate, and the shipped mixdogd of every system
  const shipped = select([], { shipped: true });
  assert.deepEqual(
    [shipped.core, shipped.core_build, shipped.mixdogd_linux, shipped.mixdogd_windows],
    [false, false, false, false]
  );
  assert.deepEqual(
    JSON.parse(shipped.core_real_matrix).include.map((entry) => entry.os),
    ['linux', 'macos', 'windows']
  );
  // macOS and Windows each build and test in one job, on their own machine while it is on
  const onOwn = select([], { all: true, ownMachines: ['mixdog-pc', 'mixdog-m4-build'] });
  assert.equal(onOwn.macos_build, 'mixdog-m4-build');
  assert.equal(onOwn.windows_build, 'mixdog-pc');
  assert.equal(select([], { all: true, ownMachines: ['mixdog-m4-build'] }).windows_build, 'windows-2022');
  assert.deepEqual(
    [...new Set(JSON.parse(onOwn.test_matrix_linux).include.map((leg) => leg.runner))],
    ['ubuntu-22.04']
  );
  // Full gate with both mixdog-pc and mixdog-pc-linux online keeps Linux tests on hosted ubuntu-22.04 so WSL goes
  // idle after core-build-linux instead of competing with Windows builds for RAM/CPU; Linux-only runs and runs
  // without mixdog-pc still run Linux tests on mixdog-pc-linux.
  const pcAndLinuxFull = select([], { all: true, ownMachines: ['mixdog-pc', 'mixdog-pc-linux'] });
  assert.deepEqual(JSON.parse(pcAndLinuxFull.build_matrix_linux).include, [{ os: 'linux', runner: 'mixdog-pc-linux' }]);
  assert.deepEqual(
    [...new Set(JSON.parse(pcAndLinuxFull.test_matrix_linux).include.map((leg) => leg.runner))],
    ['ubuntu-22.04']
  );
  const pcAndLinuxPr = select(['native/core/crates/delta/src/lib.rs'], {
    ownMachines: ['mixdog-pc', 'mixdog-pc-linux'],
  });
  assert.deepEqual(
    JSON.parse(pcAndLinuxPr.test_matrix_linux).include.map((leg) => [leg.runner, leg.part, leg.of]),
    [['mixdog-pc-linux', 1, 1]]
  );
  const linuxOnlyOwnFull = select([], { all: true, ownMachines: ['mixdog-pc-linux'] });
  assert.deepEqual(
    JSON.parse(linuxOnlyOwnFull.test_matrix_linux).include.map((leg) => [leg.runner, leg.part, leg.of]),
    [['mixdog-pc-linux', 1, 1]]
  );
  assert.deepEqual(
    JSON.parse(result.core_real_matrix).include.map((entry) => `${entry.os}:${entry.target}`),
    ['linux:x86_64-unknown-linux-gnu', 'macos:aarch64-apple-darwin', 'windows:x86_64-pc-windows-msvc']
  );
  // core-real (linux) stays hosted; Linux lint takes mixdog-pc-linux2 unless a release call or core-tests (windows) needs that PC.
  const realAndLint = (ownMachines, opts = {}) => {
    const run = select([], { all: true, ownMachines, ...opts });
    const of = (matrix, os) => JSON.parse(run[matrix]).include.find((entry) => entry.os === os).runner;
    return [of('core_real_matrix', 'linux'), of('lint_matrix', 'linux'), of('lint_matrix', 'windows')];
  };
  assert.deepEqual(realAndLint([]), ['ubuntu-22.04', 'ubuntu-22.04', 'windows-2022']);
  assert.deepEqual(realAndLint(['mixdog-pc-linux']), ['ubuntu-22.04', 'ubuntu-22.04', 'windows-2022']);
  assert.deepEqual(realAndLint(['mixdog-pc-linux2', 'mixdog-pc2']), ['ubuntu-22.04', 'mixdog-pc-linux2', 'mixdog-pc2']);
  // while core-tests (windows) builds on mixdog-pc, the PC that hosts mixdog-pc-linux2, Linux lint runs hosted
  assert.deepEqual(realAndLint(['mixdog-pc', 'mixdog-pc-linux2', 'mixdog-pc2']), [
    'ubuntu-22.04',
    'ubuntu-22.04',
    'mixdog-pc2',
  ]);
  assert.deepEqual(realAndLint(['mixdog-pc-linux2'], { release: true, gate: 'release' }), [
    'ubuntu-22.04',
    'ubuntu-22.04',
    'windows-2022',
  ]);
  assert.deepEqual(realAndLint(['mixdog-pc-linux2', 'mixdog-pc2'], { release: true }), [
    'ubuntu-22.04',
    'ubuntu-22.04',
    'windows-2022',
  ]);
  // A push/PR Linux-only change also routes core-lint (linux) to mixdog-pc-linux2 when online
  assert.deepEqual(
    JSON.parse(
      select(['native/core/crates/delta/src/lib.rs'], { ownMachines: ['mixdog-pc-linux', 'mixdog-pc-linux2'] })
        .lint_matrix
    ).include,
    [{ os: 'linux', runner: 'mixdog-pc-linux2' }]
  );
  assert.deepEqual(
    JSON.parse(select(['native/core/crates/delta/src/lib.rs'], { ownMachines: ['mixdog-pc-linux'] }).lint_matrix)
      .include,
    [{ os: 'linux', runner: 'ubuntu-22.04' }]
  );
  const releaseLinuxOwn = select([], {
    all: true,
    release: true,
    gate: 'release',
    mixdogdDev: true,
    mixdogdWindows: true,
    ownMachines: [
      'mixdog-pc',
      'mixdog-pc2',
      'mixdog-pc-linux',
      'mixdog-pc-linux2',
      'mixdog-m4-build',
      'mixdog-m4-build2',
      'mixdog-m4-gate',
    ],
  });
  assert.deepEqual(JSON.parse(releaseLinuxOwn.build_matrix_linux).include, [
    { os: 'linux', runner: 'mixdog-pc-linux' },
  ]);
  const releaseArchive = (gate, ownMachines) =>
    JSON.parse(select([], { all: true, release: true, gate, ownMachines }).build_matrix_linux).include[0].runner;
  assert.equal(releaseArchive('release', ['mixdog-pc-linux2']), 'ubuntu-22.04');
  assert.equal(releaseArchive('', ['mixdog-pc-linux']), 'ubuntu-22.04');
  assert.deepEqual(
    [...new Set(JSON.parse(releaseLinuxOwn.test_matrix_linux).include.map((leg) => leg.runner))],
    ['ubuntu-22.04']
  );
  assert.deepEqual(JSON.parse(releaseLinuxOwn.mixdogd_matrix_linux).include, [
    { os: 'linux', runner: 'ubuntu-22.04', exe: '' },
  ]);
  assert.deepEqual(JSON.parse(releaseLinuxOwn.mixdogd_matrix_windows).include, [
    { os: 'windows', runner: 'windows-2022', exe: '.exe' },
  ]);
  // A release keeps macOS build/lint/side and core-real on the M4 build runners and frees mixdog-m4-gate for signing/packaging.
  assert.equal(releaseLinuxOwn.macos_side, 'mixdog-m4-build2');
  assert.equal(releaseLinuxOwn.macos_build, 'mixdog-m4-build');
  const macReal = (run) => JSON.parse(run.core_real_matrix).include.find((entry) => entry.os === 'macos');
  assert.deepEqual(macReal(releaseLinuxOwn), {
    os: 'macos',
    runner: 'mixdog-m4-build2',
    unix: true,
    target: 'aarch64-apple-darwin',
  });
  const releaseReal = (ownMachines, options) => macReal(select([], { release: true, ownMachines, ...options })).runner;
  for (const options of [{ all: true }, { shipped: true }]) {
    const macs = ['mixdog-m4-build', 'mixdog-m4-build2', 'mixdog-m4-gate'];
    assert.equal(releaseReal(macs, { ...options, gate: 'release' }), 'mixdog-m4-build2');
    assert.equal(releaseReal(['mixdog-m4-build', 'mixdog-m4-gate'], { ...options, gate: 'release' }), 'macos-15');
    assert.equal(releaseReal([], { ...options, gate: 'release' }), 'macos-15');
    // a call without a name does not say that the arm64 mixdogd build is over
    assert.equal(releaseReal(macs, options), 'macos-15');
  }
  assert.equal(
    JSON.parse(releaseLinuxOwn.lint_matrix).include.find((entry) => entry.os === 'linux').runner,
    'ubuntu-22.04'
  );
  assert.equal(
    JSON.parse(releaseLinuxOwn.lint_matrix).include.find((entry) => entry.os === 'macos').runner,
    'mixdog-m4-build2'
  );
  assert.equal(
    JSON.parse(releaseLinuxOwn.lint_matrix).include.find((entry) => entry.os === 'windows').runner,
    'windows-2022'
  );
  // Non-release workflow_call gates (runtime-refresh, mirror) never run mixdogd-build.yml and keep all own runners.
  for (const gateName of ['runtime-refresh', 'mirror']) {
    const nonReleaseCall = select([], {
      all: true,
      release: true,
      gate: gateName,
      mixdogdDev: true,
      mixdogdWindows: true,
      ownMachines: [
        'mixdog-pc',
        'mixdog-pc2',
        'mixdog-pc-linux',
        'mixdog-pc-linux2',
        'mixdog-m4-build',
        'mixdog-m4-build2',
        'mixdog-m4-gate',
      ],
    });
    assert.deepEqual(
      JSON.parse(nonReleaseCall.build_matrix_linux).include,
      [{ os: 'linux', runner: 'mixdog-pc-linux' }],
      gateName
    );
    assert.equal(
      JSON.parse(nonReleaseCall.core_real_matrix).include.find((entry) => entry.os === 'linux').runner,
      'ubuntu-22.04',
      gateName
    );
    assert.equal(
      JSON.parse(nonReleaseCall.core_real_matrix).include.find((entry) => entry.os === 'macos').runner,
      'mixdog-m4-gate',
      gateName
    );
    assert.deepEqual(
      JSON.parse(nonReleaseCall.mixdogd_matrix_windows).include,
      [{ os: 'windows', runner: 'mixdog-pc2', exe: '.exe' }],
      gateName
    );
    assert.equal(nonReleaseCall.macos_side, 'mixdog-m4-build2', gateName);
    assert.equal(
      JSON.parse(nonReleaseCall.lint_matrix).include.find((entry) => entry.os === 'linux').runner,
      'ubuntu-22.04',
      gateName
    );
    assert.equal(
      JSON.parse(nonReleaseCall.lint_matrix).include.find((entry) => entry.os === 'macos').runner,
      'mixdog-m4-build2',
      gateName
    );
    // the dev daemon builds on mixdog-pc2 here, so core-lint does not queue behind it there
    assert.equal(
      JSON.parse(nonReleaseCall.lint_matrix).include.find((entry) => entry.os === 'windows').runner,
      'windows-2022',
      gateName
    );
  }
  const shippedOnOwn = select([], {
    shipped: true,
    ownMachines: ['mixdog-pc-linux2', 'mixdog-pc2', 'mixdog-m4-gate'],
  });
  assert.deepEqual(
    JSON.parse(shippedOnOwn.core_real_matrix).include.map((entry) => [entry.os, entry.runner]),
    [
      ['linux', 'ubuntu-22.04'],
      ['macos', 'macos-15'],
      ['windows', 'windows-2022'],
    ]
  );
  assert.deepEqual(JSON.parse(result.core_pg_macos_profiles), [], 'the fixture holds no Postgres crate');
});

test('mixdog-pc2 never takes both the Windows dev daemon and core-lint: a stored daemon hands off on a hosted runner', () => {
  const stage = [`100644 ${'a'.repeat(40)} 0\tnative/core/crates/alpha/src/lib.rs`];
  const routed = (storedKeys) => {
    const run = select([], {
      all: true,
      mixdogdWindows: true,
      ownMachines: ['mixdog-pc', 'mixdog-pc2', 'mixdog-pc-linux'],
      stage,
      storedKeys,
    });
    return {
      key: run.store_key_mixdogd_dev,
      runners: [
        JSON.parse(run.mixdogd_matrix_windows).include[0].runner,
        JSON.parse(run.lint_matrix).include.find((entry) => entry.os === 'windows').runner,
      ],
    };
  };
  const build = routed(new Set());
  // a build keeps the PC's warm folder, and core-lint runs beside it on a hosted runner instead of queueing behind it
  assert.deepEqual(build.runners, ['mixdog-pc2', 'windows-2022']);
  // the store holds this key's programs: a 21 s hand-off on a hosted runner, and core-lint takes the PC
  assert.deepEqual(routed(new Set([`${WINDOWS_DEV_STORE}${build.key}`])).runners, ['windows-2022', 'mixdog-pc2']);
  // an entry of other inputs is no hit
  assert.deepEqual(routed(new Set([`${WINDOWS_DEV_STORE}${'0'.repeat(40)}`])).runners, ['mixdog-pc2', 'windows-2022']);
  for (const prefix of ['mixdogd-dev-windows-X64-gzip-dev-controls-', 'mixdogd-dev-windows-X64-dev-controls-']) {
    assert.deepEqual(routed(new Set([`${prefix}${build.key}`])).runners, ['mixdog-pc2', 'windows-2022']);
  }
});

test('the stored key core-select looks for is the one mixdogd-windows keeps', () => {
  const gate = parse(readFileSync(new URL('../../.github/workflows/release-gate.yml', import.meta.url), 'utf8'));
  const steps = gate.jobs['mixdogd-windows'].steps;
  const compression = steps.find((step) => step.id === 'store-compression');
  const store = steps.find((step) => step.id === 'store');
  assert.ok(compression && steps.indexOf(compression) < steps.indexOf(store));
  const key = store.with.key
    .replace('${{ matrix.os }}', 'windows')
    .replace('${{ runner.arch }}', 'X64')
    .replace('${{ steps.store-compression.outputs.flavor }}', 'zstd')
    .replace('${{ needs.changes.outputs.store_key_mixdogd_dev }}', '');
  assert.equal(key, WINDOWS_DEV_STORE);
  assert.match(
    gate.jobs.changes.steps.find((step) => step.id === 'core').run,
    new RegExp(`caches\\?key=${WINDOWS_DEV_STORE}&`)
  );
});

test('a standalone native tool, which the workspace does not list, tests the core crates that link it', () => {
  const graph = {
    packages: [
      ...metadata.packages,
      crate('linker', ['mixdog-spawn']),
      crate('above', ['linker']),
      { ...crate('scripted'), dependencies: [{ name: 'mixdog-spawn', kind: 'dev' }] },
      crate('mixdog-testkit'),
    ],
  };
  for (const name of ['linker', 'above', 'scripted', 'mixdog-testkit'])
    file(`native/core/crates/${name}/src/lib.rs`, '');
  file('native/core/crates/mixdog-spawn/Cargo.toml', 'mixdog-rt = { path = "../mixdog-rt", optional = true }\n');
  file('native/mixdog-spawn/src/lib.rs', '#[cfg(windows)]\nmod console;');
  file('native/mixdog-spawn/src/console.rs', 'pub fn f() {}');
  const source = 'native/mixdog-spawn/src/console.rs';
  const result = select([source], { metadata: graph, systemText: () => 'pub fn f() {}' });
  assert.deepEqual(packages(result), ['above', 'linker', 'mixdog-testkit', 'scripted']);
  assert.deepEqual(
    [result.core_macos, result.core_windows, result.core_system_filter],
    [false, true, 'package(=linker)']
  );
  assert.equal(select(['native/mixdog-spawn/tests/atomic_job.rs'], { metadata: graph }).core_scope, 'all');
  // What the tool itself is built from reaches the crates that link it.
  file('native/core/crates/mixdog-rt/src/lib.rs', '');
  const withRt = { packages: [...graph.packages, crate('mixdog-rt')] };
  assert.deepEqual(packages(select(['native/core/crates/mixdog-rt/src/lib.rs'], { metadata: withRt })), [
    'above',
    'linker',
    'mixdog-rt',
    'scripted',
  ]);
});

test("the relay's test-support feature is named only when the relay is built", () => {
  const withRelay = { packages: [...metadata.packages, crate('mixdog-relay')] };
  file('native/core/crates/mixdog-relay/src/lib.rs', '');
  assert.equal(
    selectCore({ root, changed: ['native/core/crates/mixdog-relay/src/lib.rs'], metadata: withRelay }).core_features,
    'mixdog-relay/test-support'
  );
  assert.equal(
    selectCore({ root, changed: ['native/core/crates/delta/src/lib.rs'], metadata: withRelay }).core_features,
    ''
  );
  assert.equal(
    selectCore({ root, changed: [], all: true, metadata: withRelay }).core_features,
    'mixdog-relay/test-support'
  );
});

test('a package-only archive gets the selected crate’s own test features on the first resolution', () => {
  const local = { ...crate('delta'), metadata: { mixdog: { 'test-features': ['probe', 'test-support'] } } };
  const metadata = { packages: [local, crate('mixdog-relay')] };
  const result = select(['native/core/crates/delta/tests/it.rs'], { metadata });
  assert.equal(result.core_archive_args, '-p delta');
  assert.equal(result.core_features, 'delta/probe,delta/test-support');
  assert.equal(
    select(['native/core/crates/mixdog-relay/src/lib.rs'], { metadata }).core_features,
    'mixdog-relay/test-support'
  );
});

// macOS and Windows have no legs: one job builds and tests on each.
const legsOf = (result) =>
  Object.fromEntries(
    SYSTEMS.filter((system) => system.maxLegs).map((system) => [
      system.os,
      JSON.parse(result[`test_matrix_${system.os}`]).include.map((leg) => `${leg.os}:${leg.part}/${leg.of}`),
    ])
  );

test('Linux gets as many test legs as a part of the crates needs, and for all of them the legs the coverage plan names', () => {
  const delta = ['native/core/crates/delta/src/lib.rs'];
  const small = select(delta);
  assert.equal(small.core_build, true);
  assert.deepEqual(legsOf(small), { linux: ['linux:1/1'] });
  const plan = JSON.parse(readFileSync(new URL('./coverage/plan.json', import.meta.url), 'utf8'));
  const planned = plan.legs.filter((leg) => leg.job === 'core-tests-linux').map((leg) => leg.id);
  const whole = legsOf(select([], { all: true })).linux;
  assert.deepEqual(
    whole.map((leg) => leg.replace('linux:', 'linux/core-tests/').replace(/\/(\d)$/, 'of$1')),
    planned
  );

  // Enough tests for three legs (Linux takes 3,000 a leg), and for more than the most a run has (Linux stops at six).
  file('native/core/crates/delta/src/many.rs', tests(TESTS_PER_LEG * 2 + 1));
  assert.equal(legsOf(select(delta)).linux.length, 3);
  file('native/core/crates/delta/src/more.rs', tests(TESTS_PER_LEG * 5));
  assert.equal(legsOf(select(delta)).linux.length, planned.length);
  rmSync(join(root, 'native/core/crates/delta/src/many.rs'));
  rmSync(join(root, 'native/core/crates/delta/src/more.rs'));
});

const daemons = (result) => ['linux', 'windows'].filter((os) => result[`mixdogd_${os}`]);

test('an empty diff still builds the Linux daemon needed by desktop replay, and no archive', () => {
  assert.deepEqual(JSON.parse(select([]).mixdogd_matrix_linux).include, []);
  const result = select([], { mixdogdDev: true });
  assert.equal(result.core, false);
  assert.equal(result.core_build, false);
  assert.deepEqual(daemons(result), ['linux']);
  assert.deepEqual(JSON.parse(result.mixdogd_matrix_linux).include, [{ os: 'linux', runner: 'ubuntu-22.04', exe: '' }]);
  assert.deepEqual(
    JSON.parse(select([], { mixdogdDev: true, ownMachines: ['mixdog-pc'] }).mixdogd_matrix_linux).include,
    [{ os: 'linux', runner: 'ubuntu-22.04', exe: '' }]
  );
  assert.deepEqual(
    JSON.parse(select([], { mixdogdDev: true, ownMachines: ['mixdog-pc-linux'] }).mixdogd_matrix_linux).include,
    [{ os: 'linux', runner: 'mixdog-pc-linux', exe: '' }]
  );
  // When core-build-linux already takes mixdog-pc-linux, mixdogd-linux stays on ubuntu-22.04 so neither queues
  const partialOnOwn = select(['native/core/crates/delta/src/lib.rs'], {
    mixdogdDev: true,
    ownMachines: ['mixdog-pc-linux'],
  });
  assert.deepEqual(JSON.parse(partialOnOwn.build_matrix_linux).include, [{ os: 'linux', runner: 'mixdog-pc-linux' }]);
  assert.deepEqual(JSON.parse(partialOnOwn.mixdogd_matrix_linux).include, [
    { os: 'linux', runner: 'ubuntu-22.04', exe: '' },
  ]);
  const fullOnOwn = select([], { all: true, mixdogdDev: true, ownMachines: ['mixdog-pc-linux'] });
  assert.deepEqual(JSON.parse(fullOnOwn.build_matrix_linux).include, [{ os: 'linux', runner: 'mixdog-pc-linux' }]);
  assert.deepEqual(JSON.parse(fullOnOwn.mixdogd_matrix_linux).include, [
    { os: 'linux', runner: 'ubuntu-22.04', exe: '' },
  ]);
  assert.deepEqual(legsOf(result), { linux: [] });
  assert.deepEqual(daemons(select([])), []);
});

test('the Windows boot asks for the Windows dev daemon alone, beside the archive when there is one', () => {
  assert.deepEqual(JSON.parse(select([]).mixdogd_matrix_windows).include, []);
  const hosted = select([], { mixdogdWindows: true });
  assert.deepEqual(daemons(hosted), ['windows']);
  assert.deepEqual(JSON.parse(hosted.mixdogd_matrix_windows).include, [
    { os: 'windows', runner: 'windows-2022', exe: '.exe' },
  ]);
  assert.deepEqual(
    JSON.parse(select([], { mixdogdWindows: true, ownMachines: ['mixdog-pc-linux'] }).mixdogd_matrix_windows).include,
    [{ os: 'windows', runner: 'windows-2022', exe: '.exe' }]
  );
  assert.deepEqual(
    JSON.parse(select([], { mixdogdWindows: true, ownMachines: ['mixdog-pc'] }).mixdogd_matrix_windows).include,
    [{ os: 'windows', runner: 'windows-2022', exe: '.exe' }]
  );
  assert.deepEqual(
    JSON.parse(select([], { mixdogdWindows: true, ownMachines: ['mixdog-pc', 'mixdog-pc2'] }).mixdogd_matrix_windows)
      .include,
    [{ os: 'windows', runner: 'mixdog-pc2', exe: '.exe' }]
  );
  // core-tests-windows builds on mixdog-pc; the dev daemon uses mixdog-pc2 when online on non-release runs,
  // and stays on windows-2022 during release calls so mixdog-pc2 stays free for mixdogd-build.yml
  const fullOnOwn = select([], { all: true, mixdogdWindows: true, ownMachines: ['mixdog-pc', 'mixdog-pc2'] });
  assert.equal(fullOnOwn.windows_build, 'mixdog-pc');
  assert.deepEqual(JSON.parse(fullOnOwn.mixdogd_matrix_windows).include, [
    { os: 'windows', runner: 'mixdog-pc2', exe: '.exe' },
  ]);
  const releaseOnOwn = select([], {
    all: true,
    release: true,
    mixdogdWindows: true,
    ownMachines: ['mixdog-pc', 'mixdog-pc2'],
  });
  assert.equal(releaseOnOwn.windows_build, 'mixdog-pc');
  assert.deepEqual(JSON.parse(releaseOnOwn.mixdogd_matrix_windows).include, [
    { os: 'windows', runner: 'windows-2022', exe: '.exe' },
  ]);
  const both = select(['native/core/crates/delta/src/lib.rs'], { mixdogdWindows: true });
  assert.equal(both.core_build, true);
  assert.deepEqual(daemons(both), ['windows']);
});

test('an archive with the entry tests selects core-entry and the Linux dev daemon without either slow Node lane', () => {
  file('native/core/crates/mixdog-entry/tests/node_free.rs', '#[test]\n#[ignore]\nfn entry() {}\n');
  const withEntry = { packages: [...metadata.packages, crate('mixdog-entry')] };
  const nextest = select(['.github/actions/install-nextest/action.yml', 'native/.config/nextest-standalone.toml'], {
    metadata: withEntry,
  });
  assert.deepEqual([nextest.core_entry, daemons(nextest)], [true, ['linux']]);
  // test legs alone need no daemon: the partitions depend on the archives only
  const other = select(['native/core/crates/delta/src/lib.rs'], { metadata: withEntry });
  assert.deepEqual([other.core, other.core_entry, daemons(other)], [true, false, []]);
});

test('a crate that includes another crate test module is selected without a Cargo dependency', () => {
  file('native/core/crates/delta/src/shared.rs', '#[path = "../../alpha/tests/it.rs"] mod shared;');
  assert.deepEqual(packages(select(['native/core/crates/alpha/tests/it.rs'])), ['alpha', 'delta']);
  assert.deepEqual(packages(select(['native/core/crates/alpha/tests/deleted.rs'])), ['alpha', 'delta']);
});

test("a test module's change tests its crate and its readers; a product change still reaches every dependent", () => {
  // kern <- kuser (normal); kread names kern's test file only in its #[cfg(test)] module; kprod names it in product code,
  // and kabove depends on kprod; kern's product #[path]-includes one file of its tests folder.
  const graph = { packages: [crate('kern'), crate('kuser', ['kern']), crate('kread'), crate('kreadtop', ['kread'])] };
  const withProduct = { packages: [...graph.packages, crate('kprod'), crate('kabove', ['kprod'])] };
  file(
    'native/core/crates/kern/src/lib.rs',
    'pub fn f() {}\nmod run;\n#[path = "run/tests/linked.rs"]\nmod linked;\n#[cfg(test)]\nmod tests {\n    #[test]\n    fn t() { let s = "}"; }\n}\n'
  );
  // run.rs declares its tests folder under #[cfg(test)], the folder its case: proved test-only; its feature module is not
  file(
    'native/core/crates/kern/src/run.rs',
    '#[cfg(test)]\nmod tests;\n#[cfg(any(test, feature = "x"))]\nmod feature_tests;\n// mod commented_tests;\n'
  );
  file('native/core/crates/kern/src/run/tests.rs', 'mod case;\n');
  file('native/core/crates/kern/src/run/tests/case.rs', tests(1));
  file('native/core/crates/kern/src/run/tests/linked.rs', '');
  file('native/core/crates/kern/src/run/feature_tests.rs', tests(1));
  file('native/core/crates/kern/src/run/commented_tests.rs', tests(1));
  file('native/core/crates/kern/src/run/undeclared_tests.rs', tests(1));
  for (const name of ['kuser', 'kreadtop', 'kabove']) file(`native/core/crates/${name}/src/lib.rs`, '');
  file(
    'native/core/crates/kread/src/lib.rs',
    'pub fn r() {}\n#[cfg(test)]\nmod tests {\n    const DIR: &str = "native/core/crates/kern/src/run/tests/case.rs";\n}\n'
  );
  file(
    'native/core/crates/kprod/src/lib.rs',
    'pub const P: &str = "native/core/crates/kern/src/run/tests/other.rs";\n'
  );
  const pick = (path) => select([path], { metadata: graph });
  assert.deepEqual(packages(pick('native/core/crates/kern/src/run/tests/case.rs')), ['kern', 'kread']);
  // a product reader of the test file still carries it to its dependents
  assert.deepEqual(packages(select(['native/core/crates/kern/src/run/tests/case.rs'], { metadata: withProduct })), [
    'kabove',
    'kern',
    'kprod',
    'kread',
  ]);
  // a test-named module not proved test-only (feature-gated, declared only in a comment, not declared) is product
  for (const name of ['feature_tests', 'commented_tests', 'undeclared_tests'])
    assert.deepEqual(packages(pick(`native/core/crates/kern/src/run/${name}.rs`)), ['kern', 'kread', 'kuser'], name);
  // a test file the crate's product includes is product
  const linked = pick('native/core/crates/kern/src/run/tests/linked.rs');
  assert.deepEqual(packages(linked), ['kern', 'kread', 'kuser']);
  // the reader in kread's #[cfg(test)] module is no product reader: kreadtop is never selected
  assert.deepEqual(packages(pick('native/core/crates/kern/src/lib.rs')), ['kern', 'kread', 'kuser']);
});

test('a dev dependency, a test-only reader and a prose mention do not carry a change to further crates', () => {
  const dev = (name, deps, devDeps) => ({
    ...crate(name, deps),
    dependencies: [...deps.map((dep) => ({ name: dep })), ...devDeps.map((dep) => ({ name: dep, kind: 'dev' }))],
  });
  // base <- user (normal); base <- probe (dev only) <- above (normal); walker's tests walk base's folder; walker <- top
  const graph = {
    packages: [
      crate('base'),
      crate('user', ['base']),
      dev('probe', [], ['base']),
      crate('above', ['probe']),
      crate('walker'),
      crate('top', ['walker']),
      crate('prose'),
    ],
  };
  for (const name of ['base', 'user', 'probe', 'above', 'walker', 'top'])
    file(`native/core/crates/${name}/src/lib.rs`, '');
  file('native/core/crates/walker/tests/guard.rs', 'const LIBRARIES: &[&str] = &["base"];\n');
  file('native/core/crates/prose/src/lib.rs', '// see base/src/lib.rs\n/// (`base` owns it)\nfn f() {}\n');
  assert.deepEqual(packages(select(['native/core/crates/base/src/lib.rs'], { metadata: graph })), [
    'base',
    'probe',
    'user',
    'walker',
  ]);
});

test('a selection whose tests start a program of another package takes that package too, whatever selected them', () => {
  const real = readWorkspace({ root: REPOSITORY });
  const chosen = (path) => packages(selectCore({ root: REPOSITORY, changed: [path] }));
  for (const [source, { packages: needed }] of Object.entries(TEST_PROGRAMS)) {
    const owner = real.find((entry) => source.startsWith(`${entry.dir}/`));
    const selected = chosen(source);
    assert.ok(selected.includes(owner.name), source);
    for (const name of needed) assert.ok(selected.includes(name), `${source}: ${name} in ${selected.join(' ')}`);
  }
  // an input that selects the terminal UI's tests alone, no crate mixdogd is built from
  for (const input of ['packages/protocol/src/index.ts', 'packages/protocol-client/src/rows.ts', 'bin/mixdog.mjs']) {
    const selected = chosen(input);
    assert.ok(selected.includes('mixdog-tui') && selected.includes('mixdog-cli'), `${input}: ${selected.join(' ')}`);
  }
});

test('gated target features and the real worker binary travel with the archive', () => {
  const worker = crate('mixdog-exthost-worker');
  worker.targets = [{ kind: ['bin'], 'required-features': ['test-support'] }];
  file('native/core/crates/mixdog-exthost-worker/src/lib.rs', '');
  const result = selectCore({
    root,
    changed: ['native/core/crates/gamma/src/lib.rs'],
    metadata: { packages: [...metadata.packages, worker] },
  });
  assert.ok(packages(result).includes('mixdog-exthost-worker'));
  assert.match(result.core_features, /mixdog-exthost-worker\/test-support/);
});

test('the Postgres-backed tests get a Linux leg per profile whose crate the archive holds, and macOS profiles outside a pull request', () => {
  const withPg = (...names) => {
    for (const name of names) file(`native/core/crates/${name}/src/lib.rs`, tests(1));
    return { packages: [...metadata.packages, ...names.map((name) => crate(name))] };
  };
  const legs = (result) => JSON.parse(result.core_pg_matrix).include.map((leg) => `${leg.os}:${leg.profile}`);
  const macos = (result) => JSON.parse(result.core_pg_macos_profiles);
  const both = withPg('mixdog-services', 'mixdog-app-server-daemon');
  const all = selectCore({ root, changed: [], all: true, metadata: both });
  assert.equal(all.core_pg, true);
  assert.deepEqual(legs(all), ['linux:services-pg', 'linux:pg']);
  assert.deepEqual(macos(all), ['services-pg', 'pg']);
  // a pull request that changes the services crate: its profile on Linux; the daemon is not in the archive; no macOS profiles
  const services = selectCore({ root, changed: ['native/core/crates/mixdog-services/src/lib.rs'], metadata: both });
  assert.deepEqual(legs(services), ['linux:services-pg']);
  assert.deepEqual(macos(services), []);
  // a change elsewhere in the workspace selects neither crate: no Postgres job
  const other = select(['native/core/crates/delta/src/lib.rs']);
  assert.deepEqual([other.core_pg, other.core_pg_matrix], [false, '{"include":[]}']);
  assert.equal(selectCore({ root, changed: [], metadata: both }).core_pg, false);
});
