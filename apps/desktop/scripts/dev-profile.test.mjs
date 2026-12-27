import assert from 'node:assert/strict';
import { execFile } from 'node:child_process';
import { mkdtemp, readdir, readFile, rm, stat, writeFile } from 'node:fs/promises';
import { createServer } from 'node:net';
import { tmpdir } from 'node:os';
import { isAbsolute, join, relative } from 'node:path';
import { fileURLToPath } from 'node:url';
import { promisify } from 'node:util';
import test from 'node:test';

import {
  assertDebugPortAvailable,
  createIsolatedDevEnv,
  createPersistentDevEnv,
  persistentDevProfileDir,
} from './dev-profile.mjs';

const exec = promisify(execFile);
const helper = fileURLToPath(new URL('./dev-profile.mjs', import.meta.url));

async function occupiedPort(t) {
  const server = createServer();
  await new Promise((resolve) => server.listen(0, '127.0.0.1', resolve));
  t.after(
    () =>
      new Promise((resolve, reject) => {
        server.close((error) => (error ? reject(error) : resolve()));
      })
  );
  return server.address().port;
}

test('dev environment isolates every store and connection from the installed parent', async (t) => {
  const root = await mkdtemp(join(tmpdir(), 'mixdog-dev-env-test-'));
  t.after(() => rm(root, { recursive: true, force: true }));
  const parent = {
    PATH: process.env.PATH,
    MIXDOG_HOME: 'live-home',
    MIXDOG_DATA_DIR: 'live-data',
    MIXDOG_RUNTIME_ROOT: 'live-runtime',
    MIXDOG_BRIDGE_DISCOVERY_DIR: 'live-bridges',
    MIXDOG_DESKTOP_USER_DATA: 'live-profile',
    MIXDOG_PROJECTS_FILE: 'live-projects',
    MIXDOG_RELAY_URL: 'wss://live-relay',
    MIXDOG_SUPERVISOR_PID: '1234',
    MIXDOG_DAEMON_HOST: '1',
    ELECTRON_RUN_AS_NODE: '1',
    ELECTRON_RENDERER_URL: 'http://live-renderer',
    mixdog_unknown_override: 'live-override',
  };
  const original = { ...parent };
  const env = await createIsolatedDevEnv(parent, root);
  assert.deepEqual(parent, original, 'must not mutate the calling session');
  assert.equal(env.PATH, parent.PATH);
  assert.equal(env.MIXDOG_DISABLE_PROJECT_MARKERS, '1');
  const profile = env.MIXDOG_DESKTOP_USER_DATA;
  assert.equal(isAbsolute(profile), true);
  assert.equal((await stat(profile)).isDirectory(), true);
  assert.deepEqual((await readdir(profile)).sort(), ['bridges', 'data', 'home', 'runtime']);
  for (const key of [
    'MIXDOG_HOME',
    'MIXDOG_CONFIG_DIR',
    'MIXDOG_USER_DATA_BACKUP_ROOT',
    'MIXDOG_DATA_DIR',
    'MIXDOG_RUNTIME_ROOT',
    'MIXDOG_BRIDGE_DISCOVERY_DIR',
    'MIXDOG_PROJECTS_FILE',
  ]) {
    const childPath = relative(profile, env[key]);
    assert.ok(childPath && !childPath.startsWith('..') && !isAbsolute(childPath), key);
    assert.notEqual(env[key], parent[key]);
  }
  for (const key of [
    'MIXDOG_RELAY_URL',
    'MIXDOG_SUPERVISOR_PID',
    'MIXDOG_DAEMON_HOST',
    'ELECTRON_RUN_AS_NODE',
    'ELECTRON_RENDERER_URL',
    'mixdog_unknown_override',
  ])
    assert.equal(env[key], undefined, key);

  const second = await createIsolatedDevEnv(parent, root);
  for (const key of [
    'MIXDOG_DESKTOP_USER_DATA',
    'MIXDOG_HOME',
    'MIXDOG_DATA_DIR',
    'MIXDOG_RUNTIME_ROOT',
    'MIXDOG_BRIDGE_DISCOVERY_DIR',
    'MIXDOG_PROJECTS_FILE',
  ])
    assert.notEqual(env[key], second[key], key);
});

test('only the Google OAuth client crosses into an isolated or kept dev profile', async (t) => {
  const root = await mkdtemp(join(tmpdir(), 'mixdog-dev-google-test-'));
  t.after(() => rm(root, { recursive: true, force: true }));
  const parent = {
    PATH: process.env.PATH,
    MIXDOG_GOOGLE_OAUTH_CLIENT_ID: 'mixdog.apps.googleusercontent.com',
    MIXDOG_GOOGLE_OAUTH_CLIENT_SECRET: 'GOCSPX-public',
    // A near miss and a neighbouring override are still stripped.
    MIXDOG_GOOGLE_OAUTH_CLIENT_ID_OVERRIDE: 'x',
    MIXDOG_GOOGLE_API_KEY: 'live-key',
    MIXDOG_RELAY_URL: 'wss://live-relay',
  };
  for (const env of [
    await createIsolatedDevEnv(parent, root),
    await createPersistentDevEnv(parent, join(root, 'kept')),
  ]) {
    assert.equal(env.MIXDOG_GOOGLE_OAUTH_CLIENT_ID, 'mixdog.apps.googleusercontent.com');
    assert.equal(env.MIXDOG_GOOGLE_OAUTH_CLIENT_SECRET, 'GOCSPX-public');
    for (const key of ['MIXDOG_GOOGLE_OAUTH_CLIENT_ID_OVERRIDE', 'MIXDOG_GOOGLE_API_KEY', 'MIXDOG_RELAY_URL']) {
      assert.equal(env[key], undefined, key);
    }
  }
  const unset = await createIsolatedDevEnv({ PATH: process.env.PATH }, root);
  assert.equal('MIXDOG_GOOGLE_OAUTH_CLIENT_ID' in unset, false);
  assert.equal('MIXDOG_GOOGLE_OAUTH_CLIENT_SECRET' in unset, false);
});

test('kept dev profile is reused across launches and keeps its data', async (t) => {
  const root = await mkdtemp(join(tmpdir(), 'mixdog-dev-kept-test-'));
  t.after(() => rm(root, { recursive: true, force: true }));
  const parent = { PATH: process.env.PATH, LOCALAPPDATA: root, MIXDOG_DATA_DIR: 'live-data' };
  const profile = persistentDevProfileDir('default', parent);
  assert.equal(profile, join(root, 'mixdog-dev', 'default'));
  const first = await createPersistentDevEnv(parent, profile);
  assert.equal(first.MIXDOG_DESKTOP_USER_DATA, profile);
  assert.notEqual(first.MIXDOG_DATA_DIR, 'live-data');
  await writeFile(join(first.MIXDOG_DATA_DIR, 'marker.json'), '{}');
  const second = await createPersistentDevEnv(parent, profile);
  assert.deepEqual(second, first);
  assert.equal(await readFile(join(second.MIXDOG_DATA_DIR, 'marker.json'), 'utf8'), '{}');
  for (const name of ['../live', '', '-x', 'a/b']) {
    assert.throws(() => persistentDevProfileDir(name, parent), /Profile name/, name);
  }
});

test('occupied debug port fails immediately rather than attaching to another app', async (t) => {
  const port = await occupiedPort(t);
  await assert.rejects(assertDebugPortAvailable(port), /EADDRINUSE/);
  await assert.rejects(
    exec(process.execPath, [helper, '--env-json', '--port', String(port)]),
    (error) => error.code === 1 && error.stdout === '' && /EADDRINUSE/.test(error.stderr)
  );
});
