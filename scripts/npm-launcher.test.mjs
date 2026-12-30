// The `mixdog` command of the npm package (bin/mixdog.mjs, bin/native-layout.mjs): it starts the program of the runtime in
// the user's cache (bin/runtime.mjs), fetching it at first use, and an install made by 1.4.5 reaches it through src/cli.mjs.
import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { EventEmitter, once } from 'node:events';
import { copyFileSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join } from 'node:path';
import test from 'node:test';
import { fileURLToPath } from 'node:url';

import { launchPlan, provisionedPlan, readyPlan, startPlan } from '../bin/mixdog.mjs';
import { SUPPORTED_KEYS, ensureNativeLayout, nativeCandidates } from '../bin/native-layout.mjs';
import { programFile, runtimeCacheRoot, runtimeFolder } from '../bin/runtime.mjs';
import { PLATFORMS } from './npm-platforms.mjs';
import { LEGACY_ENTRY, runtimeManifest, writeRuntimeArchive } from './npm-runtime-assets.mjs';
import { programContents, runtimeEntry, writePackage, writeReadyRuntime } from './npm-test-fixture.mjs';

const root = dirname(dirname(fileURLToPath(import.meta.url)));
const rootManifest = JSON.parse(readFileSync(join(root, 'package.json'), 'utf8'));
const scratch = () => mkdtempSync(join(tmpdir(), 'mixdog-npm-test-'));
const sep = (path) => path.split('\\').join('/');

test('the keys the launcher selects are the platforms the release builds a runtime for', () => {
  assert.deepEqual([...SUPPORTED_KEYS].sort(), PLATFORMS.map(({ key }) => key).sort());
});

