import assert from 'node:assert/strict';
import { execFile } from 'node:child_process';
import { mkdir, mkdtemp, rm, writeFile } from 'node:fs/promises';
import { createRequire } from 'node:module';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { promisify } from 'node:util';
import test from 'node:test';

import electron from 'electron';

import { bundleElectronEntry, electronProcessEnv } from '../../../scripts/electron-harness.mjs';

async function runFixture() {
  const directory = await mkdtemp(join(tmpdir(), 'mixdog-handoff-page-'));
  try {
    // The image worker resolves sharp from its own folder.
    await mkdir(join(directory, 'node_modules/sharp'), { recursive: true });
    const sharp = JSON.stringify(createRequire(import.meta.url).resolve('sharp'));
    await writeFile(join(directory, 'node_modules/sharp/index.js'), `module.exports = require(${sharp});`);
    const entry = join(directory, 'handoff-page.mjs');
    await bundleElectronEntry({ entry: new URL('./test-fixtures/handoff-page.ts', import.meta.url), outfile: entry });
    const run = await promisify(execFile)(electron, [entry], {
      env: electronProcessEnv({ HANDOFF_PAGE_DIRECTORY: directory, MIXDOG_DATA_DIR: join(directory, 'data') }),
      windowsHide: true,
      timeout: 60_000,
      maxBuffer: 8 * 1024 * 1024,
    }).catch((error) => error);
    const stdout = String(run.stdout ?? '');
    const evidence = `\n--- stdout ---\n${stdout.slice(-4000)}\n--- stderr ---\n${String(run.stderr ?? '').slice(-8000)}`;
    assert.ok(!(run instanceof Error), `fixture failed: ${String(run.message).split('\n')[0]}${evidence}`);
    const marker = stdout.split('HANDOFF_PAGE_RESULT ')[1];
    assert.ok(marker, `fixture exited without a HANDOFF_PAGE_RESULT marker${evidence}`);
    return JSON.parse(marker.split('\n')[0]);
  } finally {
    await rm(directory, { recursive: true, force: true, maxRetries: 10, retryDelay: 150 });
  }
}

/** What every card names of its page, with or without a picture of it. */
function assertFacts({ login, untabbed, card, secret }, pageId, label) {
  for (const [name, { answer }] of Object.entries({ login, untabbed, card, secret })) {
    assert.equal(answer.error, undefined, `${label} ${name}`);
    assert.equal(answer.pageTitle, 'The Internet', `${label} ${name}: title`);
    assert.match(answer.favicon, /^data:image\/png;base64,/, `${label} ${name}: icon`);
  }
  for (const { answer } of [login, untabbed]) {
    assert.equal(answer.accounts.length, 1, `${label}: the saved login is offered`);
    assert.doesNotMatch(JSON.stringify(answer), /tomsmith|stored-password/, `${label}: masked`);
  }
  assert.equal(secret.answer.form, 'login', label);
  assert.equal(secret.answer.tab, pageId, label);
}

test('a page nobody has shown answers what a sign-in and a secret card need, through the core engine lane', {
  timeout: 90_000,
  skip: process.platform !== 'win32' && 'Windows only',
}, async () => {
  const { pageId, engineMode, hidden, url, tool, precheck, filled, typed, stalled, outside, during } =
    await runFixture();
  assert.equal(engineMode, true);
  assertFacts(hidden, pageId, 'hidden');
  for (const [name, { answer }] of Object.entries(hidden)) assert.ok(answer.snapshot, `hidden ${name}: snapshot`);
  assert.match(url.answer.url, /^https:\/\/localhost:\d+\/login$/);
  assert.match(tool.answer.error, /engine methods/, 'a tool action still goes through the engine lane alone');

  assert.equal(precheck.text, 'ready');
  assert.deepEqual(filled.answer, { text: 'entered', usernameFilled: true });
  assert.deepEqual(typed, ['tomsmith', 'typed-password']);

  for (const { error } of outside) assert.match(error, /^unknown browser action/);
  assert.deepEqual(during, {
    hash: ['ready', 'entered', true],
    pushState: ['ready', 'entered', true],
    replaceState: ['ready', 'entered', true],
    replaced: ['ready', 'no_field', false],
    reload: ['page_changed', null, false],
  });

  assertFacts(stalled, pageId, 'stalled snapshot');
  for (const [name, { answer }] of Object.entries(stalled)) assert.equal(answer.snapshot, undefined, name);
});
