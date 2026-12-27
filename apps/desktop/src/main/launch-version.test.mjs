import assert from 'node:assert/strict';
import { mkdtemp, readFile, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { test } from 'node:test';

import { peekWhatsNew } from '../renderer/settings/whats-new.ts';
import { LAUNCH_VERSION_FILE, recordLaunchVersion } from './launch-version.ts';

const unexpectedFailure = (error) => assert.fail(`unexpected write failure: ${error}`);
const launch = (file, version, argv = []) => recordLaunchVersion(file, version, argv, unexpectedFailure);
const record = async (file) => JSON.parse(await readFile(file, 'utf8'));

async function withProfile(run) {
  const dir = await mkdtemp(join(tmpdir(), 'mixdog-launch-version-'));
  try {
    await run(join(dir, LAUNCH_VERSION_FILE), dir);
  } finally {
    await rm(dir, { recursive: true, force: true });
  }
}

test('the NSIS relaunch after 1.1.0 -> 1.1.1 is an update even with no earlier record', () =>
  withProfile(async (file) => {
    assert.equal(await launch(file, '1.1.1', ['Mixdog.exe', '--updated']), true);
    assert.deepEqual(await record(file), { lastLaunched: '1.1.1', pendingAnnouncement: '1.1.1' });
  }));

test('an update launch that fails to show the banner still announces on the next ordinary launch', () =>
  withProfile(async (file) => {
    await writeFile(file, '1.1.0\n'); // the first, bare form of the record
    // Launch 1: the update; localStorage was lost and the banner never renders.
    const storage = new Map();
    const local = { getItem: (key) => storage.get(key) ?? null, setItem: (key, value) => storage.set(key, value) };
    assert.equal(await launch(file, '1.1.1'), true);
    assert.equal(peekWhatsNew(local, '1.1.1', true), 'pending');
    // Launch 2: no flag, same version, nothing acknowledged yet.
    assert.equal(await launch(file, '1.1.1'), true, 'still pending');
    assert.equal(peekWhatsNew(local, '1.1.1', true), 'pending');
    assert.equal(storage.size, 0, 'not mistaken for a fresh install');
  }));

// A crash can leave the record empty or NUL-filled. Read as a version that is
// 0.0.0, so every launch after it would announce an update nobody installed.
for (const [label, content] of [
  ['NUL-filled', Buffer.alloc(40)],
  ['NUL and whitespace', '\0\0\n\0 '],
  ['truncated JSON', '{"lastLaunched":"1.2'],
  ['junk', 'not a version'],
]) {
  test(`a ${label} record is no record: no spurious update, and the next launch rewrites it`, () =>
    withProfile(async (file) => {
      await writeFile(file, content);
      assert.equal(await launch(file, '1.2.1'), false);
      assert.deepEqual(await record(file), { lastLaunched: '1.2.1' });
      assert.equal(await launch(file, '1.2.1'), false);
    }));
}
