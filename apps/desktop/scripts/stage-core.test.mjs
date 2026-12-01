import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { existsSync, mkdirSync, readdirSync, readFileSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { test } from 'node:test';

import { makeTempDirSync } from '../../../scripts/lib/scoped-temp.mjs';
import { SERVER_PLATFORM_TARGETS, serverManifestProblems } from '../src/main/ssh/server-manifest.mjs';
import { OFFICE_TEMPLATE_FILES, OFFICE_TEMPLATES_DIR, OFFICE_TEMPLATES_SOURCE } from './core-layout.mjs';
import { HOST_TARGETS, jsRuntimeManifest, stageCore, stageHostCore, workspaceVersion } from './stage-core.mjs';

const sha256Of = (file) => createHash('sha256').update(readFileSync(file)).digest('hex');

function builtTargets(dir, targets) {
  for (const target of targets) {
    mkdirSync(join(dir, target, 'release'), { recursive: true });
    const name = target.includes('windows') ? 'mixdogd.exe' : 'mixdogd';
    writeFileSync(join(dir, target, 'release', name), `binary for ${target}`);
    writeFileSync(
      join(dir, target, 'release', target.includes('windows') ? 'mixdog-askpass.exe' : 'mixdog-askpass'),
      `askpass for ${target}`
    );
  }
}

/** A JS runtime payload stand-in: the layout of stage-js-bundle.mjs with placeholder contents. */
const fakePayload =
  (js = 'node') =>
  async ({ key, payloadDir }) => {
    mkdirSync(join(payloadDir, 'js'), { recursive: true });
    writeFileSync(join(payloadDir, 'js', 'node'), `${js} for ${key}`);
    writeFileSync(
      join(payloadDir, 'js-runtime.json'),
      '{"program":"js/node","packageRoot":"js/pkg/node_modules/mixdog","electron":false}\n'
    );
  };

/** The payload check stand-in records what it was asked to verify; its real counterpart is core-layout.test.mjs. */
const verified = [];
const verifyPayload = async ({ key, payloadDir }) => {
  assert.ok(readFileSync(join(payloadDir, 'js-runtime.json'), 'utf8'));
  verified.push(key);
};

test('a local deploy stages the host core from a plain cargo release build, and refuses a core of another version', async () => {
  const dir = makeTempDirSync('stage-core-host');
  const runtimeDir = makeTempDirSync('stage-core-host-rt');
  const binary = join(dir, 'mixdogd.exe');
  writeFileSync(binary, 'cargo release build');
  writeFileSync(join(dir, 'mixdog-askpass.exe'), 'cargo askpass build');
  const options = { binary, runtimeDir, host: { platform: 'win32', arch: 'x64' }, hostRunnable: true };
  await assert.rejects(
    stageHostCore({ ...options, version: '1.4.6', reportedVersion: () => '1.4.5' }),
    /reports version 1\.4\.5/
  );
  assert.equal(existsSync(join(runtimeDir, 'core', 'mixdogd.exe')), false);

  await stageHostCore({ ...options, version: '1.4.6', reportedVersion: () => '1.4.6' });
  assert.equal(readFileSync(join(runtimeDir, 'core', 'mixdogd.exe'), 'utf8'), 'cargo release build');
  assert.equal(readFileSync(join(runtimeDir, 'core', 'mixdog-askpass.exe'), 'utf8'), 'cargo askpass build');
  assert.deepEqual(
    JSON.parse(readFileSync(join(runtimeDir, 'core', 'js-runtime.json'), 'utf8')),
    jsRuntimeManifest('win32', 'x64')
  );
  // The Office engine reads its templates from assets/templates beside the executable: the bytes of the crate's assets.
  for (const file of OFFICE_TEMPLATE_FILES) {
    assert.deepEqual(
      readFileSync(join(runtimeDir, 'core', OFFICE_TEMPLATES_DIR, file)),
      readFileSync(join(OFFICE_TEMPLATES_SOURCE, file))
    );
  }
  // The SSH install's bundles need every platform's build: a local deploy ships none.
  assert.equal(existsSync(join(runtimeDir, 'server-cores')), false);

  // The ssh askpass helper is built with the core: a core staged without it is refused, naming the file.
  const lone = makeTempDirSync('stage-core-host-noaskpass');
  writeFileSync(join(lone, 'mixdogd.exe'), 'cargo release build');
  await assert.rejects(
    stageHostCore({ ...options, binary: join(lone, 'mixdogd.exe'), version: '1.4.6', reportedVersion: () => '1.4.6' }),
    /mixdog-askpass is not built: .*mixdog-askpass\.exe/
  );
});

test('a server payload that fails its integrity check is never archived', async () => {
  const targetDir = makeTempDirSync('stage-core-verify');
  const runtimeDir = makeTempDirSync('stage-core-verify-rt');
  builtTargets(targetDir, Object.values(HOST_TARGETS));
  await assert.rejects(
    stageCore({
      targetDir,
      runtimeDir,
      version: '1.4.6',
      host: { platform: 'win32', arch: 'x64' },
      reportedVersion: () => '1.4.6',
      buildPayload: fakePayload(),
      verifyPayload: async () => {
        throw new Error('ONNX Runtime library is missing');
      },
    }),
    /ONNX Runtime library is missing/
  );
  assert.equal(existsSync(join(runtimeDir, 'server-cores', 'servers.json')), false);
});

test('staging puts the host core where the app starts it and the server bundles beside their manifest', async () => {
  const targetDir = makeTempDirSync('stage-core-target');
  const runtimeDir = makeTempDirSync('stage-core-runtime');
  builtTargets(targetDir, Object.values(HOST_TARGETS));
  const manifest = await stageCore({
    targetDir,
    runtimeDir,
    version: '1.4.6',
    host: { platform: 'win32', arch: 'x64' },
    reportedVersion: () => '1.4.6',
    buildPayload: fakePayload(),
    verifyPayload,
  });
  assert.equal(readFileSync(join(runtimeDir, 'core', 'mixdogd.exe'), 'utf8'), 'binary for x86_64-pc-windows-msvc');
  assert.equal(
    readFileSync(join(runtimeDir, 'core', 'mixdog-askpass.exe'), 'utf8'),
    'askpass for x86_64-pc-windows-msvc'
  );
  // The core finds the app binary (interpreter, node mode) and the package as real files beside the archive:
  // plain fs cannot read inside runtime.asar.
  assert.deepEqual(JSON.parse(readFileSync(join(runtimeDir, 'core', 'js-runtime.json'), 'utf8')), {
    program: '../../Mixdog.exe',
    packageRoot: '../runtime.asar.unpacked/node_modules/mixdog',
    electron: true,
    // The file onnxruntime-node's binding loads, mirrored unpacked beside the archive.
    ortLibrary: '../runtime.asar.unpacked/node_modules/onnxruntime-node/bin/napi-v6/win32/x64/onnxruntime.dll',
  });
  // macOS x64 has no onnxruntime-node binding: its manifest names no library.
  assert.equal('ortLibrary' in jsRuntimeManifest('darwin', 'x64'), false);
  assert.deepEqual(Object.keys(manifest.binaries).sort(), ['darwin-arm64', 'darwin-x64', 'linux-arm64', 'linux-x64']);
  assert.deepEqual(
    [...verified].sort(),
    ['darwin-arm64', 'darwin-x64', 'linux-arm64', 'linux-x64'],
    'every server payload is checked'
  );
  // The manifest is a release's: every platform's target, asset, length and digests, and the build of them all.
  assert.deepEqual(serverManifestProblems(manifest, { version: '1.4.6' }), []);
  // The set is the manifest with one asset per platform beside it, of the bytes it lists: the core of this tree uploads
  // them from there, and a package takes the manifest alone.
  const set = join(runtimeDir, 'server-cores');
  assert.deepEqual(readdirSync(set).sort(), [
    'mixdog-server-darwin-arm64.tgz',
    'mixdog-server-darwin-x64.tgz',
    'mixdog-server-linux-arm64.tgz',
    'mixdog-server-linux-x64.tgz',
    'servers.json',
  ]);
  assert.deepEqual(JSON.parse(readFileSync(join(set, 'servers.json'), 'utf8')), manifest);
  for (const [key, entry] of Object.entries(manifest.binaries)) {
    assert.equal(entry.target, SERVER_PLATFORM_TARGETS[key]);
    assert.equal(entry.bundle.size, readFileSync(join(set, entry.bundle.asset)).length, key);
    assert.equal(entry.bundle.sha256, sha256Of(join(set, entry.bundle.asset)), key);
    assert.equal(entry.sha256, sha256Of(join(targetDir, SERVER_PLATFORM_TARGETS[key], 'release', 'mixdogd')), key);
  }
  // One upload per platform: the binary and its JS runtime, in one archive.
  const listing = spawnSync('tar', ['-tzf', join(set, 'mixdog-server-linux-x64.tgz')], {
    encoding: 'utf8',
  });
  const entries = listing.stdout
    .split(/\r?\n/)
    .filter(Boolean)
    .map((line) => line.replace(/\/$/, ''));
  for (const entry of ['mixdogd', 'payload/js-runtime.json', 'payload/js/node'])
    assert.ok(entries.includes(entry), entry);
  // A rebuilt binary of any platform is a new build, and so is a changed JS runtime.
  const build = (js) =>
    stageCore({
      targetDir,
      runtimeDir,
      version: '1.4.6',
      host: { platform: 'win32', arch: 'x64' },
      reportedVersion: () => '1.4.6',
      buildPayload: fakePayload(js),
      verifyPayload,
    });
  assert.equal((await build('node')).build, manifest.build, 'staging is reproducible');
  assert.notEqual((await build('node-next')).build, manifest.build);
  writeFileSync(join(targetDir, 'aarch64-apple-darwin', 'release', 'mixdogd'), 'rebuilt');
  assert.notEqual((await build('node')).build, manifest.build);
});

test('a host-only staging needs only the host binary and leaves no server bundles', async () => {
  const targetDir = makeTempDirSync('stage-core-host-only');
  const runtimeDir = makeTempDirSync('stage-core-host-only-rt');
  builtTargets(targetDir, [HOST_TARGETS['win32-x64']]);
  const staged = await stageCore({
    targetDir,
    runtimeDir,
    version: '1.4.6',
    host: { platform: 'win32', arch: 'x64' },
    reportedVersion: () => '1.4.6',
    buildPayload: async () => assert.fail('no server payload is built'),
    verifyPayload: async () => assert.fail('no server payload is checked'),
    hostOnly: true,
  });
  assert.equal(staged, null);
  assert.equal(readFileSync(join(runtimeDir, 'core', 'mixdogd.exe'), 'utf8'), 'binary for x86_64-pc-windows-msvc');
  assert.ok(existsSync(join(runtimeDir, 'core', 'js-runtime.json')));
  assert.equal(existsSync(join(runtimeDir, 'server-cores')), false);
});
test('a missing target, or a host binary reporting another version, stops the staging', async () => {
  const targetDir = makeTempDirSync('stage-core-missing');
  const runtimeDir = makeTempDirSync('stage-core-missing-rt');
  builtTargets(targetDir, ['x86_64-pc-windows-msvc']);
  await assert.rejects(
    stageCore({
      targetDir,
      runtimeDir,
      version: '1.4.6',
      host: { platform: 'win32', arch: 'x64' },
      reportedVersion: () => '1.4.6',
      buildPayload: fakePayload(),
      verifyPayload,
    }),
    /x86_64-unknown-linux-gnu is not built/
  );
  builtTargets(targetDir, Object.values(HOST_TARGETS));
  // The host binary of the machine staging reports its own version.
  const host = { platform: 'win32', arch: 'x64' };
  await assert.rejects(
    stageCore({
      targetDir,
      runtimeDir,
      version: '1.4.6',
      host,
      hostRunnable: true,
      reportedVersion: () => '1.4.5',
      buildPayload: fakePayload(),
      verifyPayload,
    }),
    /reports version 1\.4\.5, but the release is 1\.4\.6/
  );
});

test('the release version is the workspace package version', async () => {
  const dir = makeTempDirSync('stage-core-cargo');
  const manifest = join(dir, 'Cargo.toml');
  writeFileSync(
    manifest,
    '[workspace]\nmembers = []\n\n[workspace.package]\nversion = "1.4.6"\nedition = "2024"\n\n[dependencies]\nversion = "9"\n'
  );
  assert.equal(await workspaceVersion(manifest), '1.4.6');
});

test("server bundles built by another job are adopted only when they match this job's own staging", async () => {
  const targetDir = makeTempDirSync('stage-core-adopt');
  const producerRuntime = makeTempDirSync('stage-core-adopt-producer');
  const packagerRuntime = makeTempDirSync('stage-core-adopt-packager');
  builtTargets(targetDir, Object.values(HOST_TARGETS));
  const host = { platform: 'win32', arch: 'x64' };
  // The producer stages the server half only: no host core, no host binary run.
  const produced = await stageCore({
    targetDir,
    runtimeDir: producerRuntime,
    version: '1.4.6',
    host,
    buildPayload: fakePayload(),
    verifyPayload,
    serversOnly: true,
  });
  assert.equal(existsSync(join(producerRuntime, 'core')), false, 'the producer stages no app');
  const source = join(producerRuntime, 'server-cores');
  const adopt = (overrides = {}) =>
    stageCore({
      targetDir,
      runtimeDir: packagerRuntime,
      version: '1.4.6',
      host,
      reportedVersion: () => '1.4.6',
      buildPayload: async () => assert.fail('nothing is rebuilt'),
      verifyPayload: async () => assert.fail('nothing is rebuilt'),
      prebuiltServerCores: source,
      ...overrides,
    });
  const adopted = await adopt();
  assert.deepEqual(adopted, produced);
  assert.equal(readFileSync(join(packagerRuntime, 'core', 'mixdogd.exe'), 'utf8'), 'binary for x86_64-pc-windows-msvc');
  // The package carries the manifest of the set, byte for byte, and no bundle: those are release assets.
  assert.deepEqual(readdirSync(join(packagerRuntime, 'server-cores')), ['servers.json']);
  assert.deepEqual(
    readFileSync(join(packagerRuntime, 'server-cores', 'servers.json')),
    readFileSync(join(source, 'servers.json'))
  );

  // Another version, a changed bundle, a mixdogd of another build and a missing set are all refused, never rebuilt.
  await assert.rejects(
    adopt({ version: '1.4.7', reportedVersion: () => '1.4.7' }),
    /it is version 1\.4\.6, the release is 1\.4\.7/
  );
  writeFileSync(join(targetDir, 'aarch64-apple-darwin', 'release', 'mixdogd'), 'rebuilt');
  await assert.rejects(adopt(), /darwin-arm64: the bundled mixdogd is not the mixdogd built for aarch64-apple-darwin/);
  writeFileSync(join(targetDir, 'aarch64-apple-darwin', 'release', 'mixdogd'), 'binary for aarch64-apple-darwin');
  writeFileSync(join(source, 'mixdog-server-linux-arm64.tgz'), 'tampered');
  await assert.rejects(adopt(), /linux-arm64: .*mixdog-server-linux-arm64\.tgz (is \d+ bytes|does not match the manifest)/);
  await assert.rejects(
    adopt({ prebuiltServerCores: join(producerRuntime, 'nowhere') }),
    /have no readable servers\.json/
  );
});

test('a package that holds only its own core stages the manifest of a checked server set', async () => {
  const producerTargets = makeTempDirSync('stage-core-manifest-producer-targets');
  const producerRuntime = makeTempDirSync('stage-core-manifest-producer');
  builtTargets(producerTargets, Object.values(HOST_TARGETS));
  const host = { platform: 'win32', arch: 'x64' };
  const produced = await stageCore({
    targetDir: producerTargets,
    runtimeDir: producerRuntime,
    version: '1.4.6',
    host,
    buildPayload: fakePayload(),
    verifyPayload,
    serversOnly: true,
  });
  // The packager has its own platform's core and the manifest: no other platform's mixdogd and no bundle.
  const targetDir = makeTempDirSync('stage-core-manifest-targets');
  builtTargets(targetDir, [HOST_TARGETS['win32-x64']]);
  const source = makeTempDirSync('stage-core-manifest-source');
  writeFileSync(join(source, 'servers.json'), readFileSync(join(producerRuntime, 'server-cores', 'servers.json')));
  const packagerRuntime = makeTempDirSync('stage-core-manifest-packager');
  const take = (overrides = {}) =>
    stageCore({
      targetDir,
      runtimeDir: packagerRuntime,
      version: '1.4.6',
      host,
      reportedVersion: () => '1.4.6',
      buildPayload: async () => assert.fail('nothing is rebuilt'),
      verifyPayload: async () => assert.fail('nothing is rebuilt'),
      serverManifest: source,
      ...overrides,
    });
  assert.deepEqual(await take(), produced);
  assert.equal(readFileSync(join(packagerRuntime, 'core', 'mixdogd.exe'), 'utf8'), 'binary for x86_64-pc-windows-msvc');
  assert.deepEqual(readdirSync(join(packagerRuntime, 'server-cores')), ['servers.json']);
  assert.deepEqual(
    readFileSync(join(packagerRuntime, 'server-cores', 'servers.json')),
    readFileSync(join(source, 'servers.json'))
  );
  await assert.rejects(
    take({ version: '1.4.7', reportedVersion: () => '1.4.7' }),
    /it is version 1\.4\.6, the release is 1\.4\.7/
  );
  await assert.rejects(take({ serverManifest: join(source, 'nowhere') }), /have no readable servers\.json/);
});
