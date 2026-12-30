import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import test from 'node:test';
import { fileURLToPath, pathToFileURL } from 'node:url';

import {
  manifestBuild,
  SERVER_PLATFORM_TARGETS,
  serverBundleAsset,
} from '../../apps/desktop/src/main/ssh/server-manifest.mjs';
import {
  DESKTOP_ASSET_NAMES,
  SERVER_BUNDLE_ASSET_NAMES,
  serverBundleRecords,
  verifyAssets,
} from './release-assets.mjs';

const hex = (text) => createHash('sha256').update(text).digest('hex');

/** The manifest of a 1.5.0 server set, as every installer of it carries. */
function manifest() {
  const binaries = Object.fromEntries(
    Object.entries(SERVER_PLATFORM_TARGETS).map(([key, target], at) => [
      key,
      {
        target,
        sha256: hex(`mixdogd ${key}`),
        size: 10 + at,
        bundle: {
          asset: serverBundleAsset(key),
          sha256: hex(`bundle ${key}`),
          size: 100 + at,
          content: hex(`content ${key}`),
        },
      },
    ])
  );
  return { version: '1.5.0', build: manifestBuild(binaries), binaries };
}

test('a completed draft asset with the same name and size must still match the verified bytes', () => {
  const expected = [{ name: 'package.zip', size: 27, digest: `sha256:${'a'.repeat(64)}` }];
  const uploaded = { ...expected[0], state: 'uploaded' };
  verifyAssets([uploaded], expected, ['package.zip']);
  assert.throws(
    () => verifyAssets([{ ...uploaded, digest: `sha256:${'b'.repeat(64)}` }], expected, ['package.zip']),
    /differs from the verified bytes/
  );
});

test('the release is published only with every server bundle on the draft as the bytes the manifest lists', () => {
  const carried = manifest();
  const records = serverBundleRecords(carried, '1.5.0');
  assert.deepEqual(records.map(({ name }) => name).sort(), [
    'mixdog-server-darwin-arm64.tgz',
    'mixdog-server-darwin-x64.tgz',
    'mixdog-server-linux-arm64.tgz',
    'mixdog-server-linux-x64.tgz',
  ]);
  const linux = records.find(({ name }) => name === 'mixdog-server-linux-x64.tgz');
  assert.deepEqual(linux, {
    name: 'mixdog-server-linux-x64.tgz',
    size: carried.binaries['linux-x64'].bundle.size,
    digest: `sha256:${hex('bundle linux-x64')}`,
  });
  // The asset set publish checks names all four.
  for (const name of records.map((record) => record.name)) assert.ok(DESKTOP_ASSET_NAMES.includes(name), name);

  const draft = records.map((record) => ({ ...record, state: 'uploaded' }));
  verifyAssets(draft, records, SERVER_BUNDLE_ASSET_NAMES);
  assert.throws(
    () => verifyAssets(draft.slice(1), records, SERVER_BUNDLE_ASSET_NAMES),
    /must both cover the exact release asset set/,
    'a bundle missing from the draft'
  );
  const otherBytes = draft.map((asset) =>
    asset.name === 'mixdog-server-linux-x64.tgz' ? { ...asset, digest: `sha256:${hex('rebuilt')}` } : asset
  );
  assert.throws(
    () => verifyAssets(otherBytes, records, SERVER_BUNDLE_ASSET_NAMES),
    /mixdog-server-linux-x64\.tgz/,
    'a bundle of other bytes'
  );
});

