import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { existsSync } from 'node:fs';
import { mkdir, mkdtemp, readdir, readFile, rm, stat, symlink, writeFile } from 'node:fs/promises';
import { homedir, tmpdir } from 'node:os';
import { dirname, isAbsolute, join, relative, sep } from 'node:path';
import test from 'node:test';

import {
  acquireLease,
  assertIsolation,
  copyDevAuth,
  instanceEnv,
  instanceProcessIds,
  isPidAlive,
  leaseIsStale,
  restoreProviderConfig,
  seedInstanceAuth,
  seedReadyConfig,
  stopInstance,
  sweep,
} from './dev-isolated.mjs';
import { DEV_DEBUG_PORT, devRendererPortFor, persistentDevProfileDir } from './dev-profile.mjs';

// Fixture instances must sit outside every shared location assertIsolation forbids. A TEMP
// inside ~/.mixdog (an agent session's scratch) is one of them, so the base moves out of it.
const isInside = (parent, path) => {
  const rel = relative(parent, path);
  return rel === '' || (rel.split(sep)[0] !== '..' && !isAbsolute(rel));
};
const fixtureBase = isInside(join(homedir(), '.mixdog'), tmpdir()) ? homedir() : tmpdir();

async function tempRoot(t) {
  const root = await mkdtemp(join(fixtureBase, 'mixdog-isolated-test-'));
  t.after(() => rm(root, { recursive: true, force: true }));
  return root;
}

async function deadPid() {
  const child = spawn(process.execPath, ['-e', '0']);
  await new Promise((resolve) => child.once('exit', resolve));
  return child.pid;
}

test('the instance environment never names the real data, userData or the shared dev profile', async (t) => {
  const root = await tempRoot(t);
  const instanceDir = join(root, 'instances', 'x-000000');
  const parent = {
    ...process.env,
    MIXDOG_DATA_DIR: join(homedir(), '.mixdog', 'data'),
    MIXDOG_HOME: join(homedir(), '.mixdog'),
    MIXDOG_DESKTOP_USER_DATA: 'C:\\real-user-data',
    MIXDOG_RELAY_URL: 'wss://relay.example.com',
  };
  const env = await instanceEnv({
    instanceDir,
    cdpPort: 9500,
    rendererPort: 10500,
    appDir: join(instanceDir, 'app', 'desktop'),
    parent,
  });
  for (const key of [
    'MIXDOG_DESKTOP_USER_DATA',
    'MIXDOG_HOME',
    'MIXDOG_DATA_DIR',
    'MIXDOG_RUNTIME_ROOT',
    'MIXDOG_BRIDGE_DISCOVERY_DIR',
    'MIXDOG_PROJECTS_FILE',
  ]) {
    assert.ok(env[key].startsWith(instanceDir), `${key}=${env[key]}`);
  }
  assert.equal(env.MIXDOG_RELAY_URL, 'off');
  assert.equal(env.MIXDOG_DEV_RENDERER_PORT, '10500');

  const ports = { instanceDir, cdpPort: 9500, rendererPort: 10500, parent };
  assert.throws(
    () => assertIsolation({ ...env, MIXDOG_DATA_DIR: join(homedir(), '.mixdog', 'data') }, ports),
    /MIXDOG_DATA_DIR/
  );
  assert.throws(() => assertIsolation({ ...env, MIXDOG_RELAY_URL: '' }, ports), /relay/);
  // A provider's credential file named by its variable may not be one of the shared locations' files.
  for (const shared of [join(homedir(), '.mixdog', 'data'), persistentDevProfileDir('default', parent)]) {
    assert.throws(
      () => assertIsolation({ ...env, CURSOR_OAUTH_CREDENTIALS_PATH: join(shared, 'cursor-oauth.json') }, ports),
      /CURSOR_OAUTH_CREDENTIALS_PATH/
    );
  }
  assert.throws(
    () => assertIsolation({ ...env, OPENAI_OAUTH_CREDENTIALS_PATH: join(homedir(), '.mixdog') }, ports),
    /OPENAI_OAUTH_CREDENTIALS_PATH/
  );
  assert.doesNotThrow(() =>
    assertIsolation({ ...env, CURSOR_OAUTH_CREDENTIALS_PATH: join(instanceDir, 'cursor-oauth.json') }, ports)
  );
  assert.throws(() => assertIsolation(env, { ...ports, cdpPort: DEV_DEBUG_PORT }), /9342/);
  assert.throws(() => assertIsolation(env, { ...ports, rendererPort: devRendererPortFor(DEV_DEBUG_PORT) }), /9342/);
  // An instance root placed inside a shared location is refused too.
  for (const shared of [join(homedir(), '.mixdog'), persistentDevProfileDir('default', parent)]) {
    const inside = join(shared, 'instances', 'y');
    const sharedEnv = Object.fromEntries(
      Object.entries(env).map(([key, value]) => [key, value.replace(instanceDir, inside)])
    );
    assert.throws(() => assertIsolation(sharedEnv, { ...ports, instanceDir: inside }), /shared location/);
  }
});

