import assert from 'node:assert/strict';
import { test } from 'node:test';
import { groupForkRows } from './session-fork-groups.ts';

const row = (id, extra = {}) => ({
  id,
  title: 'Shared title',
  preview: '',
  updatedAt: 1,
  activityAt: 1,
  messageCount: 1,
  cwd: '',
  classification: 'task',
  projectPath: null,
  ...extra,
});

test('a cyclic inheritance chain does not loop', () => {
  const rows = [row('a', { inheritedFromSessionId: 'b' }), row('b', { inheritedFromSessionId: 'a' })];
  assert.equal(
    groupForkRows(rows).reduce((count, group) => count + 1 + group.forks.length, 0),
    2
  );
});
