import assert from 'node:assert/strict';
import { execFile } from 'node:child_process';
import { createHash } from 'node:crypto';
import { lstat, mkdir, mkdtemp, readFile, readdir, readlink, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join, relative } from 'node:path';
import test from 'node:test';
import { promisify } from 'node:util';

import { extractAll, statFile } from '@electron/asar';
import { createAsarPackage } from './asar-pack.mjs';

import {
  asarPath,
  assertBuiltOutputPathsInAsar,
  assertPackagedProductionDependencyClosure,
  changedPlanGroups,
  coreGroup,
  currentCoreInputs,
  decidePlan,
  extractStagedShell,
  hashInstalledRuntime,
  MissingProductionDependencyError,
  planForceFullForMissingProductionDependency,
  stagedShellDiscardedPaths,
} from './dev-fast-direct.mjs';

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