async function devProfile(root, { secrets = true } = {}) {
  const profile = join(root, 'dev-profile');
  await mkdir(join(profile, 'data', 'secrets'), { recursive: true });
  await writeFile(join(profile, 'data', 'provider-accounts.json'), '{}');
  await writeFile(join(profile, 'data', 'unrelated.json'), '{}');
  if (secrets) await writeFile(join(profile, 'data', 'secrets', 'a.dpapi'), 'secret');
  const dataDir = join(root, 'data');
  await mkdir(dataDir, { recursive: true });
  return { profile, dataDir };
}

const linkType = process.platform === 'win32' ? 'junction' : 'dir';

test('--copy-auth copies only allowlisted sign-ins; a missing secrets directory is a no-op', async (t) => {
  const root = await tempRoot(t);
  const { profile, dataDir } = await devProfile(root);
  assert.deepEqual(await copyDevAuth(dataDir, { devProfileDir: profile }), [
    'provider-accounts.json',
    'secrets/a.dpapi',
  ]);
  assert.equal(existsSync(join(dataDir, 'unrelated.json')), false);

  await rm(join(profile, 'data', 'secrets'), { recursive: true });
  const bare = join(root, 'data2');
  await mkdir(bare);
  assert.deepEqual(await copyDevAuth(bare, { devProfileDir: profile }), ['provider-accounts.json']);
});

test('--copy-auth leaves the connector sign-ins and the installation identity behind', async (t) => {
  const root = await tempRoot(t);
  const { profile, dataDir } = await devProfile(root);
  await writeFile(join(profile, 'data', 'secrets', 'mcp-oauth.ab12.dpapi'), 'grant');
  await writeFile(join(profile, 'data', 'installation-id'), 'the-dev-profile');
  assert.deepEqual(await copyDevAuth(dataDir, { devProfileDir: profile }), [
    'provider-accounts.json',
    'secrets/a.dpapi',
  ]);
  assert.equal(existsSync(join(dataDir, 'secrets', 'mcp-oauth.ab12.dpapi')), false);
  assert.equal(existsSync(join(dataDir, 'installation-id')), false);
});

const DAY_MS = 24 * 3600_000;
const GPT_ACCOUNT = '62c398ce-834f-4b32-bfab-03d9c95cd018';

/** The kept dev profile's layout: the pool file plus one GPT account credential beside it. */
async function gptProfile(root, overrides = {}) {
  const { profile, dataDir } = await devProfile(root);
  const accounts = join(profile, 'data', 'provider-accounts', 'openai-oauth');
  await mkdir(accounts, { recursive: true });
  const credential = {
    access_token: 'access-1',
    refresh_token: 'refresh-secret-1',
    expires_at: Date.now() + 10 * DAY_MS,
    account_id: 'acct',
    identity: { id: 'user:acct', email: 'dev@example.com' },
    ...overrides,
  };
  await writeFile(join(accounts, `${GPT_ACCOUNT}.json`), JSON.stringify(credential));
  return { profile, dataDir, credential, copiedPath: `provider-accounts/openai-oauth/${GPT_ACCOUNT}.json` };
}

/** Every file below `dir` with its bytes and mtime. */
async function snapshot(dir) {
  const rows = {};
  for (const entry of await readdir(dir)) {
    const path = join(dir, entry);
    const info = await stat(path);
    if (info.isDirectory()) {
      for (const [name, row] of Object.entries(await snapshot(path))) rows[join(entry, name)] = row;
    } else {
      rows[entry] = { bytes: (await readFile(path)).toString('hex'), mtimeMs: info.mtimeMs };
    }
  }
  return rows;
}

