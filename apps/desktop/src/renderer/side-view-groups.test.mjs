import assert from 'node:assert/strict';
import test from 'node:test';
import { DEFAULT_WORKBENCH_SIDE_VIEW_LAYOUT } from './side-view-groups.ts';
import { normalizeWorkbenchSideViewLayout } from './workbench-side-view-model.ts';

const FIRST = DEFAULT_WORKBENCH_SIDE_VIEW_LAYOUT;

test('a layout stored by 1.5.9 loads as it was, and a broken one keeps every view once', () => {
  const stored = { left: [['agents'], ['sessions', 'projects']], right: [['terminal'], ['browser']] };
  const loaded = normalizeWorkbenchSideViewLayout(stored);
  const named = loaded.left.filter((group) => stored.left.flat().includes(group[0]));
  assert.deepEqual(named, stored.left);
  assert.equal('panel' in loaded, false);
  assert.deepEqual([...loaded.left.flat()].sort(), [...FIRST.left.flat()].sort());

  const broken = normalizeWorkbenchSideViewLayout({
    left: [['usage'], ['sessions', 'terminal', 'usage', 'agents', 'skills']],
    panel: ['browser', 'agents', 'terminal', 'search', 'files', 'terminal'],
  });
  assert.deepEqual(broken.left[0], ['sessions', 'usage', 'agents']);
  assert.deepEqual(broken.panel, ['terminal', 'search']);
  const everywhere = [...broken.left.flat(), ...broken.panel];
  assert.equal(new Set(everywhere).size, everywhere.length);
});