test('a manifest write that fails partway leaves the manifest a core of another install reads whole', () => {
  const dir = scratch();
  try {
    const folder = join(dir, 'runtime');
    mkdirSync(folder);
    const layout = (install, write) =>
      ensureNativeLayout({
        folder,
        packageRoot: join(dir, install, 'node_modules', 'mixdog'),
        platform: 'linux',
        arch: 'x64',
        exists: () => false,
        write,
      });
    layout('a');
    const before = readFileSync(join(folder, 'js-runtime.json'), 'utf8');
    const full = (path, text) => {
      writeFileSync(path, text.slice(0, 5));
      throw Object.assign(new Error('ENOSPC: no space left on device, write'), { code: 'ENOSPC' });
    };
    assert.throws(() => layout('b', full), /ENOSPC/);
    assert.equal(readFileSync(join(folder, 'js-runtime.json'), 'utf8'), before);
    assert.deepEqual(readdirSync(folder), ['js-runtime.json']);
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});

const unsupportedHost = `${process.platform}-${process.arch} is not a platform mixdog supports`;
function hostKey() {
  const candidate = PLATFORMS.find(({ key }) => nativeCandidates().includes(key));
  if (!candidate) {
    assert.ok(
      !nativeCandidates().some((key) => SUPPORTED_KEYS.includes(key)),
      `${process.platform}-${process.arch} is supported and has no candidate`
    );
  }
  return candidate;
}

/** An installed package of 1.0.0 whose runtime for this host is in the cache of `data`, its `mixdog` a copy of node. */
function installWithRuntime(dir, candidate) {
  // `mixdog -p <script>` runs the script.
  const contents = {
    ...programContents(candidate.platform),
    [programFile('mixdog', candidate.platform)]: readFileSync(process.execPath),
  };
  const entry = runtimeEntry({ key: candidate.key, version: '1.0.0', contents });
  const packageRoot = writePackage(join(dir, 'node_modules', 'mixdog'), {
    version: '1.0.0',
    targets: { [candidate.key]: entry },
  });
  const data = join(dir, 'data');
  return { packageRoot, data, folder: writeReadyRuntime({ data, key: candidate.key, entry, contents }) };
}

test('the launcher, and the command an install made by 1.4.5 links to, start the program of the runtime in the cache', (t) => {
  const candidate = hostKey();
  if (!candidate) return t.skip(unsupportedHost);
  const dir = scratch();
  try {
    const { packageRoot, data, folder } = installWithRuntime(dir, candidate);
    const env = { ...process.env, MIXDOG_DATA_DIR: data };
    const run = spawnSync(process.execPath, [join(packageRoot, 'bin', 'mixdog.mjs'), '-p', 'process.exit(7)'], {
      encoding: 'utf8',
      env,
    });
    assert.equal(run.status, 7, run.stderr);
    assert.deepEqual(JSON.parse(readFileSync(join(folder, 'js-runtime.json'), 'utf8')), {
      program: 'node',
      packageRoot: sep(join('..', '..', '..', '..', 'node_modules', 'mixdog')),
    });
    // 1.4.5's npm linked `mixdog` to src/cli.mjs, and its updater starts that file again after a swap.
    const legacy = spawnSync(process.execPath, [join(packageRoot, LEGACY_ENTRY), '-p', 'process.exit(9)'], {
      encoding: 'utf8',
      env: { ...env, MIXDOG_SWAP_REEXEC: '1' },
    });
    assert.equal(legacy.status, 9, legacy.stderr);
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});

test("at first use the launcher fetches the runtime the install's scripts did not, and offline names the asset and the import command", async (t) => {
  const candidate = hostKey();
  if (!candidate) return t.skip(unsupportedHost);
  const dir = scratch();
  try {
    const built = join(dir, 'built');
    mkdirSync(built);
    for (const name of ['mixdog', 'mixdogd', 'mixdog-askpass'])
      writeFileSync(join(built, programFile(name, candidate.platform)), name);
    const archive = await writeRuntimeArchive({ key: candidate.key, from: [built], out: join(dir, 'assets') });
    const manifest = runtimeManifest({
      archives: [archive],
      version: '1.0.0',
      buildId: 'b',
      repository: 'o/r',
      tag: 'v1.0.0',
    });
    const packageRoot = writePackage(join(dir, 'node_modules', 'mixdog'), { version: '1.0.0', manifest });
    const env = { MIXDOG_DATA_DIR: join(dir, 'data') };
    const replan = () => launchPlan({ packageRoot, swapped: false, argv: ['--plain'], env });
    const plan = replan();
    assert.equal(plan.provision.key, candidate.key);
    const stderr = { write: () => {} };
    const offline = await provisionedPlan(plan.provision, replan, {
      packageRoot,
      env,
      stderr,
      fetchArchive: async () => {
        throw new Error('connect ETIMEDOUT');
      },
    });
    assert.match(
      offline.error,
      new RegExp(`mixdog 1\\.0\\.0 for ${candidate.key} is not installed, and fetching it failed: connect ETIMEDOUT`)
    );
    assert.match(
      offline.error,
      new RegExp(`https://github\\.com/o/r/releases/download/v1\\.0\\.0/mixdog-runtime-${candidate.key}\\.tar\\.gz`)
    );
    assert.match(
      offline.error,
      new RegExp(`mixdog-runtime import <path to mixdog-runtime-${candidate.key}\\.tar\\.gz>`)
    );
    // A download that is not the archive the manifest names installs nothing.
    const wrong = await provisionedPlan(plan.provision, replan, {
      packageRoot,
      env,
      stderr,
      fetchArchive: async ({ file, length }) => writeFileSync(file, Buffer.alloc(length)),
    });
    assert.match(
      wrong.error,
      /fetching it failed: .+ is not mixdog-runtime-.+ of mixdog 1\.0\.0: its SHA-256 is [0-9a-f]{64}, the release's is [0-9a-f]{64}/
    );
    assert.ok(replan().provision, 'still not installed');
    const asked = [];
    const fetched = await provisionedPlan(plan.provision, replan, {
      packageRoot,
      env,
      stderr,
      fetchArchive: async ({ url, file }) => {
        asked.push(url);
        copyFileSync(archive.file, file);
      },
    });
    assert.deepEqual(asked, [`https://github.com/o/r/releases/download/v1.0.0/mixdog-runtime-${candidate.key}.tar.gz`]);
    assert.equal(
      fetched.program,
      join(
        runtimeFolder(runtimeCacheRoot(env.MIXDOG_DATA_DIR), candidate.key, manifest.targets[candidate.key]),
        programFile('mixdog', candidate.platform)
      )
    );
    assert.deepEqual(fetched.args, ['--plain']);
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});

/** Children that are never run, and the exit codes of the run: `next(event)` waits for the next 'start' or 'exit'. */
function fakeProcesses(stderr) {
  const events = new EventEmitter();
  const started = [];
  const exits = [];
  const common = {
    spawnProcess: (program, args) => {
      const child = new EventEmitter();
      started.push({ program, args, child });
      events.emit('start');
      return child;
    },
    exit: (code) => {
      exits.push(code);
      events.emit('exit');
    },
    stderr,
  };
  return { started, exits, common, next: (event) => once(events, event) };
}

test('a failed re-run falls back to the program in place, fetching its runtime first; one still missing then is an error, never a start of nothing', async (t) => {
  const candidate = hostKey();
  if (!candidate) return t.skip(unsupportedHost);
  const dir = scratch();
  try {
    const built = join(dir, 'built');
    mkdirSync(built);
    for (const name of ['mixdog', 'mixdogd', 'mixdog-askpass'])
      writeFileSync(join(built, programFile(name, candidate.platform)), name);
    const archive = await writeRuntimeArchive({ key: candidate.key, from: [built], out: join(dir, 'assets') });
    const manifest = runtimeManifest({
      archives: [archive],
      version: '1.0.0',
      buildId: 'b',
      repository: 'o/r',
      tag: 'v1.0.0',
    });
    const packageRoot = writePackage(join(dir, 'node_modules', 'mixdog'), { version: '1.0.0', manifest });
    const env = { MIXDOG_DATA_DIR: join(dir, 'data') };
    const replan = () => launchPlan({ packageRoot, swapped: false, argv: ['--plain'], env });
    const said = { text: '', write: (text) => (said.text += text) };
    const options = {
      packageRoot,
      env,
      stderr: said,
      fetchArchive: async ({ file }) => copyFileSync(archive.file, file),
    };
    const reexec = { program: process.execPath, args: [], env: {}, reexec: true };
    const lost = replan();
    assert.ok(lost.provision, 'the cache lacks the runtime');

    const fresh = fakeProcesses(said);
    startPlan({ plan: reexec, fallback: () => readyPlan(replan(), replan, options), ...fresh.common });
    const starting = fresh.next('start');
    fresh.started[0].child.emit('error', new Error('spawn ENOENT'));
    await starting;
    assert.equal(
      fresh.started[1].program,
      join(
        runtimeFolder(runtimeCacheRoot(env.MIXDOG_DATA_DIR), candidate.key, manifest.targets[candidate.key]),
        programFile('mixdog', candidate.platform)
      )
    );
    assert.deepEqual(fresh.started[1].args, ['--plain']);

    // A fetch after which the cache still lacks it.
    const stuck = fakeProcesses(said);
    startPlan({ plan: reexec, fallback: () => readyPlan(lost, () => lost, options), ...stuck.common });
    const ending = stuck.next('exit');
    stuck.started[0].child.emit('error', new Error('spawn ENOENT'));
    await ending;
    assert.equal(stuck.started.length, 1, 'nothing else was started');
    assert.deepEqual(stuck.exits, [1]);
    assert.match(said.text, /is not installed, and fetching it failed: it is not complete in the cache once fetched/);
    assert.match(said.text, new RegExp(`mixdog-runtime import <path to mixdog-runtime-${candidate.key}\\.tar\\.gz>`));
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});

test('the package declares the command and the runtime command, provisions at install, lists no platform package and keeps its tools out', () => {
  assert.deepEqual(rootManifest.bin, { mixdog: 'bin/mixdog.mjs', 'mixdog-runtime': 'bin/mixdog-runtime.mjs' });
  assert.equal(rootManifest.optionalDependencies, undefined);
  assert.match(rootManifest.scripts.postinstall, /node bin\/mixdog-runtime\.mjs postinstall$/);
  assert.ok(rootManifest.files.includes('bin/'));
  for (const tool of ['!scripts/npm-*.mjs', '!scripts/check-npm-packages.mjs'])
    assert.ok(rootManifest.files.includes(tool), tool);
});
