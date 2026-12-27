import assert from 'node:assert/strict';
import test from 'node:test';

import { visualizeSourceFileName } from './visualize-source.ts';

test('downloaded source gets a safe name with the right extension', () => {
  assert.equal(visualizeSourceFileName({ label: 'Flow', inline: { kind: 'mermaid', source: '' } }), 'Flow.mmd');
  assert.equal(visualizeSourceFileName({ label: 'a/b: c', inline: { kind: 'svg', source: '' } }), 'a-b- c.svg');
  assert.equal(visualizeSourceFileName({ label: 'index.html' }), 'index.html');
  assert.equal(visualizeSourceFileName({ label: 'Plan', inline: { kind: 'markdown', source: '' } }), 'Plan.md');
});
