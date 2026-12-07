import assert from 'node:assert/strict';
import test from 'node:test';

import {
  closePaneKeepingTabsState,
  initialPaneWorkspaceState,
  openInFocusedState,
  singleTabReplaceKey,
} from './pane-workspace-state.ts';
import { paneLeaves, paneTabAcrossVisualBoundary, openTabInPaneLeaf } from './pane-layout.ts';
import { navigationKey } from './text-format.ts';
import { parsePaneLayout } from './pane-layout-parse.ts';

const twoPaneStored = {
  layout: {
    type: 'split',
    direction: 'row',
    ratio: 0.5,
    first: {
      type: 'leaf',
      id: 'left',
      tabs: [
        { kind: 'session', id: 'session-a' },
        { kind: 'terminal', id: 'term-1' },
      ],
      activeKey: 'session:session-a',
    },
    second: {
      type: 'leaf',
      id: 'right',
      tabs: [
        { kind: 'file', project: 'p', rel: 'a.ts' },
        { kind: 'session', id: 'session-b' },
      ],
      activeKey: 'session:session-b',
    },
  },
  focusedLeafId: 'right',
};

test('session validation keeps the persisted pane geometry on first paint', () => {
  const stored = {
    layout: {
      type: 'split',
      direction: 'row',
      ratio: 0.37,
      first: {
        type: 'leaf',
        id: 'left',
        tabs: [{ kind: 'session', id: 'session-a' }],
        activeKey: 'session:session-a',
      },
      second: {
        type: 'leaf',
        id: 'right',
        tabs: [{ kind: 'session', id: 'session-b' }],
        activeKey: 'session:session-b',
      },
    },
    focusedLeafId: 'right',
  };
  assert.strictEqual(initialPaneWorkspaceState(stored, null), stored);
});

test('legacy Browser tabs are dropped without discarding the surrounding layout', () => {
  assert.deepEqual(
    parsePaneLayout({
      type: 'leaf',
      id: 'main',
      tabs: [
        { kind: 'browser', id: 'browser_tab_legacy' },
        { kind: 'session', id: 'session-a' },
      ],
      activeKey: 'browser:browser_tab_legacy',
    }),
    {
      type: 'leaf',
      id: 'main',
      tabs: [{ kind: 'session', id: 'session-a' }],
      activeKey: 'session:session-a',
    }
  );
});

test('forward pane traversal enters at the first tab instead of the last active tab', () => {
  const target = paneTabAcrossVisualBoundary(twoPaneStored.layout, 'left', 1);
  assert.equal(target?.leafId, 'right');
  assert.deepEqual(target?.selection, { kind: 'file', project: 'p', rel: 'a.ts' });
});

test('backward pane traversal enters at the last tab instead of the last active tab', () => {
  const target = paneTabAcrossVisualBoundary(
    {
      ...twoPaneStored.layout,
      first: {
        ...twoPaneStored.layout.first,
        activeKey: 'session:session-a',
        tabs: [
          { kind: 'session', id: 'session-a' },
          { kind: 'session', id: 'session-c' },
        ],
      },
    },
    'right',
    -1
  );
  assert.equal(target?.leafId, 'left');
  assert.deepEqual(target?.selection, { kind: 'session', id: 'session-c' });
});

test('a sole NEW TASK is replaced in place by the first real tab', () => {
  const root = {
    type: 'leaf',
    id: 'main',
    tabs: [{ kind: 'new' }],
    activeKey: 'new:default',
  };
  const next = openTabInPaneLeaf(root, 'main', { kind: 'session', id: 'session-a' });
  assert.equal(next.tabs.length, 1);
  assert.deepEqual(next.tabs[0], { kind: 'session', id: 'session-a' });
  assert.equal(next.activeKey, 'session:session-a');
});

test('a sole NEW TASK keeps a second draft instead of replacing it', () => {
  const root = {
    type: 'leaf',
    id: 'main',
    tabs: [{ kind: 'new', draftId: 'draft-a' }],
    activeKey: 'new:draft-a',
  };
  const next = openTabInPaneLeaf(root, 'main', { kind: 'new', draftId: 'draft-b' });
  assert.equal(next.tabs.length, 2);
  assert.equal(next.activeKey, 'new:draft-b');
});

test('a NEW TASK beside other tabs is kept when a real tab opens', () => {
  const root = {
    type: 'leaf',
    id: 'main',
    tabs: [
      { kind: 'new', draftId: 'draft-a' },
      { kind: 'session', id: 'session-a' },
    ],
    activeKey: 'session:session-a',
  };
  const next = openTabInPaneLeaf(root, 'main', { kind: 'session', id: 'session-b' });
  assert.equal(next.tabs.length, 3);
  assert.equal(next.activeKey, 'session:session-b');
});

const fileA = { kind: 'file', project: 'p', rel: 'a.ts' };
const noDraftText = () => false;

/** Single-tab mode's open, as activateSelection runs it. */
function openSingle(prev, selection, draftHasContent = noDraftText) {
  const replaceKey = singleTabReplaceKey(paneLeaves(prev.layout), prev.focusedLeafId, selection, draftHasContent);
  assert.notEqual(replaceKey, '', 'single-tab mode names a tab to replace');
  return openInFocusedState(prev, selection, replaceKey, { front: true });
}

