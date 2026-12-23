import assert from 'node:assert/strict';
import test from 'node:test';

import { callRowsOf, mergeToolRows, rowOf } from '../../../../packages/protocol-client/src/rows.ts';
import { flattenedToolActivityItems, toolCallOutcome } from './transcript-tool-core.ts';
import { desktopToolActivityItemPresentation } from './transcript-tool-model.ts';

// A stored tool call as the core sends it: the run states its result, when a record stores one.
const stored = (status, run = {}) => ({
  type: 'toolCall',
  id: 'a1',
  name: 'shell',
  input: { command: 'ls' },
  run: { callId: 'c1', count: 1, completedCount: 1, ...run },
  meta: { status, at: 1000 },
});

test('a stored call that ended with its turn and has no result is stopped, never done', () => {
  assert.deepEqual(toolCallOutcome(rowOf(stored('interrupted'))), { state: 'stopped', tone: 'warning' });
});

test('an aggregate card with a stopped member is stopped, and its members read as they ended', () => {
  const member = (id, status, run) => ({ ...stored(status, run), id, name: 'read', input: { path: id } });
  const [card] = mergeToolRows([rowOf(member('a', 'completed', { result: 'one' })), rowOf(member('b', 'interrupted'))]);
  assert.equal(card.name, '__aggregate__');
  assert.deepEqual(toolCallOutcome(card), { state: 'stopped', tone: 'warning' });
  assert.deepEqual(
    flattenedToolActivityItems([card]).map((item) => toolCallOutcome(item).state),
    ['done', 'stopped']
  );
});

test('a stored call with a result is done, an empty one too; a call still open is running', () => {
  assert.deepEqual(toolCallOutcome(rowOf(stored('completed', { result: 'a.txt' }))), {
    state: 'done',
    tone: 'neutral',
  });
  assert.deepEqual(toolCallOutcome(rowOf(stored('completed', { result: '' }))), { state: 'done', tone: 'neutral' });
  assert.deepEqual(toolCallOutcome(rowOf({ ...stored(undefined, { completedCount: 0 }), meta: { at: 1000 } })), {
    state: 'running',
    tone: 'neutral',
  });
});

for (const [state, status, run] of [
  ['finished', 'completed', { result: 'b.txt' }],
  ['failed', 'failed', { result: 'Error: gone', isError: true }],
  ['running', undefined, { completedCount: 0 }],
])
  test(`a card made again from the calls it showed and a last call ${state} since is the card the whole list makes`, () => {
    const row = (id, ...call) => rowOf({ ...stored(...call), id, input: { command: `ls ${id}` } });
    const exited = 'exit code: 2\nno such folder';
    const done = [
      ['a', 'completed', { result: 'a.txt' }],
      ['b', 'completed', { result: exited, rawResult: exited }],
      ['c', 'failed', { result: 'Error: denied', isError: true }],
    ];
    const last = row('d', status, run);
    const whole = mergeToolRows([...done.map((call) => row(...call)), last]);
    const live = done.map(([id, how, said]) => row(id, how, { ...said, live: true }));
    for (const shown of [
      mergeToolRows([...done.map((call) => row(...call)), row('d', 'completed', { result: 'was' })])[0],
      mergeToolRows([...live, row('d', undefined, { live: true, completedCount: 0 })])[0],
    ]) {
      assert.equal(shown.toolMembers.length, 4);
      for (const kept of [3, 2]) {
        const under = mergeToolRows([...done.slice(kept).map((call) => row(...call)), last]);
        const again = mergeToolRows([...callRowsOf(shown).slice(0, kept), ...under.flatMap(callRowsOf)]);
        assert.deepEqual(again.map(toolCallOutcome), whole.map(toolCallOutcome));
        // A live card names no time of its record.
        const timeless = (cards) => cards.map(({ at, ...card }) => card);
        assert.deepEqual(timeless(again), timeless(whole));
      }
    }
  });
const missing = 'No result was saved before the restart. Changes may already have taken effect.';
for (const [name, input] of [
  ['shell', { command: 'echo once >> a.txt' }],
  ['read', { path: 'a.txt' }],
  ['write', { path: 'a.txt', content: 'once' }],
  ['edit', { path: 'a.txt', old_string: 'old', new_string: 'new' }],
  ['task', { action: 'cancel', task_id: 'job' }],
  ['task', { action: 'read', task_id: 'job' }],
]) {
  test(`a recovered ${name}${input.action ? ` ${input.action}` : ''} keeps its unknown outcome through the client projection`, () => {
    const card = rowOf({
      ...stored('failed', { result: `[status: outcome-unknown]\n${missing}`, isError: true }),
      name,
      input,
    });
    assert.deepEqual(toolCallOutcome(card), { state: 'unknown', tone: 'warning' });
    const shown = desktopToolActivityItemPresentation(card);
    assert.equal(shown.resultLabel, 'Interrupted');
    assert.equal(shown.outputText, missing);
    assert.equal(shown.tone, 'warning');
  });
}

test('outcome-unknown classification reads the status envelope, not the English sentence, and older cancellations stay stopped', () => {
  const customBody = rowOf(stored('failed', { result: '[status: outcome-unknown]\nCustom note.', isError: true }));
  assert.deepEqual(toolCallOutcome(customBody), { state: 'unknown', tone: 'warning' });
  const shown = desktopToolActivityItemPresentation(customBody);
  assert.equal(shown.resultLabel, 'Interrupted');
  assert.equal(shown.outputText, 'Custom note.');

  const proseOnly = rowOf(stored('failed', { result: missing, isError: true }));
  assert.deepEqual(toolCallOutcome(proseOnly), { state: 'failed', tone: 'error' });

  for (const legacy of ['Cancelled', 'Interrupted by process restart']) {
    const older = rowOf(stored('failed', { result: legacy, isError: true }));
    assert.deepEqual(toolCallOutcome(older), { state: 'stopped', tone: 'warning' });
  }
});

test('a cancel action and a reported job status keep their own outcomes', () => {
  const task = (action, result) =>
    rowOf({
      ...stored('completed', { result }),
      name: 'task',
      input: { action, task_id: 'job' },
    });
  assert.deepEqual(toolCallOutcome(task('cancel', 'cancelled')), { state: 'done', tone: 'neutral' });
  assert.deepEqual(toolCallOutcome(task('read', 'status: cancelled\ntask_id: job')), {
    state: 'done',
    tone: 'warning',
  });
  for (const action of ['cancel', 'read']) {
    assert.deepEqual(toolCallOutcome(task(action, '[status: cancel-unconfirmed]\nThe task is still stopping.')), {
      state: 'done',
      tone: 'warning',
    });
  }
});
