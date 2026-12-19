import assert from 'node:assert/strict';
import { test } from 'node:test';
import { act } from 'react';
import { placementRow, renderPlacementSidebar } from './session-sidebar-fixtures.mjs';

test('a rename in progress keeps its editor and draft while its session changes status or group', async () => {
  const renamed = [];
  const sessions = [placementRow('loose', 5), placementRow('other', 4)];
  const list = await renderPlacementSidebar(sessions, {
    async onRenameSession(id, title) {
      renamed.push([id, title]);
    },
  });
  try {
    const main = () => document.querySelector('.session-row[data-session-id="loose"] .session-row-main');
    await act(async () => {
      main().dispatchEvent(new window.KeyboardEvent('keydown', { key: 'F2', bubbles: true, cancelable: true }));
    });
    const input = () => document.querySelector('.session-row[data-session-id="loose"] .session-title-input');
    await act(async () => {
      Object.getOwnPropertyDescriptor(window.HTMLInputElement.prototype, 'value').set.call(input(), 'half typed');
      input().dispatchEvent(new window.Event('input', { bubbles: true }));
    });
    // A turn starts: the row being renamed stays put instead of moving to 작업 중.
    await list.render({ workingSessionIds: new Set(['loose']) });
    assert.deepEqual(list.sections()[0], ['Recent sessions', ['loose', 'other']]);
    // The catalog moves it into the project: the row in its folder still holds the editor and draft.
    await list.render({ sessions: [{ ...sessions[0], projectPath: 'C:/Work/Alpha' }, sessions[1]] });
    assert.ok(input()?.closest('.project-group'), 'the editor moved with its row');
    assert.equal(input().value, 'half typed');
    await act(async () => {
      input().dispatchEvent(new window.KeyboardEvent('keydown', { key: 'Enter', bubbles: true }));
    });
    assert.deepEqual(renamed, [['loose', 'half typed']]);
    // Once the rename ends, the running session takes its place in 작업 중.
    assert.deepEqual(list.sections()[0], ['Working', ['loose']]);
  } finally {
    await list.cleanup();
  }
});

test('the open session shows when it comes to rest in a folded folder, past its first rows', async () => {
  const sessions = Array.from({ length: 7 }, (_, index) =>
    placementRow(`p-${index}`, 10 - index, { projectPath: 'C:/Work/Alpha' })
  );
  const list = await renderPlacementSidebar(
    sessions,
    { selection: { kind: 'session', id: 'p-6' }, unreadSessionIds: new Set(['p-6']) },
    { 'mixdog:session-sidebar-project-open': { 'c:/work/alpha': false } }
  );
  try {
    assert.deepEqual(list.sections(), [
      ['Needs you', ['p-6']],
      ['Alpha', []],
    ]);
    // Opening it clears its unread turn: it rests in its folder, which opens far enough to show it.
    await list.render({ unreadSessionIds: new Set() });
    assert.deepEqual(list.sections().at(-1), ['Alpha', ['p-0', 'p-1', 'p-2', 'p-3', 'p-4', 'p-5', 'p-6']]);
    // Folding the folder again while it stays there sticks.
    await act(async () => document.querySelector('.project-folder-toggle').click());
    await list.render({ sessions: [...sessions] });
    assert.deepEqual(list.sections().at(-1), ['Alpha', []]);
  } finally {
    await list.cleanup();
  }
});

test('the open session stays in its list when it starts a turn, and its row shows the turn', async () => {
  const sessions = [placementRow('open', 5), placementRow('other', 4)];
  const list = await renderPlacementSidebar(sessions, { selection: { kind: 'session', id: 'open' } });
  try {
    await list.render({ workingSessionIds: new Set(['open']) });
    assert.deepEqual(list.sections(), [['Recent sessions', ['open', 'other']]]);
    assert.ok(
      document.querySelector('.session-row[data-session-id="open"] .session-row-spinner'),
      'the row shows the turn'
    );
    await list.render({ workingSessionIds: new Set() });
    assert.deepEqual(list.sections(), [['Recent sessions', ['open', 'other']]]);
    // Another session's turn still takes it to 작업 중.
    await list.render({ workingSessionIds: new Set(['other']) });
    assert.deepEqual(list.sections(), [
      ['Working', ['other']],
      ['Recent sessions', ['open']],
    ]);
  } finally {
    await list.cleanup();
  }
});

test('with 즐겨찾기 hidden a custom Recent order keeps the starred sessions it now lists', async () => {
  const list = await renderPlacementSidebar(
    [placementRow('a', 5), placementRow('star', 4, { favorite: true }), placementRow('b', 3)],
    {},
    {
      'mixdog:session-sidebar-hidden-sections': ['favorites'],
      'mixdog:session-sidebar-session-order-mode': { sessions: 'custom', favorites: 'custom' },
      'mixdog:session-sidebar-session-custom-order': { recent: ['b', 'a'] },
    }
  );
  try {
    assert.deepEqual(list.sections()[0], ['Recent sessions', ['star', 'b', 'a']]);
    const stored = JSON.parse(window.localStorage.getItem('mixdog:session-sidebar-session-custom-order'));
    assert.deepEqual(stored.recent, ['star', 'b', 'a'], 'the starred session holds its place from now on');
  } finally {
    await list.cleanup();
  }
});

test('with 즐겨찾기 hidden a favourite lists where it rests, in its folder or in Recent', async () => {
  const list = await renderPlacementSidebar(
    [
      placementRow('star-project', 3, { favorite: true, projectPath: 'C:/Work/Alpha' }),
      placementRow('star-loose', 2, { favorite: true }),
    ],
    {},
    { 'mixdog:session-sidebar-hidden-sections': ['favorites'] }
  );
  try {
    assert.deepEqual(list.sections(), [
      ['Recent sessions', ['star-loose']],
      ['Alpha', ['star-project']],
    ]);
  } finally {
    await list.cleanup();
  }
});
