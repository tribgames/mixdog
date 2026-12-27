import assert from 'node:assert/strict';
import { mkdir, mkdtemp, readFile, stat, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import test from 'node:test';

import { stageNativeTools } from './stage-native-tools.mjs';

const fakeDownload = async (kind, target, cacheDir) => {
  const file = join(cacheDir, `${kind}-${target.platform}-${target.arch}`);
  await mkdir(cacheDir, { recursive: true });
  await writeFile(file, `${kind} for ${target.platform}-${target.arch}`);
  return file;
};

test('only the external graph program is staged; patch and spawn are core libraries', async () => {
  const root = await mkdtemp(join(tmpdir(), 'stage-native-tools-'));
  const staged = await stageNativeTools({ root, platform: 'linux', arch: 'arm64', download: fakeDownload });
  assert.deepEqual(
    staged.map((file) => file.slice(root.length + 1).replaceAll('\\', '/')),
    ['native-tools/mixdog-graph']
  );
  assert.equal(await readFile(staged[0], 'utf8'), 'graph for linux-arm64');
  if (process.platform !== 'win32') assert.equal((await stat(staged[0])).mode & 0o777, 0o755);
});
