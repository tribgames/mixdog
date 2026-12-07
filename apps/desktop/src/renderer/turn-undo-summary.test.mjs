import assert from 'node:assert/strict';
import test from 'node:test';
import { decodeTurnChangesReply, turnUndoSummary, turnUndoToastText } from './turn-changes-model.ts';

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

test('every summary state reads as what the undo or reapply did', async (t) => {
  const result = (status, outcomes, scopes = []) =>
    reply({ undoResult: { status, outcomes, notCoveredScopes: scopes } });
  await t.test('complete: only the action’s own line, never the scopes undo does not cover', () => {
    const summary = turnUndoSummary(
      result('complete', [{ path: 'a.ts', status: 'restored_in_place' }], ['nested_repositories_and_submodules']),
      false,
      'Changes undone'
    );
    assert.deepEqual(summary, {
      tone: 'done',
      text: 'Changes undone',
      leftAlone: [],
      snapshotFailed: '',
      notCovered: '',
    });
  });
  await t.test('partial: how many files were left alone, and each one’s reason', () => {
    const summary = turnUndoSummary(
      result(
        'partial',
        [
          { path: 'a.ts', status: 'restored_in_place' },
          { path: 'b.ts', status: 'left_untouched_changed_after_turn' },
          { path: 'c.ts', status: 'left_untouched_conflict' },
          { path: 'd.bin', status: 'left_untouched_over_budget' },
          { path: 'e.log', status: 'not_captured' },
          { path: 'f.ts', status: 'already_in_target_state' },
        ],
        ['ignored_files', 'background_changes_after_seal']
      ),
      false,
      'Changes undone'
    );
    assert.equal(summary.tone, 'warn');
    assert.equal(summary.text, 'Partly undone · 4 files left alone');
    assert.deepEqual(summary.leftAlone, [
      { path: 'b.ts', reason: 'changed after this turn' },
      { path: 'c.ts', reason: 'conflicts with a later change' },
      { path: 'd.bin', reason: 'too large to keep for undo' },
      { path: 'e.log', reason: 'not captured' },
    ]);
    assert.equal(summary.notCovered, 'Not covered by undo: ignored files, changes after the turn ended');
  });
  await t.test('partial reapply of one file left alone', () => {
    const summary = turnUndoSummary(
      result('partial', [
        { path: 'a.ts', status: 'restored_in_place' },
        { path: 'b.ts', status: 'left_untouched_changed_after_turn' },
      ]),
      true,
      'Changes reapplied'
    );
    assert.equal(summary.text, 'Partly reapplied · 1 file left alone');
    assert.deepEqual(summary.leftAlone, [{ path: 'b.ts', reason: 'changed after the undo' }]);
  });
  await t.test('unchanged with files left alone', () => {
    const summary = turnUndoSummary(
      result('unchanged', [
        { path: 'b.ts', status: 'left_untouched_conflict' },
        { path: 'c.ts', status: 'not_captured' },
      ]),
      false,
      'Changes undone'
    );
    assert.equal(summary.tone, 'warn');
    assert.equal(summary.text, 'Nothing undone · 2 files left alone');
    assert.equal(summary.notCovered, '', 'no scope named, no scope line');
  });
  await t.test('unchanged because every file already matched', () => {
    const undo = turnUndoSummary(
      result('unchanged', [{ path: 'a.ts', status: 'already_in_target_state' }], ['non_git_folders']),
      false,
      'Changes undone'
    );
    assert.deepEqual(
      [undo.tone, undo.text, undo.notCovered],
      ['done', 'Nothing undone · the files were already undone', 'Not covered by undo: non-Git folders']
    );
    const reapply = turnUndoSummary(
      result('unchanged', [{ path: 'a.ts', status: 'already_in_target_state' }]),
      true,
      'Changes reapplied'
    );
    assert.equal(reapply.text, 'Nothing reapplied · the files already had these changes');
  });
  await t.test('unchanged with no outcome at all takes the scopes the reply names', () => {
    const summary = turnUndoSummary(
      reply({
        notCoveredScopes: ['git_directory'],
        undoResult: { status: 'unchanged', outcomes: [], notCoveredScopes: [] },
      }),
      false,
      'Changes undone'
    );
    assert.deepEqual(
      [summary.tone, summary.text, summary.notCovered],
      ['warn', 'Nothing undone', 'Not covered by undo: the .git folder']
    );
  });
  await t.test('a reply without an undo result reads as complete, as before', () => {
    const summary = turnUndoSummary(reply({ notCoveredScopes: ['non_git_folders'] }), false, 'Reverted a.ts');
    assert.deepEqual(summary, {
      tone: 'done',
      text: 'Reverted a.ts',
      leftAlone: [],
      snapshotFailed: '',
      notCovered: '',
    });
  });
});

