import assert from 'node:assert/strict';
import test from 'node:test';

import {
  closePaneKeepingTabsState,
  initialPaneWorkspaceState,
  openInFocusedState,
  singleTabReplaceKey,
} from './pane-workspace-state.ts';
import { paneLeaves } from './pane-layout.ts';
import { navigationKey } from './text-format.ts';
import { parsePaneLayout } from './pane-layout-parse.ts';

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

const noDraftText = () => false;

/** Single-tab mode's open, as activateSelection runs it. */
function openSingle(prev, selection, draftHasContent = noDraftText) {
  const replaceKey = singleTabReplaceKey(paneLeaves(prev.layout), prev.focusedLeafId, selection, draftHasContent);
  assert.notEqual(replaceKey, '', 'single-tab mode names a tab to replace');
  return openInFocusedState(prev, selection, replaceKey, { front: true });
}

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