test('--copy-auth copies sign-ins without refresh tokens and leaves the kept profile byte-identical', async (t) => {
  const root = await tempRoot(t);
  const { profile, dataDir, credential, copiedPath } = await gptProfile(root);
  const data = join(profile, 'data');
  await writeFile(
    join(data, 'openai-oauth.json'),
    JSON.stringify({ access_token: 'access-0', refresh_token: 'refresh-secret-0', expires_at: credential.expires_at })
  );
  await writeFile(
    join(data, 'anthropic-oauth-credentials.json'),
    JSON.stringify({
      claudeAiOauth: { accessToken: 'claude-access', refreshToken: 'refresh-secret-2', expiresAt: 1, scopes: [] },
    })
  );
  const before = await snapshot(profile);

  const copied = await copyDevAuth(dataDir, { devProfileDir: profile });
  assert.deepEqual(copied.sort(), [
    'anthropic-oauth-credentials.json',
    'openai-oauth.json',
    'provider-accounts.json',
    copiedPath,
    'secrets/a.dpapi',
  ]);
  assert.deepEqual(await snapshot(profile), before, 'the kept profile is byte-identical after the copy');

  for (const name of ['anthropic-oauth-credentials.json', 'openai-oauth.json', copiedPath]) {
    assert.doesNotMatch(await readFile(join(dataDir, name), 'utf8'), /refresh/i, `${name} carries no refresh token`);
  }
  const { refresh_token: _kept, ...coasting } = credential;
  assert.deepEqual(JSON.parse(await readFile(join(dataDir, copiedPath), 'utf8')), coasting);
  assert.equal(
    JSON.parse(await readFile(join(dataDir, 'anthropic-oauth-credentials.json'), 'utf8')).claudeAiOauth.accessToken,
    'claude-access'
  );
  assert.equal(await readFile(join(dataDir, 'provider-accounts.json'), 'utf8'), '{}');
  // The source still holds every refresh token it had.
  assert.match(await readFile(join(profile, 'data', copiedPath), 'utf8'), /refresh-secret-1/);
});

test('--copy-auth never reads through a link out of the dev profile', async (t) => {
  const root = await tempRoot(t);
  const outside = join(root, 'outside');
  await mkdir(join(outside, 'secrets'), { recursive: true });
  await writeFile(join(outside, 'provider-accounts.json'), 'stolen');
  await writeFile(join(outside, 'secrets', 'x.dpapi'), 'stolen');

  // The profile directory itself, its data directory and its secrets directory.
  const linkedProfile = join(root, 'linked-profile');
  await symlink(outside, linkedProfile, linkType);
  const { profile, dataDir } = await devProfile(root);
  const linkedData = join(root, 'linked-data');
  await mkdir(linkedData);
  await symlink(outside, join(linkedData, 'data'), linkType);
  await rm(join(profile, 'data', 'secrets'), { recursive: true });
  await symlink(join(outside, 'secrets'), join(profile, 'data', 'secrets'), linkType);
  for (const devProfileDir of [linkedProfile, linkedData, profile]) {
    await assert.rejects(copyDevAuth(dataDir, { devProfileDir }), /symlink or junction/);
  }
  assert.equal(existsSync(join(dataDir, 'secrets', 'x.dpapi')), false);

  // A linked credential file (file symlinks need a privilege some Windows accounts lack).
  const fileProfile = join(root, 'file-profile');
  await mkdir(join(fileProfile, 'data'), { recursive: true });
  try {
    await symlink(join(outside, 'provider-accounts.json'), join(fileProfile, 'data', 'provider-accounts.json'), 'file');
  } catch (error) {
    if (error.code !== 'EPERM') throw error;
    t.diagnostic('file symlink not permitted here; skipping the linked-file case');
    return;
  }
  // A fresh destination: the profile case above already copied its own regular file.
  const fileDataDir = join(root, 'file-dest');
  await assert.rejects(copyDevAuth(fileDataDir, { devProfileDir: fileProfile }), /symlink or junction/);
  assert.equal(existsSync(join(fileDataDir, 'provider-accounts.json')), false);
});

test('--copy-auth refuses a link above the kept dev profile, but accepts a linked trusted root', async (t) => {
  const root = await tempRoot(t);
  const outside = join(root, 'outside');
  await mkdir(join(outside, 'default', 'data', 'secrets'), { recursive: true });
  await writeFile(join(outside, 'default', 'data', 'provider-accounts.json'), 'stolen');
  await writeFile(join(outside, 'default', 'data', 'secrets', 'x.dpapi'), 'stolen');
  await writeFile(join(outside, 'default', 'data', 'mixdog-config.json'), '{}');

  // base/mixdog-dev is a junction (on Windows: fs.symlinkSync(target, path, 'junction'), no admin needed).
  const base = join(root, 'base');
  await mkdir(base);
  const keptRoot = join(base, 'mixdog-dev');
  try {
    await symlink(outside, keptRoot, linkType);
  } catch (error) {
    if (error.code !== 'EPERM' && error.code !== 'EACCES') throw error;
    t.skip(`${linkType} creation denied (${error.code}); the ancestor-link case did not run`);
    return;
  }
  const dataDir = join(root, 'data');
  await mkdir(dataDir);

  // The default trusted root is the directory holding mixdog-dev.
  await assert.rejects(copyDevAuth(dataDir, { devProfileDir: join(keptRoot, 'default') }), /symlink or junction/);
  await assert.rejects(
    seedReadyConfig(dataDir, { withRoutes: true, devDataDir: join(keptRoot, 'default', 'data') }),
    /symlink or junction/
  );
  // A link deeper above the profile is caught from an explicit, higher trusted root.
  const deep = join(base, 'deep');
  await mkdir(deep);
  await symlink(outside, join(deep, 'kept'), linkType);
  await assert.rejects(
    copyDevAuth(dataDir, { devProfileDir: join(deep, 'kept', 'default'), trustedRoot: base }),
    /symlink or junction/
  );
  assert.deepEqual(await readdir(dataDir), []);

  // The trusted root itself may be reached through a link; only components below it are checked.
  await devProfile(root);
  const alias = join(root, 'alias');
  await symlink(root, alias, linkType);
  assert.deepEqual(await copyDevAuth(dataDir, { devProfileDir: join(alias, 'dev-profile'), trustedRoot: alias }), [
    'provider-accounts.json',
    'secrets/a.dpapi',
  ]);
});

