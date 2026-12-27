import assert from 'node:assert/strict';
import test from 'node:test';
import { inheritSessionInPlace } from './app-session-inheritance.ts';
import { openTabInPaneLeaf, paneLeaves } from './pane-layout.ts';

const route = { provider: 'test', model: 'new-model' };
const session = (id) => ({ kind: 'session', id });
const leaf = (id, ids, active = ids[0]) => ({
  type: 'leaf',
  id,
  tabs: ids.map(session),
  activeKey: `session:${active}`,
});
const deferred = () => {
  let resolve;
  let reject;
  const promise = new Promise((yes, no) => {
    resolve = yes;
    reject = no;
  });
  return { promise, resolve, reject };
};

function fixture() {
  const original = {
    sessionId: 'source',
    desktopSessionTitle: 'Original',
    items: [
      { kind: 'user', text: 'Question' },
      { kind: 'assistant', text: 'Answer' },
    ],
  };
  const inherited = {
    ...original,
    sessionId: 'heir',
    desktopSessionTitle: 'Inherited',
    model: route.model,
  };
  const state = {
    layout: {
      type: 'split',
      direction: 'row',
      ratio: 0.37,
      first: leaf('left', ['before', 'source', 'after'], 'source'),
      second: leaf('right', ['other']),
    },
    focused: 'left',
    active: 'source',
    title: 'Original',
    commits: [],
    lanes: new Map([['source', original]]),
  };
  const target = {
    inherit: async (id, selectedRoute) => {
      assert.equal(id, 'source');
      assert.equal(selectedRoute, route);
      return { sessionId: 'heir', snapshot: inherited };
    },
    leaves: () => paneLeaves(state.layout),
    focusedLeafId: () => state.focused,
    sourceTitle: () => state.title,
    refreshSessions: async () => [],
    readSession: async () => false,
    snapshot: (id) => state.lanes.get(id) ?? null,
    prepare: (id, snapshot) => state.lanes.set(id, snapshot),
    replace: (leafId, selection, title, sourceKey, focused) => {
      // The full incoming conversation must exist at the first visible commit.
      assert.deepEqual(state.lanes.get(selection.id), inherited);
      state.layout = openTabInPaneLeaf(state.layout, leafId, selection, sourceKey);
      state.title = title;
      if (focused) state.active = selection.id;
      state.commits.push({ leafId, focused });
    },
  };
  return { state, target, original, inherited };
}

test('inheritance replaces title and full content in the same strip slot only when prepared', async () => {
  const { state, target, original, inherited } = fixture();
  const creation = deferred();
  const catalog = deferred();
  target.inherit = () => creation.promise;
  target.refreshSessions = () => catalog.promise;
  const initialLayout = state.layout;
  const work = inheritSessionInPlace('source', route, target);
  assert.equal(state.layout, initialLayout);
  creation.resolve({ sessionId: 'heir', snapshot: inherited });
  await Promise.resolve();
  assert.equal(state.layout, initialLayout);
  assert.equal(state.title, 'Original');
  assert.equal(state.commits.length, 0);
  catalog.resolve([]);
  await work;
  assert.deepEqual(
    state.layout.first.tabs.map((tab) => tab.id),
    ['before', 'heir', 'after']
  );
  assert.equal(state.layout.first.activeKey, 'session:heir');
  assert.equal(state.layout.second, initialLayout.second);
  assert.equal(state.layout.ratio, 0.37);
  assert.equal(state.active, 'heir');
  assert.equal(state.title, 'Inherited');
  assert.equal(state.commits.length, 1);
  assert.equal(state.lanes.get('source'), original);
});

test('failed creation or unusable results leave the original title, content and tab untouched', async () => {
  for (const result of [
    new Error('creation failed'),
    { sessionId: '', snapshot: null },
    { sessionId: 'source', snapshot: null },
    { sessionId: 'heir', snapshot: { sessionId: 'wrong', items: [] } },
    { sessionId: 'heir', snapshot: null },
  ]) {
    const { state, target, original } = fixture();
    const layout = state.layout;
    target.inherit = async () => {
      if (result instanceof Error) throw result;
      return result;
    };
    await assert.rejects(inheritSessionInPlace('source', route, target));
    assert.equal(state.layout, layout);
    assert.equal(state.title, 'Original');
    assert.equal(state.lanes.get('source'), original);
    assert.equal(state.commits.length, 0);
  }
});
