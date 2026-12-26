import assert from 'node:assert/strict';
import { execFile } from 'node:child_process';
import { createHash } from 'node:crypto';
import { lstat, mkdir, mkdtemp, readFile, readdir, readlink, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join, relative, resolve } from 'node:path';
import test from 'node:test';
import { promisify } from 'node:util';

import { extractAll, statFile } from '@electron/asar';
import { createAsarPackage } from './asar-pack.mjs';

import {
  asarPath,
  assertBuiltOutputPathsInAsar,
  assertPackagedProductionDependencyClosure,
  binaryGroup,
  bundleChanges,
  changedPlanGroups,
  coreGroup,
  currentCoreInputs,
  decidePlan,
  deployKind,
  extractStagedShell,
  fastDirectAsarOptions,
  fastDirectRuntimeIdentityFiles,
  hashInstalledRuntime,
  hashTree,
  coreInputs,
  hashBrowserImportNativeTools,
  koffiBindingPath,
  MissingProductionDependencyError,
  packageExcludesOutputFile,
  packagingManifestForFingerprint,
  planForceFullForMissingProductionDependency,
  runtimePackageFileForFingerprint,
  stagedShellDiscardedPaths,
  targetInputs,
} from './dev-fast-direct.mjs';
import {
  DEFAULT_RENDERER_WATCH_IDLE_MS,
  MIN_RENDERER_WATCH_IDLE_MS,
  resolveRendererWatchIdleMs,
} from './dev-renderer-watch-config.mjs';

const repoRoot = resolve(import.meta.dirname, '../../..');
const groups = Object.fromEntries(
  ['renderer', 'main', 'preload', 'core', 'runtime', 'runtimeDependencies', 'package'].map((name) => [
    name,
    { hash: `${name}-same`, newestMtimeMs: 10 },
  ])
);
const coreName = process.platform === 'win32' ? 'mixdogd.exe' : 'mixdogd';
const askpassName = process.platform === 'win32' ? 'mixdog-askpass.exe' : 'mixdog-askpass';
groups.core = {
  ...groups.core,
  files: { [coreName]: 'mixdogd-same', [askpassName]: 'askpass-same' },
  templates: 'templates-same',
};
const installed = { coreExe: 'mixdogd-same', coreAskpass: 'askpass-same', coreTemplates: 'templates-same' };
const previous = {
  schemaVersion: 4,
  groups: Object.fromEntries(Object.entries(groups).map(([name, value]) => [name, { hash: value.hash }])),
};

test('ASAR API paths always use native separators', () => {
  const expected = join('out', 'main', 'index.js');
  assert.equal(asarPath('out\\main\\index.js'), expected);
  assert.equal(asarPath('out/main/index.js'), expected);
});

test('FastDirect identifies the installed runtime by its real files: the package ships no runtime archive', () => {
  const modules = join('C:', 'Mixdog', 'resources', 'runtime.asar.unpacked', 'node_modules');
  assert.deepEqual(fastDirectRuntimeIdentityFiles(join('C:', 'Mixdog', 'resources')), [
    join(modules, 'mixdog', 'package.json'),
    join(modules, 'mixdog-core-closure.json'),
  ]);
});

test('FastDirect notices changed dependency bytes even when both runtime manifests are unchanged', async (t) => {
  const resources = await mkdtemp(join(tmpdir(), 'mixdog-fast-runtime-hash-'));
  t.after(() => rm(resources, { recursive: true, force: true }));
  const modules = join(resources, 'runtime.asar.unpacked', 'node_modules');
  await mkdir(join(modules, 'dependency'), { recursive: true });
  const file = join(modules, 'dependency', 'index.js');
  await writeFile(file, 'original');
  const before = await hashInstalledRuntime(resources);
  await writeFile(file, 'changed');
  assert.notEqual(await hashInstalledRuntime(resources), before);
});

test('FastDirect renderer and main inputs cover consumed changelogs and Vite plugins', () => {
  const has = (group, path) => targetInputs[group].some((input) => resolve(input) === resolve(repoRoot, path));
  assert.ok(has('renderer', 'CHANGELOG.md'));
  assert.ok(has('renderer', 'changelog/ko.md'));
  assert.ok(has('renderer', 'changelog/pictures'));
  assert.ok(!has('renderer', 'changelog'));
  assert.ok(!has('renderer', 'apps/desktop/scripts/dev-linked-assets.ts'));
  assert.ok(has('main', 'apps/desktop/node_modules/echarts/dist/echarts.min.js'));
  assert.ok(has('renderer', 'apps/desktop/node_modules/echarts/dist/echarts.min.js'));
  assert.ok(has('main', 'apps/desktop/node_modules/mermaid/dist/mermaid.min.js'));
  assert.ok(targetInputs.main.some((path) => path.endsWith('Pretendard-Medium.subset.woff2')));
  assert.ok(has('renderer', 'apps/desktop/scripts/chunk-prefetch.ts'));
  assert.ok(has('renderer', 'apps/desktop/scripts/remote-webrtc-sender-csp.mjs'));
  assert.ok(has('main', 'apps/desktop/scripts/computer-source-assets.mjs'));
});