test('stale leases (dead process) are reclaimed; live leases are never treated as stale or swept', async (t) => {
  const root = await tempRoot(t);
  const list = () => [];
  const writeLease = async (name, lease) => {
    const instanceDir = join(root, 'instances', `${name}-abcdef`);
    await mkdir(join(instanceDir, 'profile'), { recursive: true });
    await mkdir(join(root, 'leases'), { recursive: true });
    await mkdir(join(root, 'ports'), { recursive: true });
    await writeFile(join(root, 'ports', `${lease.cdpPort}.json`), JSON.stringify({ name }));
    await writeFile(join(root, 'leases', `${name}.json`), JSON.stringify({ name, instanceDir, ...lease }));
    return instanceDir;
  };
  const dead = await writeLease('dead', {
    pid: await deadPid(),
    cdpPort: 9601,
    startedAt: new Date().toISOString(),
    ttlMs: 60_000,
  });
  const longRunning = await writeLease('long-running', {
    pid: process.pid,
    cdpPort: 9602,
    startedAt: new Date(Date.now() - 3 * 3600_000).toISOString(),
  });
  await writeLease('live', { pid: process.pid, cdpPort: 9603, startedAt: new Date().toISOString(), ttlMs: 60_000 });

  assert.equal(leaseIsStale({ pid: process.pid, startedAt: new Date().toISOString() }), false);
  assert.equal(
    leaseIsStale({ pid: process.pid, startedAt: new Date(Date.now() - 3 * 3600_000).toISOString() }),
    false,
    'a live process is never stale regardless of age'
  );
  await acquireLease(root, 'dead', { list });
  assert.equal(existsSync(dead), false);
  await assert.rejects(acquireLease(root, 'live', { list }), /is running/);

  const swept = await sweep(root, { list });
  assert.deepEqual(swept, []);
  assert.equal(existsSync(longRunning), true);
  assert.deepEqual((await readdir(join(root, 'leases'))).sort(), ['dead.json', 'live.json', 'long-running.json']);
  assert.deepEqual((await readdir(join(root, 'ports'))).sort(), ['9602.json', '9603.json']);
});

test('process matching: the instance tree and its daemon, never a reused or unrelated pid', () => {
  const instanceDir = 'C:\\iso\\instances\\a-123456';
  const processes = [
    { pid: 10, ppid: 1, cmd: `node electron-vite.js dev --outDir ${instanceDir}\\app\\desktop\\out` },
    { pid: 11, ppid: 10, cmd: `electron.exe ${instanceDir}\\app\\desktop` },
    { pid: 12, ppid: 11, cmd: 'C:\\repo\\target\\mixdogd.exe serve' },
    { pid: 13, ppid: 12, cmd: 'node memory\\index.mjs' },
    { pid: 20, ppid: 1, cmd: 'electron.exe C:\\iso\\instances\\a-123456-ffffff\\app\\desktop' },
    { pid: 30, ppid: 1, cmd: 'electron.exe --remote-debugging-port=9342 .' },
    { pid: 40, ppid: 99, cmd: 'orphan child of a killed main' },
  ];
  const needle = `${instanceDir}\\`;
  assert.deepEqual(instanceProcessIds(processes, { needle }).sort(), [10, 11, 12, 13]);
  assert.deepEqual(
    instanceProcessIds(processes, { needle, ancestors: new Map([[99, undefined]]) }).sort(),
    [10, 11, 12, 13, 40]
  );
  assert.deepEqual(instanceProcessIds(processes, { needle: 'nothing', ancestors: new Map([[30, undefined]]) }), []);
});

