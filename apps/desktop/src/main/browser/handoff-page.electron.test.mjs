import assert from 'node:assert/strict';
import { join } from 'node:path';
import test from 'node:test';

import { bundleElectronEntry, withTempWorkspace } from '../../../scripts/electron-harness.mjs';
import { placeSharp, runElectronFixture } from './electron-fixture.test-helper.mjs';

const runFixture = () =>
  withTempWorkspace(
    'mixdog-handoff-page-',
    async (directory) => {
      await placeSharp(directory);
      const outfile = join(directory, 'handoff-page.mjs');
      await bundleElectronEntry({ entry: new URL('./test-fixtures/handoff-page.ts', import.meta.url), outfile });
      return runElectronFixture(outfile, 'HANDOFF_PAGE', {
        HANDOFF_PAGE_DIRECTORY: directory,
        MIXDOG_DATA_DIR: join(directory, 'data'),
      });
    },
    { maxRetries: 10, retryDelay: 150 }
  );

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
