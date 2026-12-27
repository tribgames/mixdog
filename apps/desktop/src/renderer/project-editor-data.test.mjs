import assert from 'node:assert/strict';
import test from 'node:test';
import { ProjectEditorCache, parseCoreMemoryEntries, readProjectMemories } from './project-editor-data.ts';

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

test('an unavailable catalog never becomes a cached empty project list', async () => {
  const cache = new ProjectEditorCache();
  for (const value of [null, undefined, { entries: [] }, 'core list failed: offline']) {
    await assert.rejects(cache.read('catalog', () => readProjectMemories(['folder-a'], async () => value)));
    assert.equal(cache.peek('catalog'), undefined);
  }
});
