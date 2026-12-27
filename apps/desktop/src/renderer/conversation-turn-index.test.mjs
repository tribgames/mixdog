import assert from 'node:assert/strict';
import test from 'node:test';

import { createTurnIndexer } from './conversation-turn-index.ts';
import { noteCarried } from './list-carry.ts';

const open = (id, target, tab, at, done = true) => ({
  id,
  kind: 'tool',
  name: 'visualize',
  args: { action: 'open', input: { targets: [target] } },
  ...(done ? { result: `Prepared ${target} (html) as tab ${tab} (version 1).`, completedAt: at + 1 } : {}),
  startedAt: at,
});
const userRow = (turnKey, at) => ({
  _tag: 'UserMessage',
  key: `u${at}`,
  turnKey,
  item: { kind: 'user', id: `u${at}`, text: 'go', at },
});
const replyRow = (turnKey, text, at, turnChanges) => ({
  _tag: 'AssistantPart',
  key: `a${at}`,
  turnKey,
  item: { kind: 'assistant', id: `a${at}`, text, at },
  ...(turnChanges ? { turnChanges } : {}),
});
const toolRow = (turnKey, key, items) => ({ _tag: 'ToolActivity', key, turnKey, items });

test('incremental indexing of a completion wake whose tool row arrives before its completion row matches cold indexing', () => {
  const firstOpen = open('o1', 'site/a.html', 'v1', 2);
  const wakeOpen = open('o2', 'site/b.html', 'v2', 12);
  const wakeChanges = { checkpointId: 'cp-wake', boundary: 'd2', trailing: true, reclosed: true };
  const initialRows = [
    {
      _tag: 'UserMessage',
      key: 'u1',
      turnKey: 'attempt:1',
      item: { kind: 'user', id: 'u1', checkpointId: 'cp-wake', text: 'build it', at: 1 },
    },
    toolRow('attempt:1', 'tool1', [firstOpen]),
    {
      ...replyRow('attempt:1', 'Worker started.', 5),
      completion: { kind: 'turndone', id: 'd1', status: 'done', checkpointId: 'cp-wake' },
    },
  ];
  const wakeToolRow = toolRow('attempt:2', 'tool2', [wakeOpen]);
  const liveWakeRows = [...initialRows, wakeToolRow, { _tag: 'Thinking', key: 'thinking', turnKey: 'attempt:2' }];
  noteCarried(liveWakeRows, initialRows, initialRows.length);

  const finalRows = [
    ...initialRows,
    wakeToolRow,
    {
      ...replyRow('attempt:2', 'All done.', 15, wakeChanges),
      completion: { kind: 'turndone', id: 'd2', status: 'done', checkpointId: 'cp-wake' },
    },
  ];
  noteCarried(finalRows, liveWakeRows, initialRows.length + 1);

  const incremental = createTurnIndexer();
  incremental.turnIndexOf(initialRows);
  const midIndex = incremental.turnIndexOf(liveWakeRows);
  assert.notEqual(
    midIndex.get('attempt:1'),
    midIndex.get('attempt:2'),
    'before completion row arrives, wake is separate'
  );

  const liveFinal = incremental.turnIndexOf(finalRows);
  const coldFinal = createTurnIndexer().turnIndexOf(finalRows);

  assert.deepEqual([...liveFinal.keys()], [...coldFinal.keys()]);
  assert.equal(liveFinal.get('attempt:1'), liveFinal.get('attempt:2'), 'wake merges into checkpoint turn');
  for (const key of ['attempt:1', 'attempt:2']) {
    const incTurn = liveFinal.get(key);
    const coldTurn = coldFinal.get(key);
    assert.equal(incTurn.lastRow, coldTurn.lastRow, `${key} lastRow`);
    assert.equal(incTurn.replyText, coldTurn.replyText, `${key} replyText`);
    assert.equal(incTurn.endedAt, coldTurn.endedAt, `${key} endedAt`);
    assert.equal(incTurn.changes, coldTurn.changes, `${key} changes`);
    assert.equal(incTurn.running, coldTurn.running, `${key} running`);
    assert.deepEqual(incTurn.liveRows, coldTurn.liveRows, `${key} liveRows`);
    assert.deepEqual(incTurn.replyRows, coldTurn.replyRows, `${key} replyRows`);
    assert.deepEqual(incTurn.toolItems(), coldTurn.toolItems(), `${key} toolItems`);
  }

  const nextRows = [...finalRows, userRow('attempt:3', 20)];
  noteCarried(nextRows, finalRows, finalRows.length);
  const liveNext = incremental.turnIndexOf(nextRows);
  const coldNext = createTurnIndexer().turnIndexOf(nextRows);
  assert.equal(liveNext.get('attempt:3').replyText, coldNext.get('attempt:3').replyText);
});