test('process matching: a process naming a reused parent pid is not adopted (Windows keeps dead parents in ppid)', () => {
  const instanceDir = 'C:\\iso\\instances\\a-123456';
  const processes = [
    { pid: 10, ppid: 1, cmd: `electron.exe ${instanceDir}\\app\\desktop`, created: 5_000 },
    { pid: 11, ppid: 10, cmd: 'electron.exe --type=renderer', created: 5_100 },
    // Opened by the user long before; its real parent (pid 10 back then) died and the pid was reused.
    { pid: 50, ppid: 10, cmd: 'Notepad.exe', created: 1_000 },
    // Same story through an already killed ancestor (pid 77 started at 4_000).
    { pid: 51, ppid: 77, cmd: 'Notepad.exe', created: 2_000 },
    { pid: 52, ppid: 77, cmd: 'orphan child of the killed main', created: 4_500 },
  ];
  const ids = instanceProcessIds(processes, { needle: `${instanceDir}\\`, ancestors: new Map([[77, 4_000]]) }).sort();
  assert.deepEqual(ids, [10, 11, 52]);
});

test('process matching: a killed ancestor pid reused by another process does not adopt that process children', () => {
  const processes = [
    // pid 77 was our main (started 4_000, killed); an unrelated program now holds pid 77.
    { pid: 77, ppid: 1, cmd: 'unrelated.exe', created: 6_000 },
    { pid: 78, ppid: 77, cmd: 'child of the unrelated program', created: 6_100 },
    { pid: 79, ppid: 77, cmd: 'orphan child of the killed main', created: 4_500 },
  ];
  const ids = instanceProcessIds(processes, { needle: 'nothing', ancestors: new Map([[77, 4_000]]) }).sort();
  assert.deepEqual(ids, [79]);
});

test('stop kills the whole tree, including an orphaned daemon staged inside the instance, and deletes the instance', async (t) => {
  const root = await tempRoot(t);
  const instanceDir = join(root, 'instances', 'tree-abcdef');
  const profile = join(instanceDir, 'profile');
  await mkdir(join(profile, 'runtime'), { recursive: true });
  // A link like the real layout's: stopping must remove the link, not its target.
  const target = join(root, 'link-target');
  await mkdir(target);
  await writeFile(join(target, 'keep.txt'), 'x');
  await symlink(target, join(instanceDir, 'src'), process.platform === 'win32' ? 'junction' : 'dir');
  // Lease timestamp is recorded before instance processes spawn, just as startInstance does.
  const startedAt = new Date().toISOString();
  // A parent naming the instance that spawns a grandchild which does not.
  const tree = spawn(
    process.execPath,
    [
      '-e',
      "require('child_process').spawn(process.execPath,['-e','setInterval(()=>{},1e3)'],{stdio:'ignore'});console.log('ready');setInterval(()=>{},1e3)",
      join(instanceDir, 'marker'),
    ],
    { stdio: ['ignore', 'pipe', 'ignore'] }
  );
  const treeReady = new Promise((resolve) => tree.stdout.once('data', resolve));
  // An orphaned daemon running from the instance's staged `<instanceDir>/core/` copy.
  const daemonDir = join(instanceDir, 'core');
  await mkdir(daemonDir, { recursive: true });
  await writeFile(join(daemonDir, 'mixdogd'), 'setInterval(() => {}, 1000);');
  const daemon = spawn(process.execPath, [join(daemonDir, 'mixdogd')], {
    stdio: 'ignore',
    detached: true,
    windowsHide: true,
  });
  daemon.unref();
  t.after(() => {
    for (const pid of [tree.pid, daemon.pid]) if (isPidAlive(pid)) process.kill(pid);
  });
  await treeReady; // the grandchild exists once the parent says so

  const lease = { name: 'tree', instanceDir, profile, startedAt, cdpPort: 9700 };
  await mkdir(join(root, 'leases'), { recursive: true });
  await writeFile(join(root, 'leases', 'tree.json'), JSON.stringify(lease));
  const result = await stopInstance(root, lease);
  assert.deepEqual(result.remaining, []);
  assert.equal(result.removed, true);
  assert.ok(result.killed.includes(tree.pid) && result.killed.includes(daemon.pid));
  assert.equal(result.killed.length, 3, `killed ${result.killed}`);
  assert.equal(isPidAlive(tree.pid), false);
  assert.equal(isPidAlive(daemon.pid), false);
  assert.equal(existsSync(instanceDir), false);
  assert.equal(existsSync(join(target, 'keep.txt')), true);
  assert.deepEqual(await readdir(join(root, 'leases')), []);
});

