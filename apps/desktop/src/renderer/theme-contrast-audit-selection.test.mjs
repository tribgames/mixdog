import assert from 'node:assert/strict';
import { readdirSync } from 'node:fs';
import test from 'node:test';
import { fileURLToPath } from 'node:url';
import { selectChangedTests } from '../../../../scripts/lib/changed-tests.mjs';

const desktop = fileURLToPath(new URL('../../', import.meta.url));
const parts = readdirSync(new URL('.', import.meta.url))
  .filter((name) => /^theme-contrast-audit.*\.slow\.test\.mjs$/.test(name))
  .map((name) => `src/renderer/${name}`);

test('a change to what the contrast audit bundles selects every part of it under --changed', () => {
  assert.equal(parts.length, 3);
  for (const changed of ['src/renderer/ui/tokens.css', 'src/renderer/desktop.css', 'src/renderer/Composer.tsx']) {
    assert.deepEqual(selectChangedTests(parts, [changed], desktop).selected, parts, changed);
  }
});
