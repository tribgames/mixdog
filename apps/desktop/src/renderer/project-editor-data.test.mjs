import assert from 'node:assert/strict';
import test from 'node:test';
import { ipcErrorEnvelope, ipcErrorFromEnvelope } from '../shared/coded-error.ts';
import {
  ProjectEditorCache,
  memoryRuntimeState,
  parseCoreMemoryEntries,
  readProjectMemories,
} from './project-editor-data.ts';

function deferred() {
  let resolve;
  let reject;
  const promise = new Promise((yes, no) => {
    resolve = yes;
    reject = no;
  });
  return { promise, resolve, reject };
}

test('structured memory rows preserve full multiline text and exclude generated history', () => {
  const summary = 'First rule.\n\nSecond rule — keep this literal.';
  const rows = parseCoreMemoryEntries(
    JSON.stringify({
      entries: [
        { id: 1, element: 'Title', summary, source: 'curated', index_revision: 'scope-v1' },
        { id: 2, summary: 'History', source: 'generated' },
      ],
      nextOffset: null,
    })
  );
  assert.equal(rows.length, 1);
  assert.equal(rows[0].summary, summary);
  assert.equal(rows[0].element, 'Title');
  assert.equal(rows[0].indexRevision, 'scope-v1');
});

test('prefetched project data is immediately available on open and reopen', async () => {
  const cache = new ProjectEditorCache();
  let reads = 0;
  const load = async () => {
    reads++;
    return 'instructions';
  };
  await cache.read('project-a', load);
  assert.equal(cache.peek('project-a'), 'instructions');
  assert.equal(await cache.read('project-a', load), 'instructions');
  assert.equal(await cache.read('project-a', load), 'instructions');
  assert.equal(reads, 1);
  assert.equal(cache.peek('project-b'), undefined);
  assert.equal(cache.peek(null), undefined);
});

test('opening during prefetch shares its request; independent fields do not wait', async () => {
  const instructions = new ProjectEditorCache();
  const memories = new ProjectEditorCache();
  const slow = deferred();
  const pending = memories.read(null, () => slow.promise);
  assert.equal(
    memories.read(null, () => assert.fail('duplicate read')),
    pending
  );
  await instructions.read(null, async () => '');
  assert.equal(instructions.peek(null), '');
  assert.equal(memories.peek(null), undefined);
  slow.resolve([]);
  assert.deepEqual(await pending, []);
});

test('refresh retains the displayed value and failed reads can be retried', async () => {
  const cache = new ProjectEditorCache();
  cache.set('a', 'old');
  const slow = deferred();
  const refresh = cache.read('a', () => slow.promise, true);
  assert.equal(cache.peek('a'), 'old');
  assert.equal(await cache.read('a', () => assert.fail('duplicate read')), 'old');
  slow.reject(new Error('offline'));
  await assert.rejects(refresh, /offline/);
  assert.equal(cache.peek('a'), 'old');
  await assert.rejects(
    cache.read('b', async () => {
      throw new Error('offline');
    }),
    /offline/
  );
  assert.equal(cache.peek('b'), undefined);
  assert.equal(await cache.read('b', async () => 'recovered'), 'recovered');
  assert.equal(await cache.read('a', async () => 'new', true), 'new');
  assert.equal(cache.peek('a'), 'new');
});

test('successful saves supersede older background reads', async () => {
  const cache = new ProjectEditorCache();
  const slow = deferred();
  const read = cache.read('a', () => slow.promise);
  cache.set('a', 'saved');
  slow.resolve('old');
  await read;
  assert.equal(cache.peek('a'), 'saved');
});

const projectScopes = [
  { path: 'folder-a', projectId: 'alpha' },
  { path: 'folder-b', projectId: 'beta' },
  { path: 'empty-folder', projectId: 'empty' },
];

test('one catalog read warms common, all projects and empty scopes without mixing scoped IDs', async () => {
  const calls = [];
  const summary = 'First rule.\n\nSecond rule — keep this literal.';
  const catalog = await readProjectMemories(
    projectScopes.map(({ path }) => path),
    async (input) => {
      calls.push(input);
      return JSON.stringify({
        entries: [
          { id: 1, summary: 'Common', project_id: null, index_revision: 'common-v1' },
          { id: 1, summary, element: 'Title', project_id: 'alpha', index_revision: 'alpha-v1' },
          { id: 1, summary: 'Beta', project_id: 'beta', index_revision: 'beta-v1' },
          { id: 1, summary: 'Unregistered', project_id: 'other', index_revision: 'other-v1' },
        ],
        projectScopes,
        nextOffset: null,
      });
    }
  );
  assert.deepEqual(calls, [
    {
      action: 'core',
      op: 'list',
      source: 'curated',
      scope_only: true,
      format: 'json',
      project_id: '*',
      project_paths: ['folder-a', 'folder-b', 'empty-folder'],
      limit: 100,
      offset: 0,
    },
  ]);
  assert.deepEqual([...catalog.keys()], [null, 'folder-a', 'folder-b', 'empty-folder']);
  assert.equal(catalog.get(null).entries[0].summary, 'Common');
  assert.equal(catalog.get('folder-a').entries[0].summary, summary);
  assert.equal(catalog.get('folder-a').entries[0].element, 'Title');
  assert.equal(catalog.get('folder-b').entries[0].indexRevision, 'beta-v1');
  assert.deepEqual(catalog.get('empty-folder'), { projectId: 'empty', entries: [] });
});

