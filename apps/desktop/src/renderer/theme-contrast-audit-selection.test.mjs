import assert from 'node:assert/strict';
import test from 'node:test';
import { fileURLToPath } from 'node:url';
import { selectChangedTests } from '../../../../scripts/lib/changed-tests.mjs';

const desktop = fileURLToPath(new URL('../../', import.meta.url));
const audit = ['src/renderer/theme-contrast-audit.slow.test.mjs'];

test('a change to what the contrast audit bundles selects it under --changed', () => {
  for (const changed of ['src/renderer/ui/tokens.css', 'src/renderer/desktop.css', 'src/renderer/Composer.tsx']) {
    assert.deepEqual(selectChangedTests(audit, [changed], desktop).selected, audit, changed);
  }
});