// GitHub as `gh` answers this script, from a state file: the release, its assets and every command run. curl, which uploads,
// fails unless the state accepts uploads (`uploads`): nothing may be uploaded to a public release. An upload of `breaksOff`
// ends half-sent, and only `renames` renames go through where it is given.
const FAKE_GITHUB = `
import { createHash } from 'node:crypto';
import { readFileSync, writeFileSync } from 'node:fs';
const load = () => JSON.parse(readFileSync(process.env.FAKE_GITHUB_STATE, 'utf8'));
const save = (state) => writeFileSync(process.env.FAKE_GITHUB_STATE, JSON.stringify(state));
export function execFileSync(command, args) {
  const state = load();
  state.calls.push([command, ...args].join(' '));
  save(state);
  const path = args.find((arg) => arg.startsWith('repos/'));
  const method = args.includes('--method') ? args[args.indexOf('--method') + 1] : 'GET';
  const release = 'repos/' + state.repo + '/releases/' + state.release.id;
  if (method === 'GET' && path === release) return JSON.stringify(state.release);
  if (method === 'GET' && path === release + '/assets?per_page=100') return JSON.stringify([state.assets]);
  const asset = /^repos\\/[^/]+\\/[^/]+\\/releases\\/assets\\/(\\d+)$/.exec(path);
  if (method === 'GET' && asset) return state.assets.find(({ id }) => String(id) === asset[1]).content;
  if (method === 'DELETE' && asset) {
    state.assets = state.assets.filter(({ id }) => String(id) !== asset[1]);
    save(state);
    return '';
  }
  if (method === 'PATCH' && asset) {
    if (state.renames === 0) throw new Error('the rename broke off');
    if (state.renames) state.renames -= 1;
    const renamed = state.assets.find(({ id }) => String(id) === asset[1]);
    renamed.name = args[args.indexOf('-f') + 1].replace(/^name=/, '');
    save(state);
    return JSON.stringify(renamed);
  }
  if (method === 'PATCH' && path === release) {
    state.release.draft = false;
    save(state);
    return JSON.stringify(state.release);
  }
  throw new Error('unexpected gh ' + args.join(' '));
}
export function execFile(command, args, callback) {
  const state = load();
  state.calls.push([command, ...args].join(' '));
  if (!state.uploads) {
    save(state);
    return callback(new Error(command + ' must not run'));
  }
  const bytes = readFileSync(args[args.indexOf('--data-binary') + 1].slice(1));
  const uploaded = {
    id: Math.max(0, ...state.assets.map(({ id }) => id)) + 1,
    name: new URL(args.at(-1)).searchParams.get('name'),
    state: 'uploaded',
    size: bytes.length,
    digest: 'sha256:' + createHash('sha256').update(bytes).digest('hex'),
  };
  const broke = state.breaksOff && uploaded.name.startsWith(state.breaksOff);
  if (broke) Object.assign(uploaded, { state: 'starter', size: 5, digest: null });
  state.assets.push(uploaded);
  save(state);
  if (broke) return callback(Object.assign(new Error('cut'), { code: 28, stderr: 'curl: (28) Operation timed out' }));
  callback(null, { stdout: JSON.stringify(uploaded) });
}
`;

const releaseAssets = new URL('./release-assets.mjs', import.meta.url);

/** Runs `script` (release-assets.mjs) `args` against a fake GitHub holding `release` and `assets`; the outcome, the calls and the state. */
function againstGithub(
  dir,
  { release, assets, env, uploads = false, breaksOff, renames },
  args,
  script = fileURLToPath(releaseAssets)
) {
  const fake = join(dir, 'fake-github.mjs');
  const hooks = join(dir, 'hooks.mjs');
  const register = join(dir, 'register.mjs');
  const state = join(dir, 'state.json');
  writeFileSync(fake, FAKE_GITHUB);
  writeFileSync(
    hooks,
    `export async function resolve(specifier, context, next) {
      if (specifier === 'node:child_process' && context.parentURL?.endsWith('/scripts/ci/release-assets.mjs'))
        return { url: ${JSON.stringify(pathToFileURL(fake).href)}, shortCircuit: true };
      return next(specifier, context);
    }\n`
  );
  writeFileSync(
    register,
    `import { register } from 'node:module';\nregister(${JSON.stringify(pathToFileURL(hooks).href)});\n`
  );
  writeFileSync(state, JSON.stringify({ repo: 'o/r', release, assets, uploads, breaksOff, renames, calls: [] }));
  const output = join(dir, 'output');
  writeFileSync(output, '');
  const run = spawnSync(process.execPath, ['--import', pathToFileURL(register).href, script, ...args], {
    encoding: 'utf8',
    env: { ...process.env, ...env, FAKE_GITHUB_STATE: state, GITHUB_OUTPUT: output },
  });
  return { ...run, output: readFileSync(output, 'utf8'), ...JSON.parse(readFileSync(state, 'utf8')) };
}