test('FastDirect shell applies the full package output exclusions', () => {
  assert.equal(packageExcludesOutputFile('out/main/capture-window.js'), true);
  assert.equal(packageExcludesOutputFile('out/renderer/assets/index-abc.js.map'), true);
  assert.equal(packageExcludesOutputFile('out/main/index.js'), false);
});

test('FastDirect fingerprints browser importer source and installed native tools', async (context) => {
  assert.ok(targetInputs.runtime.some((path) => path.endsWith(join('native', 'mixdog-browser-import'))));
  // The secure-desktop helper ships in native-tools too: a crate change must
  // refresh the prepared runtime FastDirect installs.
  assert.ok(targetInputs.runtimeDependencies.some((path) => path.endsWith(join('native', 'mixdog-secure-desktop'))));
  const root = await mkdtemp(join(tmpdir(), 'mixdog-fast-direct-native-tools-'));
  context.after(() => rm(root, { recursive: true, force: true }));
  const missingHash = await hashBrowserImportNativeTools(root);
  await writeFile(join(root, 'mixdog-browser-import.exe'), 'fixture');
  const presentHash = await hashBrowserImportNativeTools(root);
  assert.notEqual(presentHash, missingHash);
});

test('FastDirect keeps Electron ESM entry points packed', async (context) => {
  const root = await mkdtemp(join(tmpdir(), 'mixdog-fast-direct-asar-'));
  context.after(() => rm(root, { recursive: true, force: true }));
  const staging = join(root, 'staging');
  const archive = join(root, 'app.asar');
  const files = [
    'out/main/index.js',
    'out/preload/index.js',
    'out/renderer/index.html',
    'node_modules/koffi/index.cjs',
    koffiBindingPath,
    'node_modules/koffi-lookalike/index.js',
  ];
  for (const file of files) {
    const target = join(staging, asarPath(file));
    await mkdir(join(target, '..'), { recursive: true });
    await writeFile(target, file);
  }

  await createAsarPackage(staging, archive, fastDirectAsarOptions());

  const unpacked = (file) => Boolean(statFile(archive, asarPath(file), false).unpacked);
  assert.equal(unpacked('out/main/index.js'), false);
  assert.equal(unpacked('out/preload/index.js'), false);
  assert.equal(unpacked('out/renderer/index.html'), true);
  assert.equal(unpacked('node_modules/koffi-lookalike/index.js'), false);
  // koffi is listed in the archive, its bytes in app.asar.unpacked.
  for (const file of ['node_modules/koffi/index.cjs', koffiBindingPath]) {
    assert.equal(unpacked(file), true, file);
    assert.equal(await readFile(join(`${archive}.unpacked`, asarPath(file)), 'utf8'), file);
  }
});

test('FastDirect rejects a plan when build inputs changed before staging', () => {
  assert.deepEqual(changedPlanGroups(groups, structuredClone(groups)), []);
  const changedGroups = structuredClone(groups);
  changedGroups.main.hash = 'main-new';
  changedGroups.runtime.hash = 'runtime-new';
  assert.deepEqual(changedPlanGroups(groups, changedGroups), ['main', 'runtime']);
});

test('a plan is current only while the core inputs it builds from are: sources, Office templates, a prebuilt binary', async (context) => {
  const planned = { ...structuredClone(groups), core: { ...structuredClone(groups.core), sources: 'sources-same' } };
  const current = (core = {}) => ({
    ...structuredClone(groups),
    core: { sources: 'sources-same', templates: 'templates-same', ...core },
  });
  assert.deepEqual(changedPlanGroups(planned, current()), []);
  assert.deepEqual(changedPlanGroups(planned, current({ sources: 'sources-new' })), ['core']);
  assert.deepEqual(changedPlanGroups(planned, current({ templates: 'templates-new' })), ['core']);
  const binaryPlan = { ...planned, core: { ...planned.core, binary: 'mixdogd', hash: 'built' } };
  assert.deepEqual(changedPlanGroups(binaryPlan, current({ hash: 'built' })), []);
  assert.deepEqual(changedPlanGroups(binaryPlan, current({ hash: 'rebuilt' })), ['core']);

  // Read from a checkout: a Rust or a template edit is a different core input.
  const base = await mkdtemp(join(tmpdir(), 'mixdog-core-inputs-'));
  context.after(() => rm(base, { recursive: true, force: true }));
  const checkout = async (name, { rust, template }) => {
    const root = join(base, name);
    const templates = join(root, 'native', 'core', 'crates', 'mixdog-office-design', 'assets', 'templates');
    await mkdir(join(root, 'native', 'core', 'src'), { recursive: true });
    await mkdir(templates, { recursive: true });
    await writeFile(join(root, 'native', 'core', 'src', 'lib.rs'), rust);
    await writeFile(join(templates, 'deck.pptx'), template);
    await promisify(execFile)('git', ['init', '-q'], { cwd: root });
    return currentCoreInputs({}, root);
  };
  const planning = await checkout('planning', { rust: 'fn a() {}', template: 't1' });
  const unchanged = await checkout('unchanged', { rust: 'fn a() {}', template: 't1' });
  const rustEdit = await checkout('rust-edit', { rust: 'fn b() {}', template: 't1' });
  const templateEdit = await checkout('template-edit', { rust: 'fn a() {}', template: 't2' });
  assert.deepEqual(changedPlanGroups({ core: planning }, { core: unchanged }), []);
  assert.deepEqual(changedPlanGroups({ core: planning }, { core: rustEdit }), ['core']);
  assert.deepEqual(changedPlanGroups({ core: planning }, { core: templateEdit }), ['core']);
  assert.notEqual(templateEdit.templates, planning.templates);
});

