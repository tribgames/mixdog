import assert from 'node:assert/strict';
import { execFile } from 'node:child_process';
import { join } from 'node:path';
import test from 'node:test';
import { promisify } from 'node:util';

import electron from 'electron';
import { bundleElectronEntry, electronProcessEnv, withTempWorkspace } from '../../../scripts/electron-harness.mjs';

const runFixture = () =>
  withTempWorkspace(
    'mixdog-remote-field-',
    async (directory) => {
      const outfile = join(directory, 'index.mjs');
      await bundleElectronEntry({
        entry: new URL('./test-fixtures/remote-field.ts', import.meta.url),
        outfile,
        external: ['electron', 'ws'],
      });
      const env = electronProcessEnv({ REMOTE_FIELD_DIRECTORY: directory });
      const run = await promisify(execFile)(electron, [outfile], { env, windowsHide: true, timeout: 60_000 }).catch(
        (error) => error
      );
      const stdout = String(run.stdout ?? '');
      const marker = stdout.split('REMOTE_FIELD_RESULT ')[1];
      const evidence = `${run.message ?? ''}\n${stdout.slice(-2000)}\n${String(run.stderr ?? '').slice(-6000)}`;
      assert.ok(marker, `no result\n${evidence}`);
      return JSON.parse(marker.split('\n')[0]);
    },
    { maxRetries: 5, retryDelay: 200 }
  );

test('the focused field is told as secret or not through frames and shadow roots, never with its value', async () => {
  const result = await runFixture();
  const secrets = [
    'password',
    'code',
    'open shadow secret',
    'closed shadow secret',
    'frame secret',
    'process secret',
    'nested secret',
  ];
  const texts = ['name', 'open shadow text', 'closed shadow text', 'frame text', 'process text', 'nested text'];
  for (const [names, secret] of [
    [secrets, true],
    [texts, false],
  ]) {
    for (const name of names) {
      assert.equal(result[name]?.secret, secret, name);
      assert.ok(result[name].id, `${name} is a field`);
    }
  }
  assert.equal(new Set([...secrets, ...texts].map((name) => result[name].id)).size, secrets.length + texts.length);
  const none = { id: '', secret: false };
  assert.deepEqual([result.none, result.plain, result.blurred, result.navigated], [none, none, none, none]);
  assert.doesNotMatch(JSON.stringify(result), /hunter2/);
  for (const name of [...secrets, ...texts]) assert.match(result[name].id, /^\d+$/, 'an id tells nothing of the page');
  assert.equal(result['nested closed shadow'], null, 'what holds the focus there cannot be told');
  assert.equal(result['frame navigated']?.secret, true, 'the new document of a frame is read');

  // The page shows its password: the same field, no longer a secret one.
  const { id } = result.password;
  assert.deepEqual(result['password again'], { id, secret: true });
  assert.deepEqual(result['password shown'], { id, secret: false });
  assert.deepEqual(result['password hidden'], { id, secret: true });
  assert.equal(result.finished, true, 'the page keeps its own long script');
});
