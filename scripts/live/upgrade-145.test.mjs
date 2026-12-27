// Pure parts of the upgrade check: the app lookup, the vector layout and the marker verdicts. Starts no app.
import assert from 'node:assert/strict';
import { join, resolve } from 'node:path';
import test from 'node:test';
import { mkdtempSync, mkdirSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';

import { backupProblems, upgradeEnvironment, vectorDigest } from './upgrade-145.mjs';

import { isolatedPaths } from '../rust-core/lib/core-session.mjs';

test('backup-enabled validation stays inside its owned root and ordinary helper behavior stays disabled', () => {
  const paths = isolatedPaths(resolve('owned-upgrade'));
  const yes = upgradeEnvironment(paths, true),
    no = upgradeEnvironment(paths);
  assert.equal(yes.MIXDOG_SKIP_USER_DATA_BACKUP, '0');
  assert.equal(no.MIXDOG_SKIP_USER_DATA_BACKUP, '1');
  assert.equal(yes.MIXDOG_USER_DATA_BACKUP_ROOT, join(paths.root, 'user-data-backups'));
  assert.equal(yes.MIXDOG_DESKTOP_USER_DATA, join(paths.appData, 'Mixdog'));
  assert.equal(yes.MIXDOG_RELAY_URL, 'off');
});

test('a backup must be complete, of this incarnation and carry the expected config', () => {
  const dataDir = resolve('owned/data');
  const good = {
    manifest: { dataDir, instanceId: 'fixture', createdAt: 'now', reason: 'write' },
    config: { future: { flag: false } },
    dataDir,
    instanceId: 'fixture',
    expected: { future: { flag: false } },
  };
  assert.deepEqual(backupProblems(good), []);
  assert.deepEqual(backupProblems({ ...good, manifest: { ...good.manifest, instanceId: 'another' } }), [
    'backup incarnation',
  ]);
  assert.deepEqual(backupProblems({ ...good, config: {} }), ['backup config future.flag']);
  assert.ok(backupProblems({ ...good, manifest: {} }).includes('backup completion metadata'));
});

test('source preservation records hashes and detects changed vector bytes without returning their contents', () => {
  const root = mkdtempSync(join(tmpdir(), 'upgrade-vector-'));
  try {
    const profile = join(root, 'profile');
    mkdirSync(profile);
    writeFileSync(join(profile, 'settings.json'), '{"synthetic":true}');
    const before = vectorDigest({ profile });
    assert.deepEqual(Object.keys(before), ['profile/settings.json']);
    assert.match(before['profile/settings.json'], /^[0-9a-f]{64}$/);
    assert.deepEqual(vectorDigest({ profile }), before);
    writeFileSync(join(profile, 'settings.json'), '{"synthetic":false}');
    assert.notDeepEqual(vectorDigest({ profile }), before);
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});