test('renderer build cache stays warm briefly and then releases memory', () => {
  assert.equal(resolveRendererWatchIdleMs(undefined), DEFAULT_RENDERER_WATCH_IDLE_MS);
  assert.equal(resolveRendererWatchIdleMs(1), MIN_RENDERER_WATCH_IDLE_MS);
  assert.equal(resolveRendererWatchIdleMs(90_000), 90_000);
});

test('unchanged installed build is a no-op', () => {
  assert.deepEqual(decidePlan({ previous, groups, installedMatches: true, installed }), {
    full: false,
    targets: [],
    core: false,
    runtime: false,
    runtimeMode: 'none',
    changed: {
      renderer: false,
      main: false,
      preload: false,
      core: false,
      runtime: false,
      runtimeDependencies: false,
      package: false,
    },
  });
});

test('an explicit release version forces a shell rebuild without rebuilding unchanged runtime', () => {
  const plan = decidePlan({ previous, groups, installedMatches: true, installed, forceFull: true });
  assert.equal(plan.full, true);
  assert.deepEqual(plan.targets, []);
  assert.equal(plan.changed.package, true);
  assert.equal(plan.changed.runtime, false);
  assert.equal(plan.changed.core, false);
});

test('renderer-only change builds only renderer', () => {
  const changedGroups = structuredClone(groups);
  changedGroups.renderer.hash = 'renderer-new';
  const plan = decidePlan({ previous, groups: changedGroups, installedMatches: true, installed });
  assert.deepEqual(plan.targets, ['renderer']);
  assert.equal(plan.full, false);
  assert.equal(plan.core, false);
  assert.equal(plan.runtime, false);
});

test('a core change swaps only the core; a runtime change swaps only the package root', () => {
  const coreGroups = structuredClone(groups);
  coreGroups.core.files[coreName] = 'mixdogd-new';
  const core = decidePlan({ previous, groups: coreGroups, installedMatches: true, installed });
  assert.deepEqual(core.targets, []);
  assert.equal(core.core, true);
  assert.equal(core.runtime, false);
  assert.equal(core.full, false);

  const runtimeGroups = structuredClone(groups);
  runtimeGroups.runtime.hash = 'runtime-new';
  const runtime = decidePlan({ previous, groups: runtimeGroups, installedMatches: true, installed });
  assert.deepEqual(runtime.targets, []);
  assert.equal(runtime.core, false);
  assert.equal(runtime.runtime, true);
  assert.equal(runtime.runtimeMode, 'code');
  assert.equal(runtime.full, false);
});

test('runtime dependency changes take the complete directory build', () => {
  const changedGroups = structuredClone(groups);
  changedGroups.runtime.hash = 'runtime-new';
  changedGroups.runtimeDependencies.hash = 'dependencies-new';
  const plan = decidePlan({ previous, groups: changedGroups, installedMatches: true, installed });
  assert.equal(plan.full, true);
  assert.equal(plan.runtime, false);
  assert.equal(plan.core, false);
});

test('packaging change falls back to the complete directory build', () => {
  const changedGroups = structuredClone(groups);
  changedGroups.package.hash = 'package-new';
  const plan = decidePlan({ previous, groups: changedGroups, installedMatches: true, installed });
  assert.equal(plan.full, true);
  assert.deepEqual(plan.targets, []);
});

test('an install this script did not deploy last is replaced completely', () => {
  // No state: a Node-core install, or a fresh machine.
  assert.equal(decidePlan({ previous: null, groups, installedMatches: false }).full, true);
  // A state of the previous schema (the Node daemon era), even when the installed files match it.
  assert.equal(
    decidePlan({ previous: { ...previous, schemaVersion: 2 }, groups, installedMatches: true, installed }).full,
    true
  );
  // Installed files that moved since the last deploy.
  assert.equal(decidePlan({ previous, groups, installedMatches: false }).full, true);
});

