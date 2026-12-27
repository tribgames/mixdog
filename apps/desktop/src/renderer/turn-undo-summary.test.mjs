import assert from 'node:assert/strict';
import test from 'node:test';
import { decodeTurnChangesReply } from './turn-changes-model.ts';

const reply = (extra = {}) =>
  decodeTurnChangesReply({
    status: 'ready',
    checkpointId: 'cp',
    revision: 3,
    root: 'C:/p',
    files: [{ path: 'a.ts', status: 'M', additions: 1, deletions: 0, state: 'applied', revertable: true }],
    canUndo: true,
    canReapply: false,
    ...extra,
  });

test('a row a shell command changed keeps the core’s revertable flag', () => {
  const decoded = reply({
    files: [
      { path: 'gen/out.js', status: 'A', outsideTools: true, revertable: true, state: 'applied' },
      { path: 'gen/kept.js', status: 'M', outsideTools: true, revertable: false, reason: 'not captured' },
    ],
  });
  assert.deepEqual(
    decoded.files.map((file) => [file.path, file.outsideTools, file.revertable]),
    [
      ['gen/out.js', true, true],
      ['gen/kept.js', true, false],
    ]
  );
});

test('the undo result decodes as the core sends it', () => {
  const decoded = reply({
    notCoveredScopes: ['ignored_files', 'non_git_folders', 'future_scope'],
    undoResult: {
      status: 'partial',
      outcomes: [
        { path: 'a.ts', status: 'restored_in_place', exactness: 'exact_raw' },
        {
          path: 'src\\new.ts',
          oldPath: 'src\\old.ts',
          status: 'left_untouched_changed_after_turn',
          earlierVersionAvailable: true,
          earlierBlobId: 'sha-1',
          detail: 'edited later',
        },
        { path: 'big.bin', status: 'not_captured', excludedReason: 'over_size_limit' },
        { path: 'odd.txt', status: 'some_new_status' },
      ],
      notCoveredScopes: ['ignored_files', 'ignored_files', 'git_directory'],
    },
  });
  assert.deepEqual(decoded.notCoveredScopes, ['ignored_files', 'non_git_folders']);
  assert.deepEqual(decoded.undoResult, {
    status: 'partial',
    outcomes: [
      { path: 'a.ts', status: 'restored_in_place', exactness: 'exact_raw' },
      {
        path: 'src/new.ts',
        oldPath: 'src/old.ts',
        status: 'left_untouched_changed_after_turn',
        earlierVersionAvailable: true,
        earlierBlobId: 'sha-1',
        detail: 'edited later',
      },
      { path: 'big.bin', status: 'not_captured', excludedReason: 'over_size_limit' },
    ],
    notCoveredScopes: ['ignored_files', 'git_directory'],
  });
});

test('a read with neither field decodes without them', () => {
  const decoded = reply();
  assert.equal('undoResult' in decoded, false);
  assert.equal('notCoveredScopes' in decoded, false);
});