test('move readback keeps Common out of markerless projects and retains independent instructions with identical text', async () => {
  const summary = 'Use the approved template.';
  const selected = { id: 1, element: 'Selected', summary, project_id: 'alpha', index_revision: 'alpha-v1' };
  const sourceTwin = { id: 2, element: 'Source twin', summary, project_id: 'alpha', index_revision: 'alpha-v1' };
  const commonTwin = { id: 1, element: 'Common twin', summary, project_id: null, index_revision: 'common-v1' };
  const read = (entries) =>
    readProjectMemories(['folder-a', 'markerless'], async () => ({
      entries,
      projectScopes: [
        { path: 'folder-a', projectId: 'alpha' },
        { path: 'markerless', projectId: null },
      ],
      nextOffset: null,
    }));
  const before = await read([commonTwin, selected, sourceTwin]);
  assert.equal(before.has('markerless'), false);
  assert.equal(before.get('folder-a').projectId, 'alpha');
  assert.deepEqual(
    before.get('folder-a').entries.map((row) => row.element),
    ['Selected', 'Source twin']
  );

  const after = await read([
    { ...commonTwin, index_revision: 'common-v2' },
    { ...selected, id: 2, project_id: null, index_revision: 'common-v2' },
    { id: 3, element: 'Concurrent entry', summary, project_id: null, index_revision: 'common-v2' },
    { ...sourceTwin, id: 1, index_revision: 'alpha-v2' },
  ]);
  assert.deepEqual(
    after.get(null).entries.map((row) => [row.id, row.element, row.summary]),
    [
      [1, 'Common twin', summary],
      [2, 'Selected', summary],
      [3, 'Concurrent entry', summary],
    ]
  );
  assert.deepEqual(
    after.get('folder-a').entries.map((row) => [row.id, row.element, row.summary]),
    [[1, 'Source twin', summary]]
  );
  assert.equal(after.has('markerless'), false);
});

test('catalog pagination checks revisions per scope and retains every row', async () => {
  const offsets = [];
  const catalog = await readProjectMemories(['folder-a', 'folder-b'], async ({ offset }) => {
    offsets.push(offset);
    return {
      projectScopes,
      entries:
        offset === 0
          ? Array.from({ length: 100 }, (_, index) => ({
              id: index + 1,
              project_id: 'alpha',
              summary: `Rule ${index + 1}`,
              index_revision: 'alpha-v1',
            }))
          : [
              { id: 101, project_id: 'alpha', summary: 'Rule 101', index_revision: 'alpha-v1' },
              { id: 1, project_id: 'beta', summary: 'Beta rule', index_revision: 'beta-v3' },
            ],
      nextOffset: offset === 0 ? 100 : null,
    };
  });
  assert.deepEqual(offsets, [0, 100]);
  assert.equal(catalog.get('folder-a').entries.length, 101);
  assert.equal(catalog.get('folder-a').entries[100].summary, 'Rule 101');
  assert.equal(catalog.get('folder-b').entries[0].summary, 'Beta rule');
  await assert.rejects(
    readProjectMemories(['folder-a'], async ({ offset }) => ({
      projectScopes,
      entries: [{ id: offset + 1, project_id: 'alpha', summary: 'Changed', index_revision: `v${offset}` }],
      nextOffset: offset === 0 ? 1 : null,
    })),
    /Memory changed/
  );
});

/** A core refusal as the page gets it: an Error with its code, carried across the window's IPC and `contextBridge`, which keep only the message. */
const refusedOverIpc = (message, code) =>
  new Error(
    ipcErrorFromEnvelope(structuredClone(ipcErrorEnvelope(Object.assign(new Error(message), { code })))).message
  );

test("the memory runtime's refusal reads by its code across the window's IPC, not by its wording", () => {
  assert.deepEqual(
    memoryRuntimeState(
      refusedOverIpc('memory runtime is starting (phase: recovering, 95 s)', 'MEMORY_RUNTIME_RECOVERING')
    ),
    {
      kind: 'starting',
      phase: 'recovering',
    }
  );
  assert.deepEqual(memoryRuntimeState(refusedOverIpc('the opening is still running', 'MEMORY_RUNTIME_INSTALLING')), {
    kind: 'starting',
    phase: 'installing',
  });
  assert.deepEqual(
    memoryRuntimeState(refusedOverIpc('postgres runtime: pg_ctl start failed: exited', 'MEMORY_RUNTIME_FAILED')),
    {
      kind: 'failed',
      cause: 'postgres runtime: pg_ctl start failed: exited',
      retry: true,
    }
  );
  assert.deepEqual(
    memoryRuntimeState(
      refusedOverIpc('PostgreSQL cannot use the folder C:/Users/x: rename it.', 'MEMORY_RUNTIME_UNSUPPORTED_PATH')
    ),
    { kind: 'failed', cause: 'PostgreSQL cannot use the folder C:/Users/x: rename it.', retry: false }
  );
  assert.equal(
    memoryRuntimeState(new Error('memory runtime is starting (phase: installing, 135 s)')),
    undefined,
    'no code, no state'
  );
  assert.equal(memoryRuntimeState(new Error('core list failed: offline')), undefined);
});

test('an unavailable catalog never becomes a cached empty project list', async () => {
  const cache = new ProjectEditorCache();
  for (const value of [null, undefined, { entries: [] }, 'core list failed: offline']) {
    await assert.rejects(cache.read('catalog', () => readProjectMemories(['folder-a'], async () => value)));
    assert.equal(cache.peek('catalog'), undefined);
  }
});
