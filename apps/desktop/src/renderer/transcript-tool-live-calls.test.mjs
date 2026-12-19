import test from 'node:test';
import assert from 'node:assert/strict';
import React, { act } from 'react';

import { freezeClock, installToolActivityDom } from './test-support/tool-activity-dom.mjs';
import { projectSettledTranscriptRows } from './transcript-rows.ts';
import { flattenedToolActivityItems, ToolActivityGroup } from './TranscriptView.tsx';

/** A thread fold with one prompt, and the feed notifications of a streamed call (session actor.rs: a provisional call is
 *  `item/started` stamped `meta.ext.provisional`; its commit is the same `call:<id>` item without it). */
async function liveCallFold() {
  const { sessionReducer, desktopSessionState } = await import(
    '../../../../packages/protocol-client/src/session-state.ts'
  );
  let fold = sessionReducer.initial({
    thread: { id: 'live-calls' },
    items: [{ type: 'userMessage', id: 'u1', content: [{ type: 'text', text: 'check files' }], meta: { at: 1 } }],
    state: {},
  });
  const call = (id, name, input, ext = { provisional: true }) => ({
    type: 'toolCall',
    id: `call:${id}`,
    name,
    input,
    meta: { status: 'inProgress', at: 2, ext },
    run: { live: true, callId: id },
  });
  const tell = (method, item) => {
    fold = sessionReducer.apply(fold, { method, params: { threadId: 'live-calls', turnId: 't1', item } });
    return desktopSessionState(fold, []);
  };
  return { call, tell, state: () => desktopSessionState(fold, []) };
}

/** The calls a published state's transcript rows show, in order, each by its call id (`id*` while provisional). */
function shownCalls(state) {
  return (state.items ?? [])
    .filter((row) => row.kind === 'tool')
    .flatMap((row) => (Array.isArray(row.toolMembers) && row.toolMembers.length ? row.toolMembers : [row]))
    .map((row) => `${String(row.id).replace(/^call:/, '')}${row.provisional === true ? '*' : ''}`);
}

/** The keys of the rows a state projects to, by kind. */
function rowKeys(state) {
  return projectSettledTranscriptRows({
    sessionKey: 'live-calls',
    items: state.items,
    turnKeys: state.items.map(() => 't1'),
    failedTurns: new Set(),
  }).rows.map((row) => `${row._tag}:${row.key}`);
}

test('five parallel started calls are five tool rows before any commits, and each commit keeps its row', async () => {
  const { call, tell } = await liveCallFold();
  const ids = ['c1', 'c2', 'c3', 'c4', 'c5'];
  let started;
  for (const id of ids) started = tell('item/started', call(id, 'read', {}));
  assert.deepEqual(
    shownCalls(started),
    ids.map((id) => `${id}*`),
    'every started call shows at once, in order'
  );
  for (const id of ids) started = tell('item/started', call(id, 'read', { file_path: `src/${id}.ts` }));
  const keys = rowKeys(started);
  let committed = started;
  for (const id of ids) {
    committed = tell('item/completed', call(id, 'read', { file_path: `src/${id}.ts` }, {}));
    assert.deepEqual(rowKeys(committed), keys, `the commit of ${id} keeps every row's key`);
  }
  assert.deepEqual(shownCalls(committed), ids, 'the committed calls are the same rows, once each');
});

test("a preview that grows one call's row leaves its siblings' rows the objects they were", async () => {
  const { call, tell } = await liveCallFold();
  const ids = ['c1', 'c2', 'c3', 'c4', 'c5'];
  let state;
  for (const id of ids) state = tell('item/started', call(id, 'read', { file_path: `src/${id}.ts` }));
  // What a group hands each `ToolActivityItem`: its items flattened (ToolActivityGroup `calls`).
  const rowsGiven = (published) => flattenedToolActivityItems(published.items.filter((row) => row.kind === 'tool'));
  const before = rowsGiven(state);
  const after = rowsGiven(tell('item/started', call('c5', 'read', { file_path: 'src/c5-renamed.ts' })));
  assert.deepEqual(after.at(-1).args, { file_path: 'src/c5-renamed.ts' });
  assert.ok(
    after.slice(0, 4).every((row, at) => row === before[at]),
    'the four calls whose rows did not change are given the same item, so their rows are not drawn again'
  );
});

test('a withdrawn started call takes its row out and leaves the others', async () => {
  const { call, tell } = await liveCallFold();
  tell('item/started', call('r1', 'read', { file_path: 'src/a.ts' }));
  const both = tell('item/started', call('s1', 'shell', { command: 'npm test' }));
  assert.deepEqual(shownCalls(both), ['r1*', 's1*']);
  const withdrawn = tell('item/completed', call('s1', 'shell', { command: 'npm test' }, { withdrawn: true }));
  assert.deepEqual(shownCalls(withdrawn), ['r1*']);
  const none = tell('item/completed', call('r1', 'read', { file_path: 'src/a.ts' }, { withdrawn: true }));
  assert.deepEqual(shownCalls(none), []);
});