test('a prebuilt core is stamped with what mixdogd.d reads: vendored crates, the crates beside the workspace, include_str! targets', () => {
  const root = join('checkout');
  const inputs = coreInputs(root).map((path) => relative(root, path).replaceAll('\\', '/'));
  const covered = (file) => inputs.some((input) => file === input || file.startsWith(`${input}/`));
  for (const expected of [
    'native/core/Cargo.lock',
    'native/core/vendor/regress/src/lib.rs',
    'native/core/crates/mixdog-cli/src/main.rs',
    'native/mixdog-spawn/src/tasks.rs',
    'native/mixdog-graph/rules/calls/bash.yml',
    'native/mixdog-patch/src/lib.rs',
    'native/mixdog-secure-desktop/src/protocol.rs',
    'src/defaults/agents.json',
    'src/runtime/shared/secret-search.json',
    'src/runtime/agent/orchestrator/tools/graph-manifest.json',
    'apps/desktop/src/shared/native-ui-catalogs.json',
    'apps/desktop/build/mixdog.ico',
  ]) {
    assert.ok(covered(expected), expected);
  }
});

const kindPlan = (overrides = {}) => ({
  full: false,
  targets: ['renderer'],
  core: false,
  runtime: false,
  ...overrides,
});

test('a shell update starts the installed core under the new app without rebuilding it', () => {
  assert.equal(deployKind(kindPlan()), 'core');
});

test('a deploy restarts the core when only its bytes, its package root or its relay change', () => {
  assert.equal(deployKind(kindPlan({ targets: [], core: true })), 'core');
  assert.equal(deployKind(kindPlan({ targets: [], runtime: true })), 'core');
  assert.equal(deployKind(kindPlan({ targets: [] }), { relayEnvChanged: true }), 'core');
  assert.equal(deployKind(kindPlan({ full: true })), 'full');
  assert.equal(deployKind(kindPlan({ targets: [] })), 'noop');
});

test('the core is swapped exactly when the built programs differ from the installed ones', () => {
  const with_ = (artifact) => ({ ...groups, core: { ...coreGroup(artifact), templates: 'templates-same' } });
  const sameFiles = { [coreName]: 'mixdogd-same', [askpassName]: 'askpass-same' };
  const same = decidePlan({
    previous,
    groups: with_({ digest: 'digest-1', dir: 'a', files: sameFiles }),
    installedMatches: true,
    installed,
  });
  assert.equal(same.core, false, 'an edit cargo found irrelevant to the programs leaves the core running');
  const built = decidePlan({
    previous,
    groups: with_({ digest: 'digest-2', dir: 'b', files: { ...sameFiles, [askpassName]: 'askpass-new' } }),
    installedMatches: true,
    installed,
  });
  assert.equal(built.core, true);
});

test('what decides a core swap is the installed core, never a marker the last deploy recorded', async (context) => {
  // Two -CoreBinary deploys in a row both recorded `pending` before; the second binary was then skipped.
  const recordedPending = { ...previous, groups: { ...previous.groups, core: { hash: 'pending' } } };
  const pending = { ...groups, core: { hash: 'pending', templates: 'templates-same' } };
  assert.equal(
    decidePlan({ previous: recordedPending, groups: pending, installedMatches: true, installed }).core,
    true,
    'a build still running is not the installed core'
  );
  const dir = await mkdtemp(join(tmpdir(), 'mixdog-core-binary-'));
  context.after(() => rm(dir, { recursive: true, force: true }));
  await writeFile(join(dir, coreName), 'second binary');
  await writeFile(join(dir, askpassName), 'askpass');
  const second = { ...groups, core: { ...(await binaryGroup(join(dir, coreName))), templates: 'templates-same' } };
  assert.equal(decidePlan({ previous: recordedPending, groups: second, installedMatches: true, installed }).core, true);
  const nowInstalled = {
    ...installed,
    coreExe: second.core.files[coreName],
    coreAskpass: second.core.files[askpassName],
  };
  assert.equal(
    decidePlan({ previous: recordedPending, groups: second, installedMatches: true, installed: nowInstalled }).core,
    false
  );
});

test('an edit of the Office templates alone deploys the core group, which copies them', () => {
  const edited = structuredClone(groups);
  edited.core.templates = 'templates-edited';
  const plan = decidePlan({ previous, groups: edited, installedMatches: true, installed });
  assert.equal(plan.core, true);
  assert.equal(deployKind({ ...plan, installed: { coreExe: 'mixdogd-same' } }), 'core');
});

test('the templates are hashed with their contents, so an edited template is a different core group', async (context) => {
  const dir = await mkdtemp(join(tmpdir(), 'mixdog-templates-'));
  context.after(() => rm(dir, { recursive: true, force: true }));
  await writeFile(join(dir, 'deck.pptx'), 'one');
  const before = await hashTree(dir);
  await writeFile(join(dir, 'deck.pptx'), 'two');
  assert.notEqual(await hashTree(dir), before);
  assert.equal(await hashTree(join(dir, 'missing')), '');
});