test('a file left alone reads with the specific reason the core gave', () => {
  const summary = turnUndoSummary(
    reply({
      undoResult: {
        status: 'partial',
        outcomes: [
          { path: 'a.ts', status: 'restored_in_place' },
          {
            path: 'big.bin',
            status: 'not_captured',
            excludedReason: 'over_size_limit',
            detail: 'exceeded 2 MiB raw file limit',
          },
          { path: 'odd.txt', status: 'not_captured', excludedReason: 'some_future_reason' },
          {
            path: 'Case.ts',
            status: 'left_untouched_conflict',
            detail: 'Windows case-insensitive alias conflict: expected Case.ts, found case.ts',
          },
        ],
        notCoveredScopes: [],
      },
    }),
    false,
    'Changes undone'
  );
  assert.deepEqual(summary.leftAlone, [
    { path: 'big.bin', reason: 'over the 2 MiB file limit' },
    { path: 'odd.txt', reason: 'not captured' },
    {
      path: 'Case.ts',
      reason: 'conflicts with a later change',
      detail: 'Windows case-insensitive alias conflict: expected Case.ts, found case.ts',
    },
  ]);
});

test('a failed snapshot of the turn reads as the turn’s, with its cause, not as a file left alone', async (t) => {
  const snapshotAt = (path, status = 'unchanged', extra = []) =>
    reply({
      root: 'C:/Project/app',
      undoResult: {
        status,
        outcomes: [
          ...extra,
          { path, status: 'not_captured', excludedReason: 'capture_interrupted', detail: 'capture was interrupted' },
        ],
        notCoveredScopes: [],
      },
    });
  await t.test('undo, the root spelled as the core spells it', () => {
    const summary = turnUndoSummary(snapshotAt('C:\\Project\\app'), false, 'Changes undone');
    assert.deepEqual(
      [summary.tone, summary.text, summary.leftAlone, summary.snapshotFailed],
      ['warn', 'Nothing undone · this turn’s snapshot failed: interrupted', [], '']
    );
  });
  await t.test('reapply after tool edits were restored', () => {
    const summary = turnUndoSummary(
      snapshotAt('C:/Project/app', 'partial', [{ path: 'a.ts', status: 'restored_in_place' }]),
      true,
      'Changes reapplied'
    );
    assert.equal(summary.text, 'Partly reapplied · this turn’s snapshot failed: interrupted');
  });
  await t.test('beside files left alone, it stands in the detail', () => {
    const summary = turnUndoSummary(
      snapshotAt('C:/Project/app', 'partial', [{ path: 'b.ts', status: 'left_untouched_conflict' }]),
      false,
      'Changes undone'
    );
    assert.equal(summary.text, 'Partly undone · 1 file left alone');
    assert.deepEqual(summary.leftAlone, [{ path: 'b.ts', reason: 'conflicts with a later change' }]);
    assert.equal(summary.snapshotFailed, 'This turn’s snapshot failed: interrupted');
  });
});

test('the toast names the first three files left alone and counts the rest', async (t) => {
  const summary = (count) => ({
    tone: 'warn',
    text: 'Partly undone',
    leftAlone: Array.from({ length: count }, (_, index) => ({ path: `f${index}.ts`, reason: 'conflicts' })),
    snapshotFailed: '',
    notCovered: '',
  });
  await t.test('three or fewer: each one', () => {
    assert.equal(turnUndoToastText(summary(2)), 'Partly undone: f0.ts (conflicts), f1.ts (conflicts)');
  });
  await t.test('one more', () => {
    assert.equal(
      turnUndoToastText(summary(4)),
      'Partly undone: f0.ts (conflicts), f1.ts (conflicts), f2.ts (conflicts), 1 more file'
    );
  });
  await t.test('many more', () => {
    assert.equal(
      turnUndoToastText(summary(40)),
      'Partly undone: f0.ts (conflicts), f1.ts (conflicts), f2.ts (conflicts), 37 more files'
    );
  });
  await t.test('none left alone: the headline alone', () => {
    assert.equal(turnUndoToastText(summary(0)), 'Partly undone');
  });
});