test('single tab: an opened session takes the place of the pane’s session; the tabs behind it stay', () => {
  const prev = {
    layout: {
      type: 'leaf',
      id: 'main',
      tabs: [{ kind: 'session', id: 'session-a' }, fileA, { kind: 'session', id: 'session-b' }],
      activeKey: 'session:session-b',
    },
    focusedLeafId: 'main',
  };
  const next = openSingle(prev, { kind: 'session', id: 'session-c' });
  assert.deepEqual(next.layout.tabs, [
    { kind: 'session', id: 'session-a' },
    fileA,
    { kind: 'session', id: 'session-c' },
  ]);
  assert.equal(next.layout.activeKey, 'session:session-c');
  assert.equal(next.focusedLeafId, 'main');
});

test('single tab: an untouched draft is replaced, a typed one stays behind the opened session', () => {
  const draft = { kind: 'new', draftId: 'draft-a' };
  const prev = {
    layout: { type: 'leaf', id: 'main', tabs: [draft], activeKey: navigationKey(draft) },
    focusedLeafId: 'main',
  };
  const session = { kind: 'session', id: 'session-a' };
  assert.deepEqual(openSingle(prev, session).layout.tabs, [session]);
  const typed = (selection) => selection.draftId === 'draft-a';
  assert.equal(singleTabReplaceKey(paneLeaves(prev.layout), 'main', session, typed), '');
});

test('single tab: nothing is replaced when the pane shows a file or the session is already open', () => {
  const left = {
    type: 'leaf',
    id: 'left',
    tabs: [{ kind: 'session', id: 'session-a' }],
    activeKey: 'session:session-a',
  };
  const right = { type: 'leaf', id: 'right', tabs: [fileA], activeKey: navigationKey(fileA) };
  const leaves = [left, right];
  // A file in front stays open (its unsaved edits included); the session opens beside it.
  assert.equal(singleTabReplaceKey(leaves, 'right', { kind: 'session', id: 'session-b' }, noDraftText), '');
  // A session open in another pane is shown there, not opened twice.
  assert.equal(singleTabReplaceKey(leaves, 'right', { kind: 'session', id: 'session-a' }, noDraftText), '');
  // Only conversations open in place.
  assert.equal(singleTabReplaceKey(leaves, 'left', { kind: 'file', project: 'p', rel: 'b.ts' }, noDraftText), '');
});

test('single tab: with another tab in front, an opened session still replaces the pane’s session', () => {
  let state = {
    layout: {
      type: 'leaf',
      id: 'main',
      tabs: [{ kind: 'session', id: 'session-a' }, fileA],
      activeKey: navigationKey(fileA),
    },
    focusedLeafId: 'main',
  };
  for (const id of ['session-b', 'session-c']) {
    state = openSingle(state, { kind: 'session', id });
    // The front tab comes back each round, as Studio or a pull request does.
    state = { ...state, layout: { ...state.layout, activeKey: navigationKey(fileA) } };
  }
  state = openSingle(state, { kind: 'session', id: 'session-d' });
  assert.deepEqual(
    state.layout.tabs.filter((tab) => tab.kind === 'session'),
    [{ kind: 'session', id: 'session-d' }]
  );
  assert.equal(state.layout.activeKey, 'session:session-d');
});

test('single tab: closing a split pane hands its tabs to the neighbor behind the neighbor’s own', () => {
  const prev = {
    layout: {
      type: 'split',
      direction: 'row',
      ratio: 0.5,
      first: {
        type: 'leaf',
        id: 'left',
        tabs: [
          { kind: 'session', id: 'session-a' },
          { kind: 'terminal', id: 'term-1' },
        ],
        activeKey: 'session:session-a',
      },
      second: {
        type: 'leaf',
        id: 'right',
        tabs: [{ kind: 'session', id: 'session-b' }],
        activeKey: 'session:session-b',
      },
    },
    focusedLeafId: 'right',
  };
  const unfocused = closePaneKeepingTabsState(prev, 'left');
  assert.equal(unfocused.layout.type, 'leaf');
  assert.equal(unfocused.layout.id, 'right');
  assert.equal(unfocused.layout.activeKey, 'session:session-b', 'the remaining pane still shows its session');
  assert.deepEqual(unfocused.layout.tabs, [
    { kind: 'session', id: 'session-b' },
    { kind: 'session', id: 'session-a' },
    { kind: 'terminal', id: 'term-1' },
  ]);
  assert.equal(unfocused.focusedLeafId, 'right');

  const focused = closePaneKeepingTabsState(prev, 'right');
  assert.equal(focused.layout.id, 'left');
  assert.equal(focused.layout.activeKey, 'session:session-a');
  assert.deepEqual(focused.layout.tabs, [
    { kind: 'session', id: 'session-a' },
    { kind: 'terminal', id: 'term-1' },
    { kind: 'session', id: 'session-b' },
  ]);
  assert.equal(focused.focusedLeafId, 'left', 'focus moves to the pane that took the closed one’s place');

  assert.strictEqual(closePaneKeepingTabsState(unfocused, 'right'), unfocused, 'a lone pane has nothing to close into');
});