test("a re-run after the release went public goes on where it holds exactly the run's assets, and changes nothing on it", (t) => {
  const dir = mkdtempSync(join(tmpdir(), 'release-assets-rerun-'));
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  const ref = 'a'.repeat(40);
  const carried = manifest();
  const bundles = serverBundleRecords(carried, '1.5.0');
  const local = DESKTOP_ASSET_NAMES.filter((name) => !SERVER_BUNDLE_ASSET_NAMES.includes(name));
  const records = local.map((name) => {
    writeFileSync(join(dir, name), `bytes of ${name}`);
    return { name, size: Buffer.byteLength(`bytes of ${name}`), digest: `sha256:${hex(`bytes of ${name}`)}` };
  });
  const feed =
    'files:\n  - url: mixdog-desktop-linux-x86_64.AppImage\n  - url: mixdog-desktop-linux-amd64.deb\npath: mixdog-desktop-linux-x86_64.AppImage\n';
  const assets = [...records, ...bundles].map((record, id) => ({
    ...record,
    id,
    state: 'uploaded',
    ...(record.name.startsWith('latest-linux') ? { content: feed } : {}),
  }));
  const release = {
    id: 42,
    tag_name: 'v1.5.0',
    target_commitish: ref,
    draft: false,
    prerelease: false,
    upload_url: 'https://uploads.github.com/repos/o/r/releases/42/assets{?name,label}',
  };
  const env = {
    GH_TOKEN: 'token',
    GITHUB_REPOSITORY: 'o/r',
    RELEASE_TAG: 'v1.5.0',
    RELEASE_VERSION: '1.5.0',
    RELEASE_REF: ref,
    RELEASE_ID: '42',
    SERVER_BUNDLES_MANIFEST: JSON.stringify(carried),
    WINDOWS_ASSETS: JSON.stringify(records),
    ...Object.fromEntries(
      [
        'MAC_ARM64_ASSETS',
        'MAC_X64_ASSETS',
        'LINUX_ARM64_ASSETS',
        'LINUX_X64_ASSETS',
        'MERGED_FEED',
        'NPM_RUNTIME_ASSETS',
      ].map((key) => [key, '[]'])
    ),
  };
  const runtimes = local.filter((name) => name.startsWith('mixdog-runtime-'));
  writeFileSync(join(dir, 'notes.md'), 'notes');
  const published = { release, assets, env };

  const upload = againstGithub(dir, published, ['upload', ...runtimes.map((name) => join(dir, name))]);
  assert.equal(upload.status, 0, upload.stderr);
  assert.deepEqual(
    JSON.parse(upload.output.replace(/^assets=/, '')),
    records.filter(({ name }) => runtimes.includes(name))
  );
  for (const command of [['verify-desktop'], ['publish-desktop', join(dir, 'notes.md')]]) {
    const run = againstGithub(dir, published, command);
    assert.equal(run.status, 0, run.stderr);
    assert.ok(
      run.release.draft === false &&
        run.calls.every((call) => call.startsWith('gh api ') && !call.includes('--method')),
      run.calls.join('\n')
    );
  }

  // Bytes the run did not make are never put on it, nor accepted from it.
  const rebuilt = {
    ...published,
    assets: assets.map((asset) =>
      asset.name === runtimes[0] ? { ...asset, digest: `sha256:${hex('rebuilt')}` } : asset
    ),
  };
  const refused = againstGithub(dir, rebuilt, ['upload', join(dir, runtimes[0])]);
  assert.notEqual(refused.status, 0);
  assert.match(
    refused.stderr,
    new RegExp(
      `v1\\.5\\.0 is public without ${runtimes[0].replaceAll('.', '\\.')} as these bytes, and a public release is never changed`
    )
  );
  assert.ok(
    refused.calls.every((call) => !call.startsWith('curl')),
    'nothing was uploaded'
  );
  assert.match(againstGithub(dir, rebuilt, ['verify-desktop']).stderr, /differs from the verified bytes/);
  const extra = {
    ...published,
    assets: [...assets, { id: 99, name: 'stray.zip', state: 'uploaded', size: 1, digest: `sha256:${hex('stray')}` }],
  };
  assert.match(
    againstGithub(dir, extra, ['publish-desktop', join(dir, 'notes.md')]).stderr,
    /must both cover the exact release asset set/
  );
  const elsewhere = { ...published, release: { ...release, target_commitish: 'b'.repeat(40) } };
  assert.match(againstGithub(dir, elsewhere, ['verify-desktop']).stderr, /is not the expected release of v1\.5\.0/);

  // The first attempt publishes the draft.
  const draft = againstGithub(dir, { ...published, release: { ...release, draft: true } }, [
    'publish-desktop',
    join(dir, 'notes.md'),
  ]);
  assert.equal(draft.status, 0, draft.stderr);
  assert.equal(draft.release.draft, false);
  assert.ok(draft.calls.some((call) => call.includes('--method PATCH')));

  // A rehearsal's draft (release.yml DRAFT_TAG), complete as it is, stays a draft.
  const tag = 'rehearsal-7-v1.5.0';
  const rehearsal = againstGithub(
    dir,
    { ...published, release: { ...release, tag_name: tag, draft: true }, env: { ...env, RELEASE_TAG: tag } },
    ['publish-desktop', join(dir, 'notes.md')]
  );
  assert.notEqual(rehearsal.status, 0);
  assert.match(rehearsal.stderr, /rehearsal-7-v1\.5\.0 is not an app release tag/);
  assert.equal(rehearsal.release.draft, true);
  assert.ok(
    rehearsal.calls.every((call) => !call.includes('--method')),
    rehearsal.calls.join('\n')
  );
});