/** An instance started from `profile` as startInstance starts one, with the lease it records. */
async function keepAuthInstance(root, profile, name, { copyAuth = false } = {}) {
  const lease = await acquireLease(root, name, { list: () => [] });
  const instanceDir = join(root, 'instances', `${name}-abcdef`);
  const dataDir = join(instanceDir, 'profile', 'data');
  await mkdir(dataDir, { recursive: true });
  const holder = { root, name, startedAt: lease.startedAt };
  const seeded = await seedInstanceAuth(dataDir, { devProfileDir: profile, holder, copyAuth });
  const current = {
    ...lease,
    pid: process.pid,
    instanceDir,
    profile: join(instanceDir, 'profile'),
    authCarry: { seeded: seeded.seeded },
  };
  await writeFile(join(root, 'leases', `${name}.json`), JSON.stringify(current));
  const stop = () => stopInstance(root, current, { list: () => [], devProfileDir: profile });
  return {
    dataDir,
    instanceDir,
    lease: current,
    carried: seeded.carried,
    heldBy: seeded.heldBy,
    providerConfigs: seeded.providerConfigs,
    developerOptions: seeded.developerOptions,
    stop,
  };
}

const XAI_POOL = { accounts: [{ id: 'default', label: 'Account 1' }], selectedId: 'default' };

async function signInToXai(dataDir, refreshToken) {
  const credential = {
    access_token: `access-${refreshToken}`,
    refresh_token: refreshToken,
    expires_at: Date.now() + DAY_MS,
  };
  await writeFile(join(dataDir, 'grok-oauth.json'), JSON.stringify(credential));
  const roster = await readFile(join(dataDir, 'provider-accounts.json'), 'utf8')
    .then(JSON.parse)
    .catch(() => ({ version: 1 }));
  roster.providers = { ...roster.providers, 'grok-oauth': XAI_POOL };
  await writeFile(join(dataDir, 'provider-accounts.json'), JSON.stringify(roster));
  return credential;
}

const readJsonFile = async (path) => JSON.parse(await readFile(path, 'utf8'));
const readCredential = (dataDir, name = 'grok-oauth.json') => readJsonFile(join(dataDir, name));

test('a start while a live instance, or one whose lease cannot be read, holds the sign-ins gets and saves none', async (t) => {
  const root = await tempRoot(t);
  const { profile } = await devProfile(root, { secrets: false });
  const first = await keepAuthInstance(root, profile, 'first');
  await signInToXai(first.dataDir, 'xai-refresh-1');
  await first.stop();
  const heldOut = async (name, pattern) => {
    const instance = await keepAuthInstance(root, profile, name);
    assert.deepEqual(instance.carried, []);
    assert.equal(existsSync(join(instance.dataDir, 'grok-oauth.json')), false);
    assert.match(instance.heldBy, pattern);
    return instance;
  };

  const holder = await keepAuthInstance(root, profile, 'holder');
  const other = await heldOut('other', /in use: isolated instance "holder".*--name holder/);
  const rotated = await signInToXai(holder.dataDir, 'xai-refresh-2');
  await signInToXai(other.dataDir, 'xai-other');
  assert.deepEqual((await other.stop()).carried, [], 'an instance that never held writes nothing back');
  await writeFile(join(root, 'leases', 'holder.json'), '{not json');
  await heldOut('unread', /lease of isolated instance "holder" .*cannot be read/);
  // A lease or a holder record that parses but does not say what it must holds them too.
  await writeFile(join(root, 'leases', 'holder.json'), '{}');
  await heldOut('shapeless', /lease of isolated instance "holder" .*cannot be read/);
  await writeFile(join(root, 'leases', 'holder.json'), JSON.stringify(holder.lease));
  const record = join(profile, 'dev-isolated-auth', 'holder.json');
  const written = await readFile(record, 'utf8');
  await writeFile(record, 'null');
  await heldOut('nameless', /names no instance/);
  // The holder's own stop finds its record under the root however a shell spelled it.
  await writeFile(
    record,
    process.platform === 'win32'
      ? written.replace(
          /"root":"([a-z])/i,
          (_, drive) => `"root":"${drive === drive.toUpperCase() ? drive.toLowerCase() : drive.toUpperCase()}`
        )
      : written
  );

  assert.deepEqual((await holder.stop()).carried, ['grok-oauth']);
  const next = await keepAuthInstance(root, profile, 'next');
  assert.deepEqual(next.carried, ['grok-oauth']);
  assert.deepEqual(await readCredential(next.dataDir), rotated);
});