test('an Electron target is rebuilt when a file it bundled from outside its folders changed (the protocol client)', async (context) => {
  const root = await mkdtemp(join(tmpdir(), 'mixdog-fast-bundle-'));
  context.after(() => rm(root, { recursive: true, force: true }));
  const rel = 'packages/protocol-client/src/session-state.ts';
  await mkdir(join(root, 'packages', 'protocol-client', 'src'), { recursive: true });
  await writeFile(join(root, ...rel.split('/')), 'export const v = 1;\n');
  const digest = createHash('sha256').update('export const v = 1;\n').digest('hex');
  const recorded = { main: { [rel]: digest }, preload: { [rel]: digest }, renderer: { [rel]: digest } };
  assert.deepEqual(await bundleChanges(recorded, root), { main: false, preload: false, renderer: false });
  await writeFile(join(root, ...rel.split('/')), 'export const v = 2;\n');
  assert.deepEqual(await bundleChanges(recorded, root), { main: true, preload: true, renderer: true });
  // A deploy that recorded nothing for a target cannot tell: it rebuilds it.
  await writeFile(join(root, ...rel.split('/')), 'export const v = 1;\n');
  assert.equal((await bundleChanges({ main: recorded.main }, root)).renderer, true);
  const plan = decidePlan({ previous, groups, installedMatches: true, installed, bundleChanged: { renderer: true } });
  assert.deepEqual(plan.targets, ['renderer']);
});

test('developer scripts do not invalidate the packaged application', () => {
  const first = packagingManifestForFingerprint({
    name: '@mixdog/desktop',
    main: './out/main/index.js',
    scripts: { test: 'node --test one.test.mjs' },
    dependencies: { ws: '^8.21.1' },
  });
  const second = packagingManifestForFingerprint({
    name: '@mixdog/desktop',
    main: './out/main/index.js',
    scripts: { test: 'node --test one.test.mjs two.test.mjs' },
    dependencies: { ws: '^8.21.1' },
  });
  assert.deepEqual(first, second);
  assert.equal('scripts' in first, false);
});

test('runtime package metadata still invalidates the packaged application', () => {
  const normalized = packagingManifestForFingerprint({
    scripts: { test: 'node --test' },
    dependencies: { ws: '^9.0.0' },
  });
  assert.deepEqual(normalized, { dependencies: { ws: '^9.0.0' } });
});

test('runtime fingerprint excludes developer-only package files but keeps build inputs', () => {
  assert.equal(runtimePackageFileForFingerprint(join(repoRoot, 'scripts', 'bench', 'trace.mjs')), false);
  assert.equal(runtimePackageFileForFingerprint(join(repoRoot, 'scripts', 'release-gate.mjs')), true);
  assert.equal(runtimePackageFileForFingerprint(join(repoRoot, 'scripts', 'runtime-dependency-cache-key.mjs')), true);
  assert.equal(
    runtimePackageFileForFingerprint(join(repoRoot, 'scripts', 'lib', 'stage-postgres-runtime-windows.ps1')),
    true
  );
  assert.equal(runtimePackageFileForFingerprint(join(repoRoot, 'scripts', 'local-only.ps1')), false);
});

async function packProductionDependencyFixture(context, files) {
  const root = await mkdtemp(join(tmpdir(), 'mixdog-fast-direct-prod-deps-'));
  context.after(() => rm(root, { recursive: true, force: true }));
  const staging = join(root, 'staging');
  for (const [relative, contents] of Object.entries(files)) {
    const target = join(staging, ...relative.split('/'));
    await mkdir(join(target, '..'), { recursive: true });
    await writeFile(target, typeof contents === 'string' ? contents : `${JSON.stringify(contents)}\n`);
  }
  const archive = join(root, 'app.asar');
  await createAsarPackage(staging, archive, {});
  return { root, archive };
}

test('packaged production dependency closure accepts a complete tree', async (context) => {
  const { archive } = await packProductionDependencyFixture(context, {
    'package.json': {
      name: 'app',
      dependencies: { 'electron-updater': '1.0.0' },
    },
    'node_modules/electron-updater/package.json': {
      name: 'electron-updater',
      dependencies: { 'fs-extra': '1.0.0' },
    },
    'node_modules/fs-extra/package.json': {
      name: 'fs-extra',
      dependencies: { 'graceful-fs': '1.0.0' },
    },
    'node_modules/graceful-fs/package.json': { name: 'graceful-fs' },
  });
  await assertPackagedProductionDependencyClosure(archive);
});

test('packaged production dependency closure names a missing transitive chain', async (context) => {
  const { archive } = await packProductionDependencyFixture(context, {
    'package.json': {
      name: 'app',
      dependencies: { 'electron-updater': '1.0.0' },
    },
    'node_modules/electron-updater/package.json': {
      name: 'electron-updater',
      dependencies: { 'fs-extra': '1.0.0' },
    },
    'node_modules/fs-extra/package.json': {
      name: 'fs-extra',
      dependencies: { 'graceful-fs': '1.0.0' },
    },
  });
  await assert.rejects(
    () => assertPackagedProductionDependencyClosure(archive),
    (error) => {
      assert.equal(error instanceof MissingProductionDependencyError, true);
      assert.deepEqual(error.chain, ['electron-updater', 'fs-extra', 'graceful-fs']);
      assert.equal(
        error.message,
        'Packaged app.asar is missing production dependency electron-updater > fs-extra > graceful-fs'
      );
      assert.equal(planForceFullForMissingProductionDependency(error), true);
      return true;
    }
  );
});

