import assert from 'node:assert/strict';
import test from 'node:test';
import { summarizeSessionTranscriptReview } from './turn-review-model.ts';

const patchFor = (file, added, removed) =>
  `diff --git a/${file} b/${file}\n--- a/${file}\n+++ b/${file}\n@@ -1 +1 @@\n${'-x\n'.repeat(removed)}${'+y\n'.repeat(added)}`;
const tool = (id, file, extra = {}) => ({
  kind: 'tool',
  id,
  name: 'apply_patch',
  args: { patch: patchFor(file, 2, 1) },
  result: 'ok',
  ...extra,
});

test('a name that climbs out of the session folder part-way is not kept as a file inside it', () => {
  const summary = summarizeSessionTranscriptReview(
    [tool('t1', 'assets/../../worker/report.html'), tool('t2', 'assets/../notes.txt')],
    '/work/lead'
  );
  assert.deepEqual([...summary.files.keys()].sort(), ['/work/worker/report.html', 'notes.txt']);
});

test('tool calls in another cwd resolve relative paths against their own cwd, never the lead root', () => {
  const leadRoot = 'C:/Project/app';
  const worktree = 'D:/worktrees/feat';
  const summary = summarizeSessionTranscriptReview(
    [
      { kind: 'user', id: 'u1', text: 'edit in worktree' },
      {
        kind: 'tool',
        id: 'w1',
        name: 'write',
        cwd: worktree,
        args: { file_path: 'docs/preview.html', content: '<h1>hi</h1>\n' },
        result: 'Created docs/preview.html',
      },
      {
        kind: 'tool',
        id: 'e1',
        name: 'edit',
        args: { cwd: worktree, file_path: 'src/app.ts' },
        result: 'ok',
        uiDiff: patchFor('src/app.ts', 2, 1),
      },
      {
        kind: 'tool',
        id: 'w2',
        name: 'write',
        cwd: `${leadRoot}/packages/ui`,
        args: { file_path: 'card.html', content: '<div />\n' },
        result: 'Created card.html',
      },
      {
        kind: 'tool',
        id: 'agg1',
        name: '__aggregate__',
        aggregate: true,
        categories: { 'Patch|Editing|Edited|file|files': { category: 'Patch', count: 1 } },
        count: 1,
        completedCount: 1,
        uiDiffMemberId: 'm1',
        uiDiffSummary: {
          sections: [
            {
              names: ['docs/other.html'],
              counts: { additions: 1, deletions: 0 },
              statuses: ['M'],
              files: [
                { name: 'docs/other.html', additions: 1, deletions: 0, lineStats: true, status: 'M', binary: false },
              ],
            },
          ],
        },
        toolMembers: [{ id: 'm1', kind: 'tool', name: 'edit', cwd: worktree, args: { file_path: 'docs/other.html' } }],
      },
    ],
    leadRoot
  );
  assert.deepEqual(
    [...summary.files.keys()].sort(),
    [
      'D:/worktrees/feat/docs/other.html',
      'D:/worktrees/feat/docs/preview.html',
      'D:/worktrees/feat/src/app.ts',
      'packages/ui/card.html',
    ],
    'worktree edits stay absolute outside the lead root; subfolder edits strip the lead root'
  );
});
