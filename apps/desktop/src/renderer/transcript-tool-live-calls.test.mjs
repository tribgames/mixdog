import test from 'node:test';
import assert from 'node:assert/strict';
import { projectSettledTranscriptRows } from './transcript-rows.ts';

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