test('packaged production dependency closure allows a missing optional dependency', async (context) => {
  const { archive } = await packProductionDependencyFixture(context, {
    'package.json': {
      name: 'app',
      dependencies: { ws: '1.0.0' },
      optionalDependencies: { 'optional-native': '1.0.0' },
    },
    'node_modules/ws/package.json': { name: 'ws' },
  });
  await assertPackagedProductionDependencyClosure(archive);
});

test('packaged production dependency closure resolves nested node_modules', async (context) => {
  const { archive } = await packProductionDependencyFixture(context, {
    'package.json': {
      name: 'app',
      dependencies: { a: '1.0.0' },
    },
    'node_modules/a/package.json': {
      name: 'a',
      dependencies: { b: '1.0.0' },
    },
    'node_modules/a/node_modules/b/package.json': { name: 'b' },
  });
  await assertPackagedProductionDependencyClosure(archive);
});

test('packaged production dependency closure accepts asarUnpack packages from the sibling tree', async (context) => {
  const { archive } = await packProductionDependencyFixture(context, {
    'package.json': {
      name: 'app',
      dependencies: {
        ws: '1.0.0',
        koffi: '1.0.0',
      },
    },
    'node_modules/ws/package.json': { name: 'ws' },
  });
  const unpackedJson = join(`${archive}.unpacked`, 'node_modules', 'koffi', 'package.json');
  await mkdir(join(unpackedJson, '..'), { recursive: true });
  await writeFile(
    unpackedJson,
    `${JSON.stringify({
      name: 'koffi',
    })}\n`
  );
  await assertPackagedProductionDependencyClosure(archive);
});

test('packaged production dependency closure accepts an explicit unpacked allow-list', async (context) => {
  const { archive } = await packProductionDependencyFixture(context, {
    'package.json': {
      name: 'app',
      dependencies: { koffi: '1.0.0' },
    },
  });
  await assertPackagedProductionDependencyClosure(archive, {
    unpackedPackages: ['koffi'],
  });
});

test('a packed package.json parse error does not fall through to the unpacked tree', async (context) => {
  const { archive } = await packProductionDependencyFixture(context, {
    'package.json': '{not-json',
  });
  const unpackedJson = join(`${archive}.unpacked`, 'package.json');
  await mkdir(join(unpackedJson, '..'), { recursive: true });
  await writeFile(unpackedJson, `${JSON.stringify({ name: 'app' })}\n`);
  await assert.rejects(
    () => assertPackagedProductionDependencyClosure(archive),
    (error) => {
      assert.equal(error instanceof MissingProductionDependencyError, false);
      assert.equal(error instanceof SyntaxError, true);
      return true;
    }
  );
});

test('a corrupt asar is not treated as a missing production dependency for planning', async (context) => {
  const root = await mkdtemp(join(tmpdir(), 'mixdog-fast-direct-corrupt-asar-'));
  context.after(() => rm(root, { recursive: true, force: true }));
  const archive = join(root, 'app.asar');
  await writeFile(archive, 'not an asar archive');
  await assert.rejects(
    () => assertPackagedProductionDependencyClosure(archive),
    (error) => {
      assert.equal(error instanceof MissingProductionDependencyError, false);
      assert.throws(() => planForceFullForMissingProductionDependency(error));
      return true;
    }
  );
});

// An installed shell in miniature: packed files, unpacked files inside and
// outside the paths staging discards.
const stagedShellFixtureFiles = {
  'package.json': '{"name":"installed-shell"}\n',
  'node_modules/keep/index.js': 'packed keep\n',
  'node_modules/keep/native.node': 'kept binding\n',
  'out/main/index.js': 'main\n',
  'out/main/helper.cjs': 'helper\n',
  'out/renderer/index.html': '<html></html>\n',
  'out/renderer/assets/nls.messages.de-DtwwLlEk.js': 'locale\n',
};

async function packStagedShellFixture(context) {
  const root = await mkdtemp(join(tmpdir(), 'mixdog-fast-direct-staged-shell-'));
  context.after(() => rm(root, { recursive: true, force: true }));
  const source = join(root, 'source');
  for (const [file, content] of Object.entries(stagedShellFixtureFiles)) {
    const target = join(source, asarPath(file));
    await mkdir(join(target, '..'), { recursive: true });
    await writeFile(target, content);
  }
  const archive = join(root, 'app.asar');
  await createAsarPackage(source, archive, {
    unpack: '{helper.cjs,*.node}',
    unpackDir: asarPath('out/renderer'),
  });
  // The fixture is only meaningful while these land where the defect lives: an
  // unpacked file the staging keeps, and unpacked files under a discarded path.
  assert.equal(Boolean(statFile(archive, asarPath('node_modules/keep/native.node'), false).unpacked), true);
  assert.equal(
    Boolean(statFile(archive, asarPath('out/renderer/assets/nls.messages.de-DtwwLlEk.js'), false).unpacked),
    true
  );
  assert.equal(Boolean(statFile(archive, asarPath('package.json'), false).unpacked), false);
  return { root, archive };
}