test('a started call the transcript keeps out takes no row: control tools, skills, task waits and bridged hidden tools', async () => {
  const { call, tell } = await liveCallFold();
  tell('item/started', call('g', 'todo', { phases: [] }));
  tell('item/started', call('k', 'skill', { name: 'pdf' }));
  tell('item/started', call('w', 'task', { action: 'wait', task_id: 't-1' }));
  tell('item/started', call('b', 'call_tool', { name: 'load_tool', arguments: { names: 'x' } }));
  const hidden = tell('item/started', call('l', 'load_tool', { names: 'browser' }));
  assert.deepEqual(shownCalls(hidden), []);
  const shown = tell('item/started', call('t', 'task', { action: 'status', task_id: 't-1' }));
  assert.deepEqual(shownCalls(shown), ['t*']);
});

test('the live heading counts arrivals while each row tracks its own input, start and completion', async (t) => {
  const { call, tell } = await liveCallFold();
  const dom = installToolActivityDom('Mozilla/5.0 Electron/41.0.0');
  const now = freezeClock(t);
  const read = call('r', 'read', { file_path: 'src/plan.ts' });
  const second = call('r2', 'read', { file_path: 'src/view.ts' });
  const edit = call('p', 'apply_patch', {}, { provisional: true, inputStreaming: true });
  read.run.startedAt = now - 40_000;
  edit.run.startedAt = now - 12_000;
  const show = async (item) => {
    const items = tell('item/started', item).items.filter((row) => row.kind === 'tool');
    await act(async () => dom.root.render(React.createElement(ToolActivityGroup, { items })));
    return document.querySelector('.tool-activity-title').textContent;
  };
  const finish = (item) => ({
    ...item,
    meta: { ...item.meta, status: 'completed' },
    run: { ...item.run, result: 'ok', completedAt: now },
  });
  try {
    assert.equal(await show(read), 'Read file');
    const header = document.querySelector('.tool-activity-header');
    await act(async () => header.click());
    assert.match(document.querySelector('.tool-activity-item-title').textContent, /plan\.ts/);
    assert.equal(await show(second), 'Read 2 files');
    assert.equal(await show(finish(second)), 'Read 2 files');
    assert.equal(await show(edit), 'Read 2 files, Edit 1 file');
    const patch = document.querySelector('.tool-activity-item:last-child');
    assert.equal(patch.querySelector('.tool-activity-item-title b').textContent, 'Preparing edits');
    assert.equal(patch.querySelector('.tool-working-elapsed').textContent, '12s');
    assert.equal(header.querySelector('.tool-working-elapsed').textContent, '40s');
    const ready = { ...edit, meta: { ...edit.meta, ext: { provisional: true, inputReadyAt: now } } };
    assert.equal(await show(ready), 'Read 2 files, Edit 1 file');
    assert.equal(patch.querySelector('.tool-activity-item-title b').textContent, 'Editing');
    assert.equal(patch.querySelector('.tool-working-elapsed'), null);
    assert.equal(header.querySelector('.tool-working-elapsed').textContent, '40s');
    assert.equal(await show(finish(ready)), 'Read 2 files, Edit 1 file');
    assert.equal(await show(finish(read)), 'Read 2 files, Edit 1 file');
    assert.equal(header.querySelector('.tool-working-elapsed'), null);
    assert.equal(
      await show(call('g', 'grep', { pattern: 'private search literal' }, {})),
      'Read 2 files, Edit 1 file, Search code'
    );
    assert.equal(document.querySelector('.tool-activity-header'), header);
  } finally {
    await act(async () => dom.root.unmount());
    dom.close();
  }
});

test('a started call grows its row with each preview, unannounced until its commit, which carries the completed arguments', async (t) => {
  const { call, tell } = await liveCallFold();
  tell('item/started', call('e1', 'edit', {}));
  // What the session sends once a frame while the model streams the arguments (mixdog-agent tool_args_preview.rs): the
  // call's subject read so far, never a body.
  tell('item/started', call('e1', 'edit', { file_path: 'docs/pl' }));
  const grown = tell('item/started', call('e1', 'edit', { file_path: 'docs/plan.md' }));
  const groupItems = (state) => state.items.filter((row) => row.kind === 'tool');
  const argsOf = (state) => groupItems(state).flatMap((row) => (row.toolMembers ?? [row]).map((member) => member.args));
  assert.deepEqual(argsOf(grown), [{ file_path: 'docs/plan.md' }], 'the row takes the latest preview');
  const dom = installToolActivityDom('Mozilla/5.0 Electron/41.0.0');
  freezeClock(t);
  const completed = { file_path: 'docs/plan.md', old_string: 'a', new_string: 'b' };
  try {
    const show = (state) =>
      act(async () =>
        dom.root.render(React.createElement(ToolActivityGroup, { disclosureScope: 'grow', items: groupItems(state) }))
      );
    await show(grown);
    const group = document.querySelector('.tool-activity');
    assert.equal(group.getAttribute('aria-live'), 'off', 'a provisional row is not announced as it grows');
    await show(tell('item/completed', call('e1', 'edit', completed, {})));
    assert.equal(document.querySelector('.tool-activity'), group, 'the commit keeps the same row element');
    assert.equal(group.getAttribute('aria-live'), null, 'the committed row reads as any other');
  } finally {
    await act(async () => dom.root.unmount());
    dom.close();
  }
});