test('a stop saves neither the --copy-auth copies of the kept profile nor connector sign-ins or identity', async (t) => {
  const root = await tempRoot(t);
  const { profile, copiedPath } = await gptProfile(root);
  const keptData = await snapshot(join(profile, 'data'));
  const instance = await keepAuthInstance(root, profile, 'plain', { copyAuth: true });
  assert.equal((await readCredential(instance.dataDir, copiedPath)).refresh_token, undefined);
  await mkdir(join(instance.dataDir, 'secrets'), { recursive: true });
  await writeFile(join(instance.dataDir, 'secrets', 'mcp-oauth.ab12.dpapi'), 'grant');
  await writeFile(join(instance.dataDir, 'installation-id'), 'the-instance');

  assert.deepEqual((await instance.stop()).carried, []);
  assert.deepEqual(await readdir(join(profile, 'dev-isolated-auth')), []);
  assert.deepEqual(await snapshot(join(profile, 'data')), keptData);
  const next = await keepAuthInstance(root, profile, 'next', { copyAuth: true });
  assert.equal((await readCredential(next.dataDir, copiedPath)).refresh_token, undefined);
});

test('the --copy-auth copy of the kept profile neither reads nor writes the kept sign-ins', async (t) => {
  const root = await tempRoot(t);
  const { profile } = await devProfile(root, { secrets: false });
  const first = await keepAuthInstance(root, profile, 'first');
  await signInToXai(first.dataDir, 'xai-refresh-1');
  await first.stop();
  await keepAuthInstance(root, profile, 'holder');
  const store = join(profile, 'dev-isolated-auth');
  await writeFile(join(store, 'broken-oauth.json'), '{not json');
  const before = await snapshot(store);

  const dataDir = join(root, 'plain-data');
  await mkdir(dataDir);
  assert.deepEqual(await copyDevAuth(dataDir, { devProfileDir: profile }), ['provider-accounts.json']);
  assert.equal(existsSync(join(dataDir, 'grok-oauth.json')), false);
  assert.equal(await readFile(join(dataDir, 'provider-accounts.json'), 'utf8'), '{}');
  assert.deepEqual(await snapshot(store), before);
});

test('a stop that cannot read a credential keeps the instance and its lease, and says why', async (t) => {
  const root = await tempRoot(t);
  const { profile } = await devProfile(root, { secrets: false });
  const first = await keepAuthInstance(root, profile, 'first');
  await signInToXai(first.dataDir, 'xai-refresh-1');
  await first.stop();
  const store = join(profile, 'dev-isolated-auth');
  const saved = await readFile(join(store, 'grok-oauth.json'), 'utf8');

  const broken = await keepAuthInstance(root, profile, 'broken');
  await writeFile(join(broken.dataDir, 'grok-oauth.json'), '{"access_token":');
  const result = await broken.stop();
  assert.equal(result.removed, false);
  assert.match(result.unsaved, /were not saved.*grok-oauth\.json is not valid JSON/);
  assert.equal(existsSync(broken.instanceDir), true);
  assert.equal(existsSync(join(root, 'leases', 'broken.json')), true);
  assert.equal(await readFile(join(store, 'grok-oauth.json'), 'utf8'), saved);
  assert.match((await keepAuthInstance(root, profile, 'next')).heldBy, /in use: isolated instance "broken"/);
});

test('a late sweep of an instance that no longer holds the sign-ins never overwrites a newer rotation', async (t) => {
  const root = await tempRoot(t);
  const { profile } = await devProfile(root, { secrets: false });
  const first = await keepAuthInstance(root, profile, 'first');
  await signInToXai(first.dataDir, 'xai-refresh-1');
  assert.deepEqual((await first.stop()).carried, ['grok-oauth']);
  // `first` saved, then died before its folder and lease were deleted.
  await mkdir(first.dataDir, { recursive: true });
  await writeFile(join(first.dataDir, 'provider-accounts.json'), '{}');
  await signInToXai(first.dataDir, 'xai-refresh-1');
  await writeFile(join(root, 'leases', 'first.json'), JSON.stringify({ ...first.lease, pid: await deadPid() }));

  const second = await keepAuthInstance(root, profile, 'second');
  const rotated = await signInToXai(second.dataDir, 'xai-refresh-2');
  await second.stop();

  const swept = await sweep(root, { list: () => [], devProfileDir: profile });
  assert.deepEqual(
    swept.map((result) => [result.name, result.removed, result.carried]),
    [['first', true, []]]
  );
  const next = await keepAuthInstance(root, profile, 'next');
  assert.deepEqual(await readCredential(next.dataDir), rotated);
});