// What dev-fast-direct did before selective extraction: extract everything, then
// delete the paths the staging replaces.
async function extractThenDiscard(archive, destination) {
  extractAll(archive, destination);
  for (const discarded of stagedShellDiscardedPaths) {
    await rm(join(destination, discarded), { recursive: true, force: true });
  }
}

async function describeTree(root) {
  const rows = [];
  const walk = async (dir) => {
    const entries = (await readdir(dir, { withFileTypes: true })).sort((left, right) =>
      left.name.localeCompare(right.name)
    );
    for (const entry of entries) {
      const path = join(dir, entry.name);
      const key = relative(root, path).replaceAll('\\', '/');
      if (entry.isSymbolicLink()) {
        rows.push(`link ${key} -> ${(await readlink(path)).replaceAll('\\', '/')}`);
      } else if (entry.isDirectory()) {
        rows.push(`dir  ${key}`);
        await walk(path);
      } else {
        const mode = ((await lstat(path)).mode & 0o777).toString(8);
        rows.push(`file ${key} ${mode} ${await readFile(path, 'utf8')}`);
      }
    }
  };
  await walk(root);
  return rows;
}

test('FastDirect staging extracts exactly the tree extract-then-discard produced', async (context) => {
  const { root, archive } = await packStagedShellFixture(context);
  const baseline = join(root, 'baseline');
  const staged = join(root, 'staged');

  await extractThenDiscard(archive, baseline);
  await extractStagedShell(archive, staged);

  const expected = await describeTree(baseline);
  assert.deepEqual(await describeTree(staged), expected);
  // The comparison only means something if the fixture kept a packed file, kept
  // an unpacked file, and dropped the whole `out/` tree.
  assert.ok(
    expected.some((row) => row.startsWith('file package.json ') && row.endsWith('{"name":"installed-shell"}\n'))
  );
  assert.ok(
    expected.some((row) => row.startsWith('file node_modules/keep/native.node ') && row.endsWith('kept binding\n'))
  );
  assert.equal(
    expected.some((row) => row.includes('out/')),
    false
  );
});

test('a quarantined unpacked file under a discarded path no longer aborts FastDirect staging', async (context) => {
  const { root, archive } = await packStagedShellFixture(context);
  const healthy = join(root, 'healthy');
  await extractStagedShell(archive, healthy);
  const expected = await describeTree(healthy);

  // Windows Defender removed exactly this kind of renderer asset from the
  // installed app; the staging replaces the whole `out/` tree anyway.
  await rm(join(`${archive}.unpacked`, asarPath('out/renderer/assets/nls.messages.de-DtwwLlEk.js')));
  assert.throws(() => extractAll(archive, join(root, 'extract-all')), /nls\.messages\.de-DtwwLlEk\.js/);

  const staged = join(root, 'staged');
  await extractStagedShell(archive, staged);
  assert.deepEqual(await describeTree(staged), expected);
});

test('FastDirect staging still fails when a file it keeps is unreadable', async (context) => {
  const { root, archive } = await packStagedShellFixture(context);
  await rm(join(`${archive}.unpacked`, 'node_modules', 'keep', 'native.node'));
  await assert.rejects(() => extractStagedShell(archive, join(root, 'staged')), /native\.node/);
});

test('packagingManifestForFingerprint ignores synthetic snapshot packageManager while keeping real ones', () => {
  const plain = packagingManifestForFingerprint({ name: 'mixdog', scripts: { a: '1' } });
  const snapshot = packagingManifestForFingerprint({
    name: 'mixdog',
    packageManager: 'traversal@0.0.0',
    scripts: { a: '2' },
  });
  const realPm = packagingManifestForFingerprint({ name: 'mixdog', packageManager: 'npm@10.0.0' });
  assert.deepEqual(plain, snapshot);
  assert.notDeepEqual(plain, realPm);
});

test('after the swap the install is checked against the deploy that recorded it: a replaced core is named', async (context) => {
  const dir = await mkdtemp(join(tmpdir(), 'mixdog-fast-verify-'));
  context.after(() => rm(dir, { recursive: true, force: true }));
  const install = join(dir, 'install');
  const resources = join(install, 'resources');
  await mkdir(join(resources, 'runtime.asar.unpacked', 'node_modules', 'mixdog'), { recursive: true });
  await mkdir(join(resources, 'core'), { recursive: true });
  await writeFile(join(resources, 'app.asar'), 'shell');
  await writeFile(join(resources, 'runtime.asar.unpacked', 'node_modules', 'mixdog', 'package.json'), '{}');
  const coreName = process.platform === 'win32' ? 'mixdogd.exe' : 'mixdogd';
  await writeFile(join(resources, 'core', coreName), 'core-1');
  const coreDigest = createHash('sha256').update('core-1').digest('hex');
  const plan = join(dir, 'plan.json');
  const state = join(dir, 'state.json');
  await writeFile(
    plan,
    JSON.stringify({
      full: false,
      targets: [],
      source: { commit: 'c0ffee' },
      groups: { core: { hash: 'digest', artifactDir: dir, files: { [coreName]: coreDigest } } },
    })
  );
  const helper = join(import.meta.dirname, 'dev-fast-direct.mjs');
  const run = (action) =>
    promisify(execFile)(process.execPath, [
      helper,
      `--action=${action}`,
      `--install-dir=${install}`,
      `--state=${state}`,
      `--plan=${plan}`,
    ]);
  await run('commit');
  const verified = JSON.parse((await run('verify-installed')).stdout);
  assert.equal(verified.source.commit, 'c0ffee');
  await writeFile(join(resources, 'core', coreName), 'core-2');
  await assert.rejects(run('verify-installed'), /coreExe, coreArtifact differ/);
});