test('a runtime release (scripts/generate-runtime-manifest.mjs) is still published through publishDraft', (t) => {
  const dir = mkdtempSync(join(tmpdir(), 'release-assets-runtime-'));
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  const ref = 'c'.repeat(40);
  const tag = 'runtime-v0.4.2';
  const expected = ['mixdog-runtime-linux-x64-pg16.4-pgvector0.8.2.tar.gz', 'runtime-manifest.json'].map((name) => ({
    name,
    size: name.length,
    digest: `sha256:${hex(name)}`,
  }));
  const driver = join(dir, 'publish-runtime.mjs');
  writeFileSync(
    driver,
    `import { publishDraft } from ${JSON.stringify(releaseAssets.href)};\n` +
      `publishDraft(${JSON.stringify({ expected, names: expected.map(({ name }) => name), latest: false })});\n`
  );
  const run = againstGithub(
    dir,
    {
      release: { id: 9, tag_name: tag, target_commitish: ref, draft: true, prerelease: false },
      assets: expected.map((record, id) => ({ ...record, id, state: 'uploaded' })),
      env: { GH_TOKEN: 'token', GITHUB_REPOSITORY: 'o/r', RELEASE_TAG: tag, RELEASE_REF: ref, RELEASE_ID: '9' },
    },
    [],
    driver
  );
  assert.equal(run.status, 0, run.stderr);
  assert.equal(run.release.draft, false);
  assert.ok(
    run.calls.some((call) => call.includes('--method PATCH') && call.includes('make_latest=false')),
    run.calls.join('\n')
  );
});