const OAUTH_SIGN_INS = {
  'cursor-oauth.json': { access_token: 'cursor-access', refresh_token: 'cursor-refresh' },
  'openai-oauth.json': { access_token: 'gpt-access', refresh_token: 'gpt-refresh', account_id: 'acct' },
  'anthropic-oauth-credentials.json': {
    claudeAiOauth: { accessToken: 'claude-access', refreshToken: 'claude-refresh' },
  },
  'antigravity-oauth.json': { access_token: 'ag-access', refresh_token: 'ag-refresh', project_id: 'proj' },
  'provider-accounts/cursor-oauth/0b0f1c3e-2a4d-4e6f-8a1b-2c3d4e5f6a7b.json': {
    access_token: 'cursor-2-access',
    refresh_token: 'cursor-2-refresh',
  },
};

async function signInToAll(dataDir) {
  for (const [rel, credential] of Object.entries(OAUTH_SIGN_INS)) {
    await mkdir(dirname(join(dataDir, rel)), { recursive: true });
    await writeFile(join(dataDir, rel), JSON.stringify(credential));
  }
}

test('every OAuth sign-in survives a stop and the reclaim of an instance whose owner died', async (t) => {
  const root = await tempRoot(t);
  const { profile } = await devProfile(root, { secrets: false });
  const providers = ['anthropic-oauth', 'antigravity-oauth', 'cursor-oauth', 'openai-oauth'];

  const first = await keepAuthInstance(root, profile, 'first');
  await signInToAll(first.dataDir);
  assert.deepEqual((await first.stop()).carried.sort(), providers);

  const second = await keepAuthInstance(root, profile, 'second');
  assert.deepEqual(second.carried.sort(), providers);
  for (const [rel, credential] of Object.entries(OAUTH_SIGN_INS)) {
    assert.deepEqual(await readCredential(second.dataDir, rel), credential);
  }
  // Its owner dies: the next start's sweep saves it before the start claims the sign-ins.
  const rotated = { access_token: 'cursor-access-2', refresh_token: 'cursor-refresh-2' };
  await writeFile(join(second.dataDir, 'cursor-oauth.json'), JSON.stringify(rotated));
  await writeFile(join(root, 'leases', 'second.json'), JSON.stringify({ ...second.lease, pid: await deadPid() }));
  const swept = await sweep(root, { list: () => [], devProfileDir: profile });
  assert.deepEqual(
    swept.map((result) => [result.name, result.removed]),
    [['second', true]]
  );

  const third = await keepAuthInstance(root, profile, 'third');
  assert.deepEqual(await readCredential(third.dataDir, 'cursor-oauth.json'), rotated);
  assert.deepEqual(
    await readCredential(third.dataDir, 'antigravity-oauth.json'),
    OAUTH_SIGN_INS['antigravity-oauth.json']
  );
});

/** The instance config as startInstance leaves it: the ready config, then the kept providers' config. */
async function seedConfigAsStart(instance, profile, { copyAuth, skipOnboarding }) {
  if (copyAuth || skipOnboarding) {
    await seedReadyConfig(instance.dataDir, {
      withRoutes: copyAuth,
      skipOnboarding,
      devDataDir: join(profile, 'data'),
    });
  }
  await restoreProviderConfig(instance.dataDir, instance.providerConfigs, instance.developerOptions);
  // A first start with nothing kept and onboarding left to run writes no config.
  return readJsonFile(join(instance.dataDir, 'mixdog-config.json')).catch(() => ({}));
}

async function setProviderConfig(dataDir, provider, entry) {
  const file = join(dataDir, 'mixdog-config.json');
  const config = await readJsonFile(file).catch(() => ({}));
  config.agent = { ...config.agent, providers: { ...config.agent?.providers, [provider]: entry } };
  await writeFile(file, JSON.stringify(config));
}

test('a provider signed out and removed in an instance is neither kept nor restored as connected', async (t) => {
  const root = await tempRoot(t);
  const { profile } = await devProfile(root, { secrets: false });
  const first = await keepAuthInstance(root, profile, 'first');
  await signInToAll(first.dataDir);
  await setProviderConfig(first.dataDir, 'cursor-oauth', { enabled: true });
  await first.stop();

  const second = await keepAuthInstance(root, profile, 'second');
  await seedConfigAsStart(second, profile, { copyAuth: false, skipOnboarding: true });
  await rm(join(second.dataDir, 'cursor-oauth.json'));
  await rm(join(second.dataDir, 'provider-accounts', 'cursor-oauth'), { recursive: true });
  await setProviderConfig(second.dataDir, 'cursor-oauth', { enabled: false });
  await second.stop();

  const third = await keepAuthInstance(root, profile, 'third');
  const config = await seedConfigAsStart(third, profile, { copyAuth: false, skipOnboarding: true });
  assert.equal(third.carried.includes('cursor-oauth'), false);
  assert.equal(config.agent.providers['cursor-oauth'], undefined);
});