test("a prebuilt core is taken only when it was built with the statistics' address", async (context) => {
  const dir = await mkdtemp(join(tmpdir(), 'mixdog-core-binary-'));
  context.after(() => rm(dir, { recursive: true, force: true }));
  const source = join(dir, 'source');
  await mkdir(join(source, 'native', 'core'), { recursive: true });
  await promisify(execFile)('git', ['init', '-q'], { cwd: source });
  await writeFile(join(source, 'native', 'core', 'Cargo.toml'), '[workspace]\n');
  const binary = join(dir, 'release', 'mixdogd.exe');
  await mkdir(join(dir, 'release', 'deps'), { recursive: true });
  await writeFile(binary, 'core');
  const run = (action) =>
    promisify(execFile)(process.execPath, [
      join(import.meta.dirname, 'dev-fast-direct.mjs'),
      `--action=${action}`,
      `--install-dir=${dir}`,
      `--source-root=${source}`,
      `--binary=${binary}`,
    ]);
  const depInfo = (hash) => join(dir, 'release', 'deps', `mixdog_app_server_daemon-${hash}.d`);
  const without = /not known to be built with MIXDOG_STATS_RELEASE=1/;
  await assert.rejects(run('stamp-core-binary'), without);
  await writeFile(depInfo('1'), 'a.rlib: lib.rs\n\n# env-dep:MIXDOG_STATS_RELEASE\n');
  await assert.rejects(run('stamp-core-binary'), without);
  await writeFile(depInfo('1'), 'a.rlib: lib.rs\n\n# env-dep:MIXDOG_STATS_RELEASE=1\n');
  await writeFile(depInfo('test'), 'a.exe: lib.rs\n\n# env-dep:MIXDOG_STATS_RELEASE\n');
  await run('stamp-core-binary');
  await run('assert-core-binary');
  // A stamp of the time before it named the build's environment.
  const [hash] = (await readFile(`${binary}.source-hash`, 'utf8')).split(' ');
  await writeFile(`${binary}.source-hash`, `${hash}\n`);
  await assert.rejects(run('assert-core-binary'), without);
  await run('stamp-core-binary');
  await writeFile(depInfo('2'), 'b.rlib: lib.rs\n\n# env-dep:MIXDOG_STATS_RELEASE\n');
  await assert.rejects(run('stamp-core-binary'), without);
});

test('assertBuiltOutputPathsInAsar passes on complete built output and rejects chunk-relative preload paths', async (context) => {
  const validFiles = {
    'out/main/index.js':
      "const p = join(import.meta.dirname, '../preload/index.js'); const r = join(import.meta.dirname, '../renderer/index.html');",
    'out/main/chunks/browser.js': "const p = builtPreloadPath('browser-page.js');",
    'out/main/chunks/visualize.js': "const a = resolveVisualizeVendorAssetPath('mermaid.min.js', 'mermaid');",
    'out/preload/index.js': '',
    'out/preload/computer-overlay.js': '',
    'out/preload/remote-window.js': '',
    'out/preload/browser-page.js': '',
    'out/preload/browser-site.js': '',
    'out/preload/desktop-pet.js': '',
    'out/preload/host-confirm.js': '',
    'out/preload/remote-webrtc-sender.js': '',
    'out/renderer/index.html': '',
    'out/renderer/desktop-pet.html': '',
    'out/renderer/remote-webrtc-sender.html': '',
    'out/main/assets/echarts.min.js': '',
    'out/main/assets/mermaid.min.js': '',
  };
  const valid = await packProductionDependencyFixture(context, validFiles);
  const report = assertBuiltOutputPathsInAsar(valid.archive);
  assert.equal(report.chunksChecked, 2);

  // A chunk resolving ../preload via __dirname lands in out/main/preload and must fail verification.
  const brokenChunk = await packProductionDependencyFixture(context, {
    ...validFiles,
    'out/main/chunks/overlay.js': "const bad = join(__dirname, '../preload', 'computer-overlay.js');",
  });
  assert.throws(
    () => assertBuiltOutputPathsInAsar(brokenChunk.archive),
    /out\/main\/chunks\/overlay\.js.*out\/main\/preload\/computer-overlay\.js/
  );
});
