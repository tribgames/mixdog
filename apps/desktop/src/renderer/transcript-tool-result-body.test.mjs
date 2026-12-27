import test from 'node:test';
import assert from 'node:assert/strict';

import { desktopToolActivityItemPresentation } from './transcript-tool-model.ts';

test('desktop activity shows an edit in a batch its own file patch and counts', () => {
  // An edit landing in a batch can carry the whole batch's patch: its body
  // shows its own file, matched by relative or absolute path.
  const batchPatch = [
    'diff --git a/C:/tmp/out/outside-note.txt b/C:/tmp/out/outside-note.txt',
    'new file mode 100644',
    '--- /dev/null',
    '+++ b/C:/tmp/out/outside-note.txt',
    '@@ -0,0 +1,1 @@',
    '+Single line of text',
    'diff --git a/note.txt b/note.txt',
    'new file mode 100644',
    '--- /dev/null',
    '+++ b/note.txt',
    '@@ -0,0 +1,1 @@',
    '+First line',
  ].join('\n');
  const edit = (filePath) =>
    desktopToolActivityItemPresentation({
      kind: 'tool',
      id: `edit-${filePath}`,
      name: 'edit',
      args: { file_path: filePath, old_string: '', new_string: 'x' },
      uiDiff: batchPatch,
      result: 'Created',
      completedAt: 1,
    });
  const outside = edit('C:\\tmp\\out\\outside-note.txt').diffPatch;
  assert.equal(outside.includes('outside-note.txt'), true);
  assert.equal(outside.includes('b/note.txt'), false);
  const note = edit('note.txt').diffPatch;
  assert.equal(note.startsWith('diff --git a/note.txt b/note.txt'), true);
  assert.equal(note.includes('outside-note.txt'), false);
  // No section for the target: the patch stays whole.
  assert.equal(edit('other.txt').diffPatch, batchPatch);
  // A change counts the lines its own diff adds and removes.
  assert.deepEqual(edit('note.txt').diffCounts, { additions: 1, deletions: 0 });
});

test('an edit in several places without a diff shows every old and new text', () => {
  const shown = desktopToolActivityItemPresentation({
    kind: 'tool',
    id: 'edits',
    name: 'edit',
    args: {
      file_path: 'a.ts',
      edits: [
        { old_string: 'one', new_string: '1' },
        { old_string: 'two', new_string: '2' },
      ],
    },
    result: 'Error: edits[1]: edit failed',
    isError: true,
    completedAt: 1,
  });
  assert.equal(shown.beforeText, 'one\ntwo');
  assert.equal(shown.afterText, '1\n2');
});