test('a package whose smoke failed after its transfer leaves no asset name its rebuilt retry is refused by', (t) => {
  const dir = mkdtempSync(join(tmpdir(), 'release-assets-staged-'));
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  const ref = 'd'.repeat(40);
  const names = ['mixdog-desktop-mac-arm64.dmg', 'mixdog-desktop-mac-arm64.zip'];
  const files = names.map((name) => join(dir, name));
  const sign = (attempt) => {
    for (const [at, name] of names.entries()) writeFileSync(files[at], `${name} signed by attempt ${attempt}`);
  };
  const release = {
    id: 42,
    tag_name: 'v1.5.0',
    target_commitish: ref,
    draft: true,
    prerelease: false,
    upload_url: 'https://uploads.github.com/repos/o/r/releases/42/assets{?name,label}',
  };
  const env = {
    GH_TOKEN: 'token',
    GITHUB_REPOSITORY: 'o/r',
    RELEASE_TAG: 'v1.5.0',
    RELEASE_REF: ref,
    RELEASE_ID: '42',
  };
  const own = (run) => run.assets.filter(({ name }) => names.includes(name)).map(({ name }) => name);

  // Attempt 1: the transfer completes, the smoke fails, so nothing is promoted.
  sign(1);
  const first = againstGithub(dir, { release, assets: [], env, uploads: true }, ['stage', ...files]);
  assert.equal(first.status, 0, first.stderr);
  assert.deepEqual(own(first), [], 'no asset of the release is named before its smoke passed');

  // Attempt 2 signs new bytes: the staged uploads of attempt 1 are replaced, and the smoke's pass promotes them.
  sign(2);
  const second = againstGithub(dir, { release, assets: first.assets, env, uploads: true }, ['stage', ...files]);
  assert.equal(second.status, 0, second.stderr);
  const promoted = againstGithub(dir, { release, assets: second.assets, env }, ['promote', ...files]);
  assert.equal(promoted.status, 0, promoted.stderr);
  const records = names.map((name) => {
    const bytes = `${name} signed by attempt 2`;
    return { name, size: Buffer.byteLength(bytes), digest: `sha256:${hex(bytes)}` };
  });
  assert.deepEqual(JSON.parse(promoted.output.replace(/^assets=/, '')), records);
  verifyAssets(promoted.assets, records, names);

  // A promotion cut after its renames is run again and finds its own bytes under their names.
  const again = againstGithub(dir, { release, assets: promoted.assets, env }, ['promote', ...files]);
  assert.equal(again.status, 0, again.stderr);
  verifyAssets(again.assets, records, names);

  // A promotion never takes a name other bytes hold, nor promotes bytes other than the checked ones.
  sign(3);
  assert.match(
    againstGithub(dir, { release, assets: promoted.assets, env }, ['promote', ...files]).stderr,
    /occupied before/
  );
  assert.match(
    againstGithub(dir, { release, assets: second.assets, env }, ['promote', ...files]).stderr,
    /No staged upload/
  );
});

// Job 161850715905: the .deb and the feed had arrived, the AppImage broke off after 150 s, and the retry stopped at all three.
test('an upload that broke off part-way is run again with rebuilt files, and what is complete or public is not replaced', (t) => {
  const dir = mkdtempSync(join(tmpdir(), 'release-assets-broken-'));
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  const ref = 'e'.repeat(40);
  const names = ['mixdog-desktop-linux-x86_64.AppImage', 'mixdog-desktop-linux-amd64.deb', 'latest-linux.yml'];
  const files = names.map((name) => join(dir, name));
  const build = (attempt) =>
    names.map((name, at) => {
      const bytes = `${name} of attempt ${attempt}`;
      writeFileSync(files[at], bytes);
      return { name, size: Buffer.byteLength(bytes), digest: `sha256:${hex(bytes)}` };
    });
  const release = {
    id: 42,
    tag_name: 'v1.5.0',
    target_commitish: ref,
    draft: true,
    prerelease: false,
    upload_url: 'https://uploads.github.com/repos/o/r/releases/42/assets{?name,label}',
  };
  const env = {
    GH_TOKEN: 'token',
    GITHUB_REPOSITORY: 'o/r',
    RELEASE_TAG: 'v1.5.0',
    RELEASE_REF: ref,
    RELEASE_ID: '42',
  };
  const github = (assets, extra) => ({ release, assets, env, uploads: true, ...extra });

  build(1);
  const cut = againstGithub(dir, github([], { breaksOff: names[0] }), ['stage', ...files]);
  assert.notEqual(cut.status, 0);
  assert.deepEqual(
    cut.assets.map(({ name, state }) => [name, state]).sort(),
    names.map((name) => [`${name}.staged`, name === names[0] ? 'starter' : 'uploaded']).sort()
  );
  const records = build(2);
  const staged = againstGithub(dir, github(cut.assets), ['stage', ...files]);
  assert.equal(staged.status, 0, staged.stderr);
  const promoted = againstGithub(dir, github(staged.assets), ['promote', ...files]);
  assert.equal(promoted.status, 0, promoted.stderr);
  verifyAssets(promoted.assets, records, names);

  // Under an asset's own name only what never became complete is replaced.
  const half = { id: 7, name: names[0], state: 'starter', size: 5, digest: null };
  const resumed = againstGithub(dir, github([half]), ['upload', files[0]]);
  assert.equal(resumed.status, 0, resumed.stderr);
  verifyAssets(resumed.assets, [records[0]], [names[0]]);
  const other = { id: 7, ...records[0], state: 'uploaded', digest: `sha256:${hex('other')}` };
  const refused = againstGithub(dir, github([other]), ['upload', files[0]]);
  assert.match(refused.stderr, /occupied by different or unverified bytes/);
  assert.deepEqual(refused.assets, [other]);

  const isPublic = againstGithub(dir, github([other], { release: { ...release, draft: false } }), ['stage', ...files]);
  assert.match(isPublic.stderr, /is not the expected draft/);
  assert.deepEqual(isPublic.assets, [other]);
});

test('a set cut between its renames is replaced whole by a rebuilt retry, wherever that one is cut, and a complete one never', (t) => {
  const dir = mkdtempSync(join(tmpdir(), 'release-assets-renames-'));
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  const ref = 'f'.repeat(40);
  const names = ['mixdog-desktop-win-x64.exe', 'mixdog-desktop-win-x64.exe.blockmap', 'latest.yml'];
  const files = names.map((name) => join(dir, name));
  const build = (attempt) =>
    names.map((name, at) => {
      const bytes = `${name} of attempt ${attempt}`;
      writeFileSync(files[at], bytes);
      return { name, size: Buffer.byteLength(bytes), digest: `sha256:${hex(bytes)}` };
    });
  const release = {
    id: 42,
    tag_name: 'v1.5.0',
    target_commitish: ref,
    draft: true,
    prerelease: false,
    upload_url: 'https://uploads.github.com/repos/o/r/releases/42/assets{?name,label}',
  };
  const env = {
    GH_TOKEN: 'token',
    GITHUB_REPOSITORY: 'o/r',
    RELEASE_TAG: 'v1.5.0',
    RELEASE_REF: ref,
    RELEASE_ID: '42',
  };
  const run = (command, assets, extra) =>
    againstGithub(dir, { release, assets, env, uploads: true, ...extra }, [command, ...files]);

  let assets = [];
  for (const [attempt, renames] of [
    [1, 1],
    [2, 2],
    [3, 0],
  ]) {
    build(attempt);
    const staged = run('stage', assets);
    assert.equal(staged.status, 0, staged.stderr);
    const cut = run('promote', staged.assets, { renames });
    assert.match(cut.stderr, /the rename broke off/);
    assets = cut.assets;
  }
  const records = build(4);
  const partly = run('stage', [{ id: 90, ...build(1)[0], state: 'uploaded' }]);
  build(4);
  const staged = run('stage', partly.assets);
  const isPublic = run('promote', staged.assets, { release: { ...release, draft: false } });
  assert.match(isPublic.stderr, /is not the expected draft/);
  assert.deepEqual(isPublic.assets, staged.assets);
  const replaced = run('promote', staged.assets);
  assert.equal(replaced.status, 0, replaced.stderr);
  assert.match(
    replaced.stdout,
    /left the draft's set unfinished: mixdog-desktop-win-x64\.exe \(uploaded, .* is replaced by/
  );
  verifyAssets(replaced.assets, records, names);

  const same = run('promote', run('stage', replaced.assets).assets);
  assert.equal(same.status, 0, same.stderr);
  verifyAssets(same.assets, records, names);

  build(5);
  const restaged = run('stage', replaced.assets);
  const refused = run('promote', restaged.assets);
  assert.match(refused.stderr, /occupied before its staged upload is promoted, in a complete set/);
  assert.deepEqual(refused.assets, restaged.assets);
});

test("no draft is published against a manifest that is missing, of another release or not a release's", () => {
  assert.throws(() => serverBundleRecords(null, '1.5.0'), /not one of release 1\.5\.0/);
  assert.throws(() => serverBundleRecords(manifest(), '1.5.1'), /it is version 1\.5\.0, the release is 1\.5\.1/);
  const short = manifest();
  delete short.binaries['darwin-x64'];
  short.build = manifestBuild(short.binaries);
  assert.throws(() => serverBundleRecords(short, '1.5.0'), /it lists darwin-arm64, linux-arm64, linux-x64, not/);
});
