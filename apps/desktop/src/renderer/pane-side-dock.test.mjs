import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import { createRoot } from 'react-dom/client';
import { installTestDom } from './test-support/test-dom.mjs';
import { openTabMenu, pickTabMenu, pressTabMenuKey, tabMenuItems } from './test-support/tab-menu.mjs';
import { paneDockHandoverTarget, unsavedWithoutPlace } from './pane-side-dock-model.ts';
import {
  PaneSideDock,
  normalizePaneSideDocks,
  paneDiffStacks,
  paneDockActiveFile,
  paneDockActiveRoot,
  paneDockEntryInGroups,
  paneDockFileCloseEndsDock,
  paneDiffShowing,
  paneDockRestored,
  reconcilePaneDockOwners,
  samePaneSideDocks,
  withPaneDockDiffClosed,
  withPaneDockDiffOpened,
  withPaneDockFileClosed,
  withPaneDockFileOpened,
} from './pane-side-dock.tsx';
import { DockHeaderRow } from './pane-dock-chrome.tsx';
import { usePublishDockPanelActions } from './dock-panel-actions.ts';
import { sessionSideDockEntryForSession } from './session-side-surface-policy.ts';
import { setSessionTabMode } from './session-tab-mode.ts';
import { sideFileKey } from './side-file-tabs.ts';
import { navigationKey } from './text-format.ts';
import { SideFileEditorPortals } from './side-file-editor-portals.tsx';
import { DownloadSessionContext } from './project-file-download.ts';
import { FileDownloadError } from '../shared/file-downloads.ts';

/** A dock as the app draws it: its file editors come from the app's one portal host. */
const withEditors = (dock) =>
  React.createElement(React.Fragment, null, dock, React.createElement(SideFileEditorPortals, { kept: () => false }));

// The formatter wraps long selectors across lines; compare them as single-spaced text.

const RIGHT = [['source-control'], ['browser'], ['terminal'], ['pull-requests']];
const diffA = { kind: 'diff', project: 'C:/p', rel: 'src/a.ts', source: 'unstaged' };
const diffB = { kind: 'diff', project: 'C:/p', rel: 'src/b.ts', source: 'staged' };
const keyOf = (diff) => `diff:${diff.project}:${diff.source}:${diff.hash || ''}:${diff.rel}`;
const closed = (view = 'source-control') => ({ open: false, view, surface: '', diff: null });

test('the strip toggles and the dock header agree on the showing child', () => {
  // Folded: nothing is pressed, whatever the pane remembers.
  assert.equal(paneDockActiveRoot(closed('source-control')), null);
  // A session surface wins over the remembered panel view while it is up.
  assert.equal(paneDockActiveRoot({ open: true, view: 'source-control', surface: 'browser' }), 'browser');
  assert.equal(paneDockActiveRoot({ open: true, view: 'source-control', surface: 'terminal' }), 'terminal');
  // The diff pair keeps its Source Control parent pressed.
  assert.equal(paneDockActiveRoot({ open: true, view: 'source-control', surface: 'diff' }), 'source-control');
  assert.equal(paneDockActiveRoot({ open: true, view: null, surface: '' }), null);
});

test('a pane seen for the first time follows the mode default', () => {
  assert.deepEqual(normalizePaneSideDocks(null, ['pane-1'], RIGHT, false), { 'pane-1': closed() });
  assert.deepEqual(normalizePaneSideDocks(null, ['pane-1'], RIGHT, true), { 'pane-1': { ...closed(), open: true } });
});

test('stored entries survive for live panes and dead panes drop out', () => {
  const stored = {
    'pane-1': { open: true, view: 'pull-requests', surface: '', diff: null },
    'pane-9': { open: true, view: 'source-control', surface: '', diff: null },
  };
  assert.deepEqual(normalizePaneSideDocks(stored, ['pane-1', 'pane-2'], RIGHT, false), {
    'pane-1': { open: true, view: 'pull-requests', surface: '', diff: null },
    'pane-2': closed(),
  });
});

test('a view that left the right side remaps to the first panel view', () => {
  const stored = { 'pane-1': { open: true, view: 'agents' } };
  assert.deepEqual(normalizePaneSideDocks(stored, ['pane-1'], RIGHT, false), { 'pane-1': { ...closed(), open: true } });
});

test("session-owned tools are surfaces, never the dock's panel view", () => {
  // A legacy launcher-era store with view:"browser" falls back to the first
  // REAL panel view; the browser child itself lives in `surface`.
  assert.deepEqual(
    normalizePaneSideDocks(
      { 'pane-1': { open: true, view: 'browser' } },
      ['pane-1'],
      [['browser'], ['source-control']],
      false
    ),
    { 'pane-1': { ...closed(), open: true } }
  );
  assert.deepEqual(
    normalizePaneSideDocks(
      { 'pane-1': { open: true, view: 'source-control', surface: 'browser' } },
      ['pane-1'],
      RIGHT,
      false
    ),
    { 'pane-1': { open: true, view: 'source-control', surface: 'browser', diff: null } }
  );
  assert.deepEqual(normalizePaneSideDocks({ 'pane-1': { open: true, view: 'terminal' } }, ['pane-1'], RIGHT, false), {
    'pane-1': { ...closed(), open: true },
  });
  assert.deepEqual(
    normalizePaneSideDocks(
      { 'pane-1': { open: true, view: 'source-control', surface: 'terminal' } },
      ['pane-1'],
      RIGHT,
      false
    ),
    { 'pane-1': { open: true, view: 'source-control', surface: 'terminal', diff: null } }
  );
  // A right side without the browser drops the stored browser surface.
  assert.deepEqual(
    normalizePaneSideDocks(
      { 'pane-1': { open: true, view: 'source-control', surface: 'browser' } },
      ['pane-1'],
      [['source-control']],
      false
    ),
    { 'pane-1': { open: true, view: 'source-control', surface: '', diff: null } }
  );
});

test('the stored diff survives; legacy diff LISTS keep the pointed-at one', () => {
  const stored = {
    'pane-1': {
      open: true,
      view: 'source-control',
      surface: 'diff',
      diff: diffB,
    },
    // Legacy multi-diff store: the surface key picks its diff.
    'pane-2': {
      open: true,
      view: 'source-control',
      surface: keyOf(diffA),
      diffs: [diffA, { kind: 'diff', rel: 'no-project' }, diffB],
    },
    // A stale surface key degrades to the panel view but keeps the diff.
    'pane-3': {
      open: true,
      view: 'source-control',
      surface: 'diff:gone',
      diffs: [diffA],
    },
  };
  assert.deepEqual(normalizePaneSideDocks(stored, ['pane-1', 'pane-2', 'pane-3'], RIGHT, false), {
    'pane-1': { open: true, view: 'source-control', surface: 'diff', diff: diffB },
    'pane-2': { open: true, view: 'source-control', surface: 'diff', diff: diffA },
    'pane-3': { open: true, view: 'source-control', surface: '', diff: diffA },
  });
});

test('an empty or surface-only right side closes every pane dock', () => {
  assert.deepEqual(normalizePaneSideDocks({ 'pane-1': { open: true, view: 'source-control' } }, ['pane-1'], [], true), {
    'pane-1': closed(null),
  });
  assert.deepEqual(normalizePaneSideDocks(null, ['pane-1'], [['browser'], ['terminal']], true), {
    'pane-1': closed(null),
  });
});

test('malformed stored values degrade to defaults instead of throwing', () => {
  assert.deepEqual(normalizePaneSideDocks('garbage', ['pane-1'], RIGHT, false), { 'pane-1': closed() });
  assert.deepEqual(normalizePaneSideDocks({ 'pane-1': 42 }, ['pane-1'], RIGHT, false), { 'pane-1': closed() });
});

test('dock map equality compares open, view, surface, and the diff', () => {
  const left = { 'pane-1': { open: true, view: 'source-control', surface: 'diff', diff: diffA } };
  assert.ok(
    samePaneSideDocks(left, {
      'pane-1': { open: true, view: 'source-control', surface: 'diff', diff: diffA },
    })
  );
  assert.ok(
    !samePaneSideDocks(left, {
      'pane-1': { open: true, view: 'source-control', surface: 'browser', diff: diffA },
    })
  );
  assert.ok(
    !samePaneSideDocks(left, {
      'pane-1': { open: true, view: 'source-control', surface: 'diff', diff: diffB },
    })
  );
  assert.ok(
    !samePaneSideDocks(left, {
      ...left,
      'pane-2': closed(null),
    })
  );
});

test('opening a diff replaces the previous one in place and expands', () => {
  let entry = closed();
  entry = withPaneDockDiffOpened(entry, diffA);
  assert.equal(entry.open, true);
  assert.equal(entry.surface, 'diff');
  assert.equal(entry.diff, diffA);
  entry = withPaneDockDiffOpened(entry, diffB);
  assert.equal(entry.diff, diffB);
  // Re-opening the SAME file is a no-op, not a remount.
  const again = withPaneDockDiffOpened(entry, diffB);
  assert.equal(again, entry);
});

test('closing the diff hands the body back to the panel view', () => {
  let entry = { open: true, view: 'source-control', surface: 'diff', diff: diffA };
  entry = withPaneDockDiffClosed(entry);
  assert.equal(entry.diff, null);
  assert.equal(entry.surface, '');
  assert.equal(entry.open, true);
  // Closing while the browser shows keeps the browser in front.
  const browserFront = withPaneDockDiffClosed({
    open: true,
    view: 'source-control',
    surface: 'browser',
    diff: diffB,
  });
  assert.equal(browserFront.diff, null);
  assert.equal(browserFront.surface, 'browser');
});

test("the diff child shows only when it is the open unit's surface", () => {
  assert.equal(paneDiffShowing(closed()), false);
  assert.equal(
    paneDiffShowing({
      open: false,
      view: 'source-control',
      surface: 'diff',
      diff: diffA,
    }),
    false
  );
  assert.equal(
    paneDiffShowing({
      open: true,
      view: 'source-control',
      surface: 'browser',
      diff: diffA,
    }),
    false
  );
  assert.equal(
    paneDiffShowing({
      open: true,
      view: 'source-control',
      surface: 'diff',
      diff: diffA,
    }),
    true
  );
});

const fileLink = { project: 'C:/p', rel: 'src/a.ts', line: 12 };

test('a transcript file link opens the file surface as a tab; the preview tab is replaced by the next', () => {
  let entry = closed();
  entry = withPaneDockFileOpened(entry, fileLink, 1, { now: 10 });
  assert.equal(entry.open, true);
  assert.equal(entry.surface, 'file');
  assert.deepEqual(entry.files, [{ ...fileLink, nonce: 1, openedAt: 10 }]);
  assert.equal(paneDockActiveRoot(entry), null);
  entry = withPaneDockFileOpened(entry, { project: 'C:/p', rel: 'src/b.ts' }, 2, { preview: true, now: 20 });
  entry = withPaneDockFileOpened(entry, { project: 'C:/p', rel: 'src/c.ts' }, 3, { preview: true, now: 30 });
  assert.deepEqual(
    entry.files.map((file) => [file.rel, Boolean(file.preview)]),
    [
      ['src/a.ts', false],
      ['src/c.ts', true],
    ]
  );
  assert.equal(paneDockActiveFile(entry).rel, 'src/c.ts');
  assert.equal(entry.surface, 'file');
  entry = withPaneDockFileClosed(entry);
  assert.equal(paneDockActiveFile(entry).rel, 'src/a.ts');
  entry = withPaneDockFileClosed(entry);
  assert.equal(entry.files, undefined);
  assert.equal(entry.surface, '');
  assert.equal(entry.open, true);
});

test('closing the last file tab ends the dock unless the Changes tab remains', () => {
  const a = { project: 'C:/p', rel: 'src/a.ts' };
  const b = { project: 'C:/p', rel: 'src/b.ts' };
  let entry = withPaneDockFileOpened(closed(), a, 1, { now: 1 });
  const keyA = sideFileKey(entry.files[0]);
  assert.equal(paneDockFileCloseEndsDock(entry, keyA, false), true);
  assert.equal(paneDockFileCloseEndsDock(entry, keyA, true), false);
  entry = withPaneDockFileOpened(entry, b, 2, { now: 2 });
  assert.equal(paneDockFileCloseEndsDock(entry, keyA, false), false);
  entry = withPaneDockFileClosed(entry, keyA);
  assert.equal(entry.open, true);
  assert.equal(paneDockActiveFile(entry).rel, 'src/b.ts');
  assert.equal(paneDockFileCloseEndsDock(entry, sideFileKey(entry.files[0]), false), true);
});

test('the side files persist, restore, and stay in front of a session surface', () => {
  const stored = JSON.parse(JSON.stringify({ 'pane-1': withPaneDockFileOpened(closed(), fileLink, 5, { now: 6 }) }));
  const restored = normalizePaneSideDocks(stored, ['pane-1'], RIGHT, false);
  assert.deepEqual(restored['pane-1'].files, [{ ...fileLink, nonce: 5, openedAt: 6 }]);
  assert.equal(restored['pane-1'].surface, 'file');
  assert.equal(restored['pane-1'].open, true);
  assert.ok(samePaneSideDocks(restored, restored));
  assert.ok(!samePaneSideDocks(restored, { 'pane-1': { ...restored['pane-1'], files: undefined } }));
  // A file-scoped access token never survives a restart.
  const tokened = {
    'pane-1': { ...stored['pane-1'], files: [{ ...stored['pane-1'].files[0], accessToken: 't' }] },
  };
  assert.equal(normalizePaneSideDocks(tokened, ['pane-1'], RIGHT, false)['pane-1'].surface, '');
  // The session's browser surface does not hide a freshly opened file.
  const shown = sessionSideDockEntryForSession({ ...restored['pane-1'], owner: 'sess' }, 'sess', 'browser');
  assert.equal(shown.surface, 'file');
  // The session the file opened beside survives a restart, and counts as a change.
  const owned = { 'pane-1': { ...stored['pane-1'], owner: 'sess' } };
  assert.equal(normalizePaneSideDocks(owned, ['pane-1'], RIGHT, false)['pane-1'].owner, 'sess');
  assert.ok(!samePaneSideDocks(restored, normalizePaneSideDocks(owned, ['pane-1'], RIGHT, false)));
});

test("owned dock state follows its session's tab between panes and is released with its last tab", () => {
  const file = withPaneDockFileOpened(closed(), fileLink, 1, { now: 1 });
  const owned = { ...file, owner: 's1' };
  const empty = closed();
  // Still in its pane: nothing changes (same object).
  const docks = { L1: owned, L2: empty };
  assert.strictEqual(reconcilePaneDockOwners(docks, { L1: ['s1'], L2: ['s2'] }), docks);
  // Moved to L2: the file, its front place and the owner go along; L1 folds.
  const moved = reconcilePaneDockOwners(docks, { L1: ['bot'], L2: ['s2', 's1'] });
  assert.deepEqual(moved.L2.files, owned.files);
  assert.equal(moved.L2.surface, 'file');
  assert.equal(moved.L2.open, true);
  assert.equal(moved.L2.owner, 's1');
  assert.deepEqual(moved.L1, { ...closed(), surface: '', open: false });
  // A pane that closed while its session moved hands it over too.
  assert.equal(reconcilePaneDockOwners({ L1: owned }, { L2: ['s1'] }).L2.owner, 's1');
  // The destination keeps its own file tabs in front; the moved ones go along, held for s1.
  const busy = { ...withPaneDockFileOpened(closed(), { project: 'C:/p', rel: 'b.ts' }, 2, { now: 2 }), owner: 's2' };
  const kept = reconcilePaneDockOwners({ L1: owned, L2: busy }, { L1: [], L2: ['s2', 's1'] });
  assert.deepEqual({ ...kept.L2, held: undefined }, { ...busy, held: undefined });
  assert.deepEqual(kept.L2.held.s1.files, owned.files);
  assert.equal(kept.L1.files, undefined);
  // Last tab gone (closed, archived, deleted): released, never stranded.
  const gone = reconcilePaneDockOwners(
    { L1: { ...owned, folder: { project: 'C:/p', rel: '', nonce: 1 } } },
    { L1: [] }
  );
  assert.deepEqual(gone.L1, { ...closed(), surface: '', open: false });
  // Unsaved file tabs are never released: with no pane holding their tab they stay where they are.
  const dirty = { L1: owned };
  for (const panes of [{ L1: [] }, { L2: ['s2'] }]) {
    assert.strictEqual(
      reconcilePaneDockOwners(dirty, panes, () => true),
      dirty,
      JSON.stringify(panes)
    );
  }
  // They follow their tab like clean ones (the editor follows the file, not the pane).
  for (const panes of [{ L1: [], L2: ['s1'] }, { L2: ['s1'] }]) {
    const moved = reconcilePaneDockOwners(dirty, panes, () => true);
    assert.deepEqual([moved.L2.owner, moved.L2.files], ['s1', owned.files], JSON.stringify(panes));
  }
  const crowded = {
    L1: owned,
    L2: { ...withPaneDockFileOpened(closed(), { project: 'C:/p', rel: 'b.ts' }, 3, { now: 3 }), owner: 's2' },
  };
  const joined = reconcilePaneDockOwners(crowded, { L2: ['s2', 's1'] }, () => true);
  assert.deepEqual(joined.L2.held.s1.files, owned.files);
  // What opened beside a tab with no conversation goes with the last such tab, and to no other pane.
  const free = { L1: file };
  assert.strictEqual(reconcilePaneDockOwners(free, { L1: ['', 's1'] }), free);
  assert.equal(reconcilePaneDockOwners(free, { L1: ['s1'] }).L1.files, undefined);
  assert.strictEqual(
    reconcilePaneDockOwners(free, { L1: ['s1'], L2: [''] }, () => true),
    free
  );
});

test('a dock moves only to a pane tabbing its owner that has no dock for it, in both reconcile and the close prompt', () => {
  const owned = { ...withPaneDockFileOpened(closed(), fileLink, 1, { now: 1 }), owner: 's1' };
  const theirs = { ...withPaneDockFileOpened(closed(), { project: 'C:/p', rel: 'b.ts' }, 2, { now: 2 }), owner: 's1' };
  const sessions = { L1: [], L2: ['s1'] };
  assert.equal(paneDockHandoverTarget({ L1: owned, L2: closed() }, sessions, 's1', 'L1'), 'L2');
  assert.equal(paneDockHandoverTarget({ L1: owned, L2: theirs }, sessions, 's1', 'L1'), '');
  const dirty = () => true;
  const prompted = ({ L1, L2 }) =>
    unsavedWithoutPlace({ L1, L2 }, sessions, ['s1'], dirty).filter((file) => file.rel === fileLink.rel);
  assert.equal(prompted({ L1: owned, L2: closed() }).length, 0);
  assert.equal(prompted({ L1: owned, L2: theirs }).length, 1);
});

test("a parked owner front follows the owned entry's lifecycle and survives a restart", () => {
  const files = withPaneDockFileOpened(closed(), fileLink, 1, { now: 1 }).files;
  // s2 picked Source Control over s1's file: s1's front is parked.
  const parked = {
    open: true,
    view: 'source-control',
    surface: '',
    diff: null,
    files,
    activeFile: sideFileKey(files[0]),
    owner: 's1',
    parked: { open: true, surface: 'file' },
  };
  // s1 shown again: its front comes back, s2's view is parked for the others.
  const back = paneDockRestored(parked, 's1');
  assert.equal(back.surface, 'file');
  assert.deepEqual(back.parked, { open: true, surface: '' });
  assert.strictEqual(paneDockRestored(parked, 's2'), parked);
  // Restart: kept as stored; a parked file surface without files is dropped.
  assert.deepEqual(normalizePaneSideDocks({ L1: parked }, ['L1'], RIGHT, false).L1.parked, parked.parked);
  assert.equal(
    normalizePaneSideDocks({ L1: { ...parked, files: undefined } }, ['L1'], RIGHT, false).L1.parked,
    undefined
  );
  // s1's tab moves to L2: the parked front goes along and is in front there.
  const moved = reconcilePaneDockOwners({ L1: parked, L2: closed() }, { L1: ['s2'], L2: ['s1'] });
  assert.equal(moved.L2.surface, 'file');
  assert.equal(moved.L2.open, true);
  assert.equal(moved.L1.parked, undefined);
  assert.equal(moved.L1.view, 'source-control', "s2's view stays in L1");
  assert.equal(moved.L1.open, true);
  // s1 gone: released; with its file in front, the front parked for the others comes back.
  const gone = reconcilePaneDockOwners({ L1: back }, { L1: ['s2'] });
  assert.equal(gone.L1.files, undefined);
  assert.equal(gone.L1.parked, undefined);
  assert.equal(gone.L1.surface, '');
  assert.equal(gone.L1.open, true);
  // Unsaved tabs behind a parked front are never dropped either.
  const dirty = { L1: parked };
  assert.strictEqual(
    reconcilePaneDockOwners(dirty, { L1: ['s2'] }, () => true),
    dirty
  );
});

// Module-level so its identity is stable across the dock's re-renders.
function SideFileStub({ rel, side }) {
  React.useEffect(() => {
    side.onChrome({ editable: true, dirty: true, saving: false, save() {}, reveal() {} });
  }, [side.onChrome]);
  return React.createElement(
    'div',
    { 'data-testid': 'side-file' },
    rel,
    React.createElement('button', { type: 'button', 'data-testid': 'status-problems', onClick: side.onShowProblems })
  );
}

test("a session terminal's X closes the dock of its session even when that pane is not focused", async () => {
  const { dom, restore } = installTestDom(null, {
    html: '<!doctype html><html><body><main id="root"></main></body></html>',
    expose: ['navigator', 'Element', 'HTMLElement', 'Node', 'CustomEvent'],
  });
  dom.window.requestAnimationFrame = (callback) => {
    callback(16);
    return 1;
  };
  dom.window.cancelAnimationFrame = () => {};
  const { requestPaneDockClose } = await import('./pane-dock-chrome.tsx');
  const Icon = () => React.createElement('span');
  const closes = [];
  const root = createRoot(document.getElementById('root'));
  try {
    await act(async () =>
      root.render(
        React.createElement(PaneSideDock, {
          leafId: 'pane-1',
          sessionId: 's1',
          groups: [['terminal']],
          descriptors: new Map([['terminal', { id: 'terminal', label: 'Terminal', icon: Icon }]]),
          focused: false,
          onSelect() {},
          onClose: () => closes.push('pane-1'),
          onCloseDiff() {},
          onFocusPane() {},
          openFileTab() {},
          renderTerminalSurface: () => null,
          renderView: () => null,
          entry: { open: true, view: 'source-control', surface: 'terminal', diff: null },
        })
      )
    );
    await act(async () => requestPaneDockClose('terminal', 's2'));
    assert.deepEqual(closes, [], "another session's X leaves this dock open");
    await act(async () => requestPaneDockClose('terminal'));
    assert.deepEqual(closes, [], 'without a session only the focused dock takes the X');
    await act(async () => requestPaneDockClose('terminal', 's1'));
    assert.deepEqual(closes, ['pane-1'], 'its own session closes it without focusing the pane first');
  } finally {
    await act(async () => root.unmount());
    restore();
  }
});

test("the X of a child's terminal shown in its owner's dock closes that dock", async () => {
  const { dom, restore } = installTestDom(null, {
    html: '<!doctype html><html><body><main id="root"></main></body></html>',
    expose: ['navigator', 'Element', 'HTMLElement', 'Node', 'CustomEvent'],
  });
  dom.window.requestAnimationFrame = (callback) => {
    callback(16);
    return 1;
  };
  dom.window.cancelAnimationFrame = () => {};
  const { requestPaneDockClose } = await import('./pane-dock-chrome.tsx');
  const Icon = () => React.createElement('span');
  const closes = [];
  const root = createRoot(document.getElementById('root'));
  try {
    await act(async () =>
      root.render(
        React.createElement(PaneSideDock, {
          leafId: 'pane-1',
          sessionId: 'owner',
          // An agent's `terminal` run opened the child's terminal in this dock.
          terminalSessionId: 'child',
          groups: [['terminal']],
          descriptors: new Map([['terminal', { id: 'terminal', label: 'Terminal', icon: Icon }]]),
          focused: false,
          onSelect() {},
          onClose: () => closes.push('pane-1'),
          onCloseDiff() {},
          onFocusPane() {},
          openFileTab() {},
          renderTerminalSurface: () => null,
          renderView: () => null,
          entry: { open: true, view: 'source-control', surface: 'terminal', diff: null },
        })
      )
    );
    await act(async () => requestPaneDockClose('terminal', 'other'));
    assert.deepEqual(closes, [], 'an unrelated session leaves the dock open');
    await act(async () => requestPaneDockClose('terminal', 'child'));
    assert.deepEqual(closes, ['pane-1'], "the shown child terminal's X closes its owner's dock");
  } finally {
    await act(async () => root.unmount());
    restore();
  }
});

test('a stored Profile view outside the session groups never titles the Changes body', async () => {
  const { dom, restore } = installTestDom(null, {
    html: '<!doctype html><html><body><main id="root"></main></body></html>',
    expose: ['navigator', 'Element', 'HTMLElement', 'Node'],
  });
  dom.window.requestAnimationFrame = (callback) => {
    callback(16);
    return 1;
  };
  dom.window.cancelAnimationFrame = () => {};
  const Icon = () => React.createElement('span');
  const descriptors = new Map([
    ['session-diff', { id: 'session-diff', label: 'Changes', icon: Icon }],
    ['routines', { id: 'routines', label: 'Profile', icon: Icon }],
  ]);
  const props = (groups) => ({
    leafId: 'pane-1',
    sessionId: 's1',
    sessionBound: true,
    groups,
    descriptors,
    focused: true,
    onSelect() {},
    onClose() {},
    onCloseDiff() {},
    onFocusPane() {},
    openFileTab() {},
    renderView: (id) => React.createElement('div', { className: `body-${id}` }),
    entry: { open: true, view: 'routines', surface: '', diff: null },
  });
  assert.equal(
    paneDockEntryInGroups(props([['session-diff']]).entry, [['session-diff']]).view,
    'session-diff',
    'the view the panel falls back to'
  );
  assert.equal(paneDockEntryInGroups(props([]).entry, [['routines'], ['session-diff']]).view, 'routines');
  const root = createRoot(document.getElementById('root'));
  try {
    await act(async () => root.render(React.createElement(PaneSideDock, props([['session-diff']]))));
    assert.equal(document.querySelector('.pane-side-dock-chrome'), null, 'no panel title row over Changes');
    assert.equal(document.body.textContent.includes('Profile'), false);
    await act(async () => root.render(React.createElement(PaneSideDock, props([['routines'], ['session-diff']]))));
    // The panel is named by an ordinary chip (its icon and title), like every side panel's identity.
    assert.equal(document.querySelector('.pane-side-dock-chrome .dock-header-chip')?.textContent, 'Profile');
  } finally {
    await act(async () => root.unmount());
    restore();
  }
});

async function mountSideFileDock(calls) {
  const { dom, restore } = installTestDom(null, {
    html: '<!doctype html><html><body><main id="root"></main></body></html>',
    expose: ['navigator', 'Element', 'HTMLElement', 'Node'],
  });
  dom.window.requestAnimationFrame = (callback) => {
    callback(16);
    return 1;
  };
  dom.window.cancelAnimationFrame = () => {};
  const Icon = () => React.createElement('span');
  const root = createRoot(document.getElementById('root'));
  await act(async () =>
    root.render(
      withEditors(
        React.createElement(PaneSideDock, {
          leafId: 'pane-1',
          groups: [['source-control']],
          descriptors: new Map([['source-control', { id: 'source-control', label: 'Source Control', icon: Icon }]]),
          focused: true,
          onSelect() {},
          onClose() {},
          onCloseDiff() {},
          onCloseFile: () => calls.push(['close']),
          onFocusPane() {},
          openFileTab: (...args) => calls.push(['open', ...args]),
          renderFileSurface: (file, _active, side) => React.createElement(SideFileStub, { rel: file.rel, side }),
          renderFileProblems: (file) =>
            React.createElement('div', { 'data-testid': 'side-problems' }, `problems:${file.rel}`),
          renderView: () => null,
          entry: withPaneDockFileOpened(closed(), { ...fileLink, accessToken: 'tok' }, 1, { now: 2 }),
        })
      )
    )
  );
  return {
    async unmount() {
      await act(async () => root.unmount());
      restore();
    },
  };
}

test('the side file header is one row with the file chip and its action buttons', async () => {
  const view = await mountSideFileDock([]);
  try {
    assert.equal(document.querySelector('[data-testid="side-file"]')?.textContent, 'src/a.ts');
    assert.equal(document.querySelectorAll('.pane-side-dock-header').length, 0);
    assert.equal(document.querySelector('.pane-side-dock-title'), null);
    assert.equal(document.querySelectorAll('.dock-header-row').length, 1);
    assert.equal(document.querySelectorAll('.browser-tab-toolbar').length, 0);
    const strip = document.querySelector('.dock-header-row');
    const tab = strip.querySelector('.dock-header-left .browser-tab.is-active.dock-header-chip');
    const chip = tab.querySelector('.browser-tab-select');
    assert.equal(chip.textContent, 'a.ts');
    assert.equal(chip.getAttribute('title'), 'src/a.ts');
    assert.deepEqual(
      [...strip.querySelectorAll('.dock-header-controls .browser-pane-nav-button')].map((b) =>
        b.getAttribute('aria-label')
      ),
      ['Open in default app', 'Expand', 'More actions', 'Close panel']
    );
    assert.equal(strip.querySelector('[aria-label="Problems"]'), null);
    assert.equal(document.querySelector('.editor-breadcrumbs'), null);
  } finally {
    await view.unmount();
  }
});

test('the side file status-bar Problems button opens a split under the editor, closed by its own X', async () => {
  const view = await mountSideFileDock([]);
  try {
    assert.equal(document.querySelector('.pane-side-file-problems'), null);
    await act(async () => document.querySelector('[data-testid="status-problems"]').click());
    const split = document.querySelector('.pane-side-file-problems');
    assert.ok(split, 'the split opens');
    assert.equal(split.textContent.includes('problems:src/a.ts'), true);
    const body = document.querySelector('.pane-side-file-body');
    assert.ok(body.contains(split) && body.contains(document.querySelector('.pane-side-file-editor')));
    assert.deepEqual(
      [...body.children].map((c) => c.className.split(' ')[0]),
      ['pane-side-file-editor', 'pane-side-file-problems'],
      'editor above, split below, sharing the slot height'
    );
    assert.ok(split.querySelector('.pane-side-file-problems-resize'), 'resizable');
    assert.equal(document.querySelectorAll('.workbench-side-surface-slot .pane-side-file-body').length, 1);
    await act(async () => split.querySelector('button[aria-label="Close panel"]').click());
    assert.equal(document.querySelector('.pane-side-file-problems'), null);
    assert.ok(document.querySelector('.pane-side-file-editor'), 'the editor keeps the full height');
  } finally {
    await view.unmount();
  }
});

test('the side file header offers Open in main tab and closes the file through the host', async () => {
  const calls = [];
  const view = await mountSideFileDock(calls);
  await act(async () => setSessionTabMode('multiple'));
  try {
    await act(async () => document.querySelector('.side-file-header .dock-header-more').click());
    const button = [...document.querySelectorAll('.dock-header-menu [role="menuitem"]')].find((item) =>
      item.textContent.includes('Open in main tab')
    );
    assert.ok(button);
    await act(async () => button.click());
    assert.deepEqual(calls, [['open', 'C:/p', 'src/a.ts', 12, 'tok']]);
    await act(async () => document.querySelector('button[aria-label="Close panel"]').click());
    assert.deepEqual(calls.at(-1), ['close']);
  } finally {
    await view.unmount();
  }
});

test('phone sheet: the pane header row is the top row and its ⋯ menu switches panes', async () => {
  const { dom, restore } = installTestDom(null, {
    html: '<!doctype html><html><body><main id="root"></main></body></html>',
    expose: ['navigator', 'Element', 'HTMLElement', 'Node'],
  });
  Object.defineProperty(dom.window.navigator, 'userAgent', {
    configurable: true,
    get: () => 'Mozilla/5.0 (Linux; Android 14; Pixel 8) Mobile',
  });
  dom.window.requestAnimationFrame = (callback) => {
    callback(16);
    return 1;
  };
  dom.window.cancelAnimationFrame = () => {};
  const calls = [];
  const Icon = () => React.createElement('span');
  const descriptors = new Map([
    ['session-diff', { id: 'session-diff', label: 'Changes', icon: Icon }],
    ['terminal', { id: 'terminal', label: 'Terminal', icon: Icon }],
  ]);
  const root = createRoot(document.getElementById('root'));
  const render = (entry) =>
    act(async () =>
      root.render(
        withEditors(
          React.createElement(PaneSideDock, {
            leafId: 'pane-1',
            groups: [['session-diff'], ['terminal']],
            descriptors,
            focused: true,
            sessionBound: true,
            onOpenFiles: () => calls.push(['files']),
            onSelect: (id) => calls.push(['select', id]),
            onClose: () => calls.push(['fold']),
            onCloseDiff() {},
            onCloseFile: () => calls.push(['close-file']),
            onFocusPane() {},
            openFileTab() {},
            renderFileSurface: (file, _active, side) => React.createElement(SideFileStub, { rel: file.rel, side }),
            renderView: () => null,
            entry,
          })
        )
      )
    );
  try {
    await render(withPaneDockFileOpened(closed('session-diff'), fileLink, 1, { now: 2 }));
    // No title/icon bar: the file's own PC header row is the top row, and the
    // pane switch (Files, Changes, Terminal) lives in its ⋯ menu.
    assert.equal(document.querySelector('.pane-side-dock-header'), null);
    assert.equal(document.querySelectorAll('.dock-header-row').length, 1);
    const openMenu = async () => {
      await act(async () => document.querySelector('.dock-header-row .dock-header-more').click());
      return [...document.querySelectorAll('.dock-header-menu [role="menuitem"]')];
    };
    let items = await openMenu();
    const labels = items.map((item) => item.textContent);
    assert.deepEqual(labels.slice(-3), ['Files', 'Changes', 'Terminal']);
    await act(async () => items.find((item) => item.textContent === 'Changes').click());
    items = await openMenu();
    await act(async () => items.find((item) => item.textContent === 'Files').click());
    assert.deepEqual(calls, [['select', 'session-diff'], ['files']]);
    // The header X closes the showing file through the guarded path.
    await act(async () => document.querySelector('.dock-header-row button[aria-label="Close panel"]').click());
    assert.deepEqual(calls.at(-1), ['close-file']);
  } finally {
    await act(async () => root.unmount());
    restore();
  }
});

test('file tabs: select, double-click keeps a preview, close and the menu act per tab', async () => {
  const { dom, restore } = installTestDom(null, {
    html: '<!doctype html><html><body><main id="root"></main></body></html>',
    expose: ['navigator', 'Element', 'HTMLElement', 'Node', 'MouseEvent'],
  });
  dom.window.requestAnimationFrame = (callback) => {
    callback(16);
    return 1;
  };
  dom.window.cancelAnimationFrame = () => {};
  const calls = [];
  const Icon = () => React.createElement('span');
  let entry = withPaneDockFileOpened(closed(), fileLink, 1, { now: 1 });
  entry = withPaneDockFileOpened(entry, { project: 'C:/p', rel: 'src/b.ts' }, 2, { preview: true, now: 2 });
  const aKey = sideFileKey(fileLink);
  const bKey = sideFileKey({ project: 'C:/p', rel: 'src/b.ts' });
  const root = createRoot(document.getElementById('root'));
  try {
    await act(async () =>
      root.render(
        React.createElement(PaneSideDock, {
          leafId: 'pane-1',
          groups: [['source-control']],
          descriptors: new Map([['source-control', { id: 'source-control', label: 'Source Control', icon: Icon }]]),
          focused: true,
          onSelect() {},
          onClose() {},
          onCloseDiff() {},
          onCloseFileTab: (key) => calls.push(['close-tab', key]),
          onCloseFileTabs: (keys, show) => calls.push(['close-tabs', keys, show]),
          onActivateFile: (key) => calls.push(['activate', key]),
          onKeepFile: (key) => calls.push(['keep', key]),
          onFocusPane() {},
          openFileTab() {},
          renderFileSurface: (file) => React.createElement('div', { 'data-testid': `file-${file.rel}` }),
          renderView: () => null,
          entry,
        })
      )
    );
    const tabs = [...document.querySelectorAll('.side-file-header [role="tab"]')];
    assert.deepEqual(
      tabs.map((tab) => tab.textContent),
      ['a.ts', 'b.ts']
    );
    assert.equal(tabs[1].getAttribute('aria-selected'), 'true');
    assert.ok(tabs[1].closest('.browser-tab').classList.contains('is-preview'));
    assert.ok(tabs[1].getAttribute('title').includes('Preview tab'));
    // Every tab keeps its own mounted editor; only the active one shows.
    const bodies = [...document.querySelectorAll('.pane-side-file-tab')];
    assert.deepEqual(
      bodies.map((body) => body.hidden),
      [true, false]
    );
    await act(async () => tabs[0].click());
    await act(async () =>
      tabs[1].closest('.browser-tab').dispatchEvent(new dom.window.MouseEvent('dblclick', { bubbles: true }))
    );
    await act(async () => document.querySelector('.side-file-header .browser-tab-close').click());
    await openTabMenu(tabs[1].closest('.browser-tab'));
    assert.deepEqual(tabMenuItems(), [
      ['Keep Open', true],
      ['Close tab', true],
      ['Close Others', true],
      ['Close to the Right', false],
    ]);
    await pickTabMenu('Keep Open');
    assert.deepEqual(tabMenuItems(), []);
    await pressTabMenuKey(tabs[0]);
    assert.deepEqual(
      tabMenuItems().map(([label]) => label),
      ['Close tab', 'Close Others', 'Close to the Right'],
      'only a preview tab can be kept open'
    );
    await pickTabMenu('Close to the Right');
    await openTabMenu(tabs[0].closest('.browser-tab'));
    await pickTabMenu('Close tab');
    assert.deepEqual(calls, [
      ['activate', aKey],
      ['keep', bKey],
      ['close-tab', aKey],
      ['keep', bKey],
      ['close-tabs', [bKey], aKey],
      ['close-tab', aKey],
    ]);
  } finally {
    await act(async () => root.unmount());
    restore();
  }
});

test('mobile always stacks the visible diff so Goal has a visible DIFF anchor', () => {
  assert.equal(paneDiffStacks(true, 1_200, 640, true), true);
  assert.equal(paneDiffStacks(true, 1_200, 640, false), false);
  assert.equal(paneDiffStacks(true, 500, 640, false), true);
  assert.equal(paneDiffStacks(false, 500, 640, true), false);
});

test('a cold pane dock opens with its body in the same commit', async () => {
  const { dom, restore } = installTestDom(null, {
    html: '<!doctype html><html><body><main id="root"></main></body></html>',
    expose: ['navigator', 'Element', 'HTMLElement', 'Node'],
  });
  let nextFrame = 1;
  const pendingFrames = new Map();
  dom.window.requestAnimationFrame = (callback) => {
    const frame = nextFrame++;
    pendingFrames.set(frame, callback);
    return frame;
  };
  dom.window.cancelAnimationFrame = (frame) => pendingFrames.delete(frame);

  const noop = () => {};
  const Icon = () => React.createElement('span');
  const descriptors = new Map([['source-control', { id: 'source-control', label: 'Source Control', icon: Icon }]]);
  const baseProps = {
    leafId: 'pane-1',
    groups: [['source-control']],
    descriptors,
    focused: true,
    onSelect: noop,
    onClose: noop,
    onCloseDiff: noop,
    onFocusPane: noop,
    openFileTab: noop,
    renderView: () => React.createElement('div', { 'data-testid': 'heavy-dock-body' }, 'ready'),
  };
  const root = createRoot(document.getElementById('root'));
  try {
    await act(async () =>
      root.render(
        React.createElement(PaneSideDock, {
          ...baseProps,
          entry: closed(),
        })
      )
    );
    await act(async () =>
      root.render(
        React.createElement(PaneSideDock, {
          ...baseProps,
          entry: { ...closed(), open: true },
        })
      )
    );

    const dock = document.querySelector('.pane-side-dock');
    const panel = document.querySelector('.workbench-side-panel');
    assert.equal(dock?.dataset.open, 'true');
    assert.ok(panel);
    assert.equal(panel.hidden, false);
    // No frame hand-off: the opening commit already carries the body.
    assert.ok(document.querySelector('[data-testid="heavy-dock-body"]'));
    assert.equal(pendingFrames.size, 0);
  } finally {
    await act(async () => root.unmount());
    restore();
  }
});

test('a warm pane dock reopens with its width and its active body in the click commit', async () => {
  const { dom, restore } = installTestDom(null, {
    html: '<!doctype html><html><body><main id="root"></main></body></html>',
    expose: ['navigator', 'Element', 'HTMLElement', 'Node'],
  });
  let nextFrame = 1;
  const pendingFrames = new Map();
  dom.window.requestAnimationFrame = (callback) => {
    const frame = nextFrame++;
    pendingFrames.set(frame, callback);
    return frame;
  };
  dom.window.cancelAnimationFrame = (frame) => pendingFrames.delete(frame);
  const runFrames = () =>
    act(async () => {
      while (pendingFrames.size) {
        const callbacks = [...pendingFrames.values()];
        pendingFrames.clear();
        for (const callback of callbacks) callback(16);
      }
    });

  const { registerTranscriptWidthSync } = await import('./transcript-list-resize-patch.ts');
  let widthSyncs = 0;
  const unregister = registerTranscriptWidthSync(() => widthSyncs++);
  const noop = () => {};
  const Icon = () => React.createElement('span');
  const descriptors = new Map([['source-control', { id: 'source-control', label: 'Source Control', icon: Icon }]]);
  const activity = [];
  const baseProps = {
    leafId: 'pane-1',
    groups: [['source-control']],
    descriptors,
    focused: true,
    onSelect: noop,
    onClose: noop,
    onCloseDiff: noop,
    onFocusPane: noop,
    openFileTab: noop,
    renderView: (_id, active) => {
      activity.push(active);
      return React.createElement('div', { 'data-testid': 'dock-body' }, 'ready');
    },
  };
  const render = (open) =>
    act(async () => root.render(React.createElement(PaneSideDock, { ...baseProps, entry: { ...closed(), open } })));
  const root = createRoot(document.getElementById('root'));
  try {
    await render(true);
    await runFrames();
    await render(false);
    await runFrames();
    assert.equal(activity.at(-1), false);
    const syncsBeforeOpen = widthSyncs;
    activity.length = 0;

    await render(true);
    const dock = document.querySelector('.pane-side-dock');
    assert.equal(dock.dataset.open, 'true', 'the sheet takes its width in the click commit');
    assert.equal(activity.at(-1), true, 'the body is active in the same commit');
    assert.equal(pendingFrames.size, 0, 'nothing waits for a later frame');
    assert.ok(widthSyncs > syncsBeforeOpen, "the commit that moved the pane's edge re-measured the transcripts");

    // A desktop close hides the body in the close commit (no exit slide).
    await render(false);
    assert.equal(activity.at(-1), false);
    assert.equal(dock.dataset.closing, undefined);
  } finally {
    unregister();
    await act(async () => root.unmount());
    restore();
  }
});

test('a :line:column link keeps its column through the dock', () => {
  const stored = JSON.parse(
    JSON.stringify({ 'pane-1': withPaneDockFileOpened(closed(), { ...fileLink, column: 3 }, 9) })
  );
  const restored = normalizePaneSideDocks(stored, ['pane-1'], RIGHT, false);
  assert.equal(restored['pane-1'].files[0].column, 3);
});

test('the side file: default app is the header’s external open; ⋯ holds everything else, Save included', async () => {
  const { sideFileActions, sideFileExternal } = await import('./side-surface-strip.tsx');
  const opened = [];
  const chrome = {
    editable: false,
    dirty: false,
    saving: false,
    save() {},
    reveal() {},
    openDefault: () => opened.push(1),
  };
  const actions = sideFileActions(chrome, () => {});
  const byId = (id) => actions.find((a) => a.id === id);
  assert.ok(byId('open-main') && byId('reveal'));
  assert.equal(byId('open-default'), undefined, 'not a ⋯ item');
  const external = sideFileExternal(chrome);
  assert.equal(external.label, 'Open in default app');
  external.onOpen();
  assert.deepEqual(opened, [1]);
  assert.equal(sideFileExternal(null).onOpen, undefined, 'dimmed until the editor reports');
  // A paired device downloads instead.
  assert.equal(sideFileExternal({ ...chrome, openDefault: undefined, download() {} }).label, 'Download / Share');
  assert.equal(
    actions.some((a) => a.inline),
    false,
    'no file action is a header button'
  );
  const dirty = sideFileActions({ editable: true, dirty: true, saving: false, save() {}, reveal() {} }, () => {});
  assert.equal(dirty.filter((a) => a.inline).length, 0);
  assert.equal(dirty.find((a) => a.id === 'save').disabled, false);
  const clean = sideFileActions({ editable: true, dirty: false, saving: false, save() {}, reveal() {} }, () => {});
  assert.equal(clean.find((a) => a.id === 'save').disabled, true, 'nothing to save');
});

test('default widths: the tree 320, the lists 340, terminal, sub-agent and diff 500, a file 560, browser and Visualize 640; every surface clamps to 280..1160', async () => {
  const dock = await import('./pane-side-dock.tsx');
  const { paneDockDefaultWidth } = await import('./pane-side-dock-width.ts');
  const defaults = {
    files: 320,
    'session-diff': 340,
    'source-control': 340,
    search: 340,
    routines: 340,
    terminal: 500,
    'agent-session': 500,
    diff: 500,
    file: 560,
    browser: 640,
    visualize: 640,
  };
  for (const [content, width] of Object.entries(defaults)) assert.equal(paneDockDefaultWidth(content), width, content);
  assert.equal(dock.PANE_SIDE_DOCK_MIN_WIDTH, 280);
  assert.equal(dock.PANE_SIDE_DOCK_MAX_WIDTH, 1160);
  // The user-resized width wins over the default, clamped to the limits.
  const store = new Map([
    ['k', '640'],
    ['small', '10'],
    ['diff', '900'],
    ['huge', '5000'],
  ]);
  const previous = globalThis.window;
  globalThis.window = { localStorage: { getItem: (key) => store.get(key) ?? null } };
  try {
    assert.equal(dock.readStoredWidth('k', 320, 1160, 500), 640);
    assert.equal(dock.readStoredWidth('small', 240, 1160, 280), 240);
    assert.equal(dock.readStoredWidth('none', 240, 1160, 280), 280);
    const { PANE_SIDE_DOCK_MIN_WIDTH: min, PANE_SIDE_DOCK_MAX_WIDTH: max } = dock;
    assert.equal(dock.readStoredWidth('small', min, max, 500), 280);
    assert.equal(dock.readStoredWidth('diff', min, max, 500), 900, 'a 900 diff width is kept');
    assert.equal(dock.readStoredWidth('huge', min, max, 500), 1160);
  } finally {
    globalThis.window = previous;
  }
});

test('a stored width: its own wins, the former shared one starts the wide surfaces alone, corrupt values give the default', async () => {
  const { paneDockWidth } = await import('./pane-side-dock-width.ts');
  const SHARED = 'mixdog.desktop.pane-side-dock-width.v2';
  const LEGACY_BROWSER = 'mixdog.desktop.pane-side-dock-browser-width.v1';
  const previous = globalThis.window;
  const read = (content, entries) => {
    const store = new Map(Object.entries(entries));
    globalThis.window = { localStorage: { getItem: (key) => store.get(key) ?? null } };
    return paneDockWidth(content);
  };
  try {
    for (const wide of ['terminal', 'agent-session', 'file', 'browser', 'visualize']) {
      const own = widthKey(wide);
      assert.equal(read(wide, { [SHARED]: '700' }), 700, `${wide}: starts at the shared width`);
      assert.equal(read(wide, { [LEGACY_BROWSER]: '900' }), 900, `${wide}: or at the one before that`);
      assert.equal(read(wide, { [SHARED]: '', [LEGACY_BROWSER]: '5000' }), 1160, `${wide}: clamped`);
      assert.equal(read(wide, { [own]: '610', [SHARED]: '700' }), 610, `${wide}: its own width`);
    }
    assert.equal(read('browser', { [SHARED]: 'corrupt', [LEGACY_BROWSER]: '900' }), 640, 'corrupt shared width');
    assert.equal(read('terminal', { [widthKey('terminal')]: 'corrupt', [SHARED]: '700' }), 500, 'corrupt own width');
    assert.equal(read('browser', {}), 640);
    const former = { [SHARED]: '700', [LEGACY_BROWSER]: '900' };
    assert.equal(read('files', former), 320);
    assert.equal(read('session-diff', former), 340);
    assert.equal(read('diff', former), 500);
    assert.equal(read('files', { ...former, [widthKey('files')]: '410' }), 410);
    assert.equal(read('search', { [widthKey('search')]: '-3' }), 340);
    assert.equal(read('diff', { [widthKey('diff')]: '880' }), 880);
  } finally {
    globalThis.window = previous;
  }
});

test('the browser ⋯ menu carries device view, copy link, system browser and credentials', async () => {
  const { browserHeaderActions } = await import('./BrowserPane.lazy.tsx');
  const fills = [];
  const actions = browserHeaderActions({
    currentUrl: 'https://a.test/',
    viewportPresetId: 'responsive',
    selectViewportPreset() {},
    credentialSuggestions: [{ id: 'c1', label: 'me@a.test' }],
    credentialBusy: false,
    credentialStatus: 'idle',
    fillStoredCredential: (id) => fills.push(id),
  });
  // Every browser action lives in ⋯; the system browser is the dock header's own external-open button.
  assert.ok(actions.every((item) => !item.inline));
  assert.equal(
    actions.some((item) => item.id === 'open-external'),
    false
  );
  assert.equal(
    actions.some((item) => item.id === 'import'),
    false,
    'import moved to the nav row'
  );
  const labels = actions.map((item) => item.label);
  assert.equal(labels.includes('Copy link'), false, 'copy link was removed from ⋯');
  assert.ok(labels.includes('Fill with stored credentials'));
  // Device view is one submenu item naming the current device; its presets are a radio set.
  const device = actions.find((item) => item.id === 'device');
  assert.equal(device.label, 'Device view');
  assert.ok(device.detail);
  assert.equal(device.submenu.filter((item) => item.checked).length, 1);
  const zoomBar = actions.find((item) => item.id === 'zoom-bar');
  assert.equal(zoomBar.label, 'Zoom bar');
  assert.equal(zoomBar.checkbox, true);
  actions.find((item) => item.id === 'credential-c1').onSelect();
  assert.deepEqual(fills, ['c1']);
});

test('the side editor gutter is slim and its status bar is the 24px problems/cursor/language row', async () => {
  const { sideEditorOptions } = await import('./editor-side-options.ts');
  const options = sideEditorOptions({}, null);
  assert.equal(options.glyphMargin, false);
  assert.equal(options.folding, false);
  assert.equal(options.lineNumbersMinChars, 3);
  assert.ok(options.lineDecorationsWidth <= 12);
  // No overview-ruler marks painted over the slim scrollbar thumb.
  assert.equal(options.overviewRulerLanes, 0);
  assert.equal(options.hideCursorInOverviewRuler, true);
});

test('dock header tab lists behave like the pane tab strip for 2-6 browser and terminal tabs at 280/500px', async () => {
  const { renderToStaticMarkup } = await import('react-dom/server');
  const { BrowserTabStrip } = await import('./BrowserTabStrip.tsx');
  for (const count of [2, 3, 4, 5, 6]) {
    const tabs = Array.from({ length: count }, (_, i) => ({
      id: `p${i}`,
      title: `A long page title number ${i}`,
      url: `https://a.test/${i}`,
      active: i === 0,
      loading: false,
      kind: 'page',
    }));
    const html = renderToStaticMarkup(
      React.createElement(BrowserTabStrip, { tabs, async onSelect() {}, async onCreate() {}, async onClose() {} })
    );
    for (const width of [280, 500]) {
      // Structure is width-independent: one list holding every tab, + outside it.
      assert.equal(html.match(/class="browser-tab(?: is-active)?"/g).length, count, `${count} tabs @${width}`);
      assert.equal(html.match(/class="browser-tab-list"/g).length, 1);
      assert.ok(html.indexOf('browser-tab-new') > html.lastIndexOf('browser-tab-select'));
      assert.doesNotMatch(html, /style="[^"]*overflow/);
    }
  }
});

test('scrollTabListByWheel maps the vertical wheel to horizontal scroll like the pane strip', async () => {
  const { scrollTabListByWheel } = await import('./pane-dock-chrome.tsx');
  const calls = [];
  const list = { scrollBy: (o) => calls.push(o.left) };
  scrollTabListByWheel({ deltaX: 0, deltaY: 40 }, list);
  scrollTabListByWheel({ deltaX: -25, deltaY: 3 }, list);
  scrollTabListByWheel({ deltaX: 0, deltaY: 0 }, list);
  assert.deepEqual(calls, [40, -25]);
});

test('in-flow dock surfaces get the same expand control from the dock context, left of close', async () => {
  const { renderToStaticMarkup } = await import('react-dom/server');
  const { DockHeaderRow, PaneDockExpandContext } = await import('./pane-dock-chrome.tsx');
  const labels = (html) => [...html.matchAll(/aria-label="([^"]*)"/g)].map((m) => m[1]);
  const row = (value) =>
    renderToStaticMarkup(
      React.createElement(
        PaneDockExpandContext.Provider,
        { value },
        React.createElement(DockHeaderRow, { left: 'x', onClose() {} })
      )
    );
  assert.deepEqual(labels(row({ expanded: false, toggle() {} })).slice(-2), ['Expand', 'Close panel']);
  assert.deepEqual(labels(row({ expanded: true, toggle() {} })).slice(-2), ['Restore', 'Close panel']);
  // No dock context (phone sheet, browser/terminal roots with their own props): no control.
  assert.deepEqual(labels(row(null)), ['Close panel']);
});

test('expandedDockRect measures the main panel and is undefined without a host', async () => {
  const { expandedDockRect } = await import('./surface-slots.ts');
  const { installTestDom } = await import('./test-support/test-dom.mjs');
  const { restore } = installTestDom(null, {
    html: '<!doctype html><html><body><div class="main-panel"><div id="h"></div></div></body></html>',
    expose: ['Element'],
  });
  try {
    document.querySelector('.main-panel').getBoundingClientRect = () => ({
      left: 10,
      top: 20,
      width: 800,
      height: 600,
      right: 810,
      bottom: 620,
    });
    assert.deepEqual(expandedDockRect(document.getElementById('h')), { left: 10, top: 20, width: 800, height: 600 });
    assert.equal(expandedDockRect(null), undefined);
  } finally {
    restore();
  }
});

test('dock expansion toggles and resets when the surface, the view or the open state changes', async (t) => {
  const { root } = installTestDom(t, { rootId: 'root' });
  const { useDockExpansion } = await import('./pane-side-dock-hooks.ts');
  // A measurable host inside the main panel, so expansion has geometry to clear.
  const panel = document.createElement('div');
  panel.className = 'main-panel';
  panel.getBoundingClientRect = () => ({ left: 10, top: 20, width: 800, height: 600, right: 810, bottom: 620 });
  const host = document.createElement('div');
  host.getBoundingClientRect = () => ({ left: 0, top: 0, width: 300, height: 400, right: 300, bottom: 400 });
  panel.append(host);
  document.body.append(panel);
  t.after(() => panel.remove());
  const hostRef = { current: host };
  let dock;
  function Probe(props) {
    dock = useDockExpansion(hostRef, props.surface, props.view, props.open);
    return null;
  }
  const render = (props) => act(async () => root.render(React.createElement(Probe, props)));
  const base = { surface: '', view: 'source-control', open: true };
  await render(base);
  assert.equal(dock.expanded, false);
  await act(async () => dock.toggleExpanded());
  assert.equal(dock.expanded, true);
  await act(async () => dock.toggleExpanded());
  assert.equal(dock.expanded, false, 'toggling again restores');
  for (const change of [{ surface: 'file:a.ts' }, { view: 'browser' }, { open: false }]) {
    await render(base);
    await act(async () => dock.toggleExpanded());
    assert.equal(dock.expanded, true);
    assert.notEqual(dock.expandedRect, undefined, 'expansion measures the main panel');
    await render({ ...base, ...change });
    assert.equal(dock.expanded, false, `${Object.keys(change)[0]} change resets expansion`);
    assert.equal(dock.expandedRect, undefined, `${Object.keys(change)[0]} change clears the geometry`);
  }
});
const sideFileChrome = (calls = []) => ({
  editable: true,
  dirty: true,
  saving: false,
  save() {},
  reveal() {},
  problems: { errors: 2, warnings: 5, onToggle: () => calls.push('problems') },
  cursor: { label: 'Ln 12, Col 1', short: '12:1', onGoto: () => calls.push('goto') },
  language: 'TypeScript',
  format: () => calls.push('format'),
  viewToggle: { value: 'rendered', renderedLabel: 'Preview', modes: ['rendered', 'source'], onChange() {} },
});
const sideFilePreviewChrome = {
  editable: false,
  dirty: false,
  saving: false,
  save() {},
  reveal() {},
  openDefault() {},
};
const sideFileTab = (rel, extra = {}) => ({ project: 'C:/p', rel, nonce: 1, openedAt: 1, ...extra });
const sideFileStripProps = (chrome, files, activeKey, over = {}) => ({
  files,
  activeKey,
  chrome,
  onSelect() {},
  onCloseTab() {},
  onKeep() {},
  onOpenInMain() {},
  onClose() {},
  ...over,
});

test('side file: ⋯ holds the view switch, Save and the real actions; no file action is a header button', async () => {
  const { sideFileActions } = await import('./side-surface-strip.tsx');
  const calls = [];
  const actions = sideFileActions(sideFileChrome(calls), () => {});
  assert.deepEqual(
    actions.filter((a) => a.inline).map((a) => a.id),
    []
  );
  assert.deepEqual(
    actions.map((a) => a.id),
    ['view-rendered', 'view-source', 'save', 'reveal', 'open-main', 'format']
  );
  assert.deepEqual(
    actions.filter((a) => a.separatorBefore).map((a) => a.id),
    ['save', 'reveal', 'format'],
    'view, Save, places and formatting are groups'
  );
  for (const id of ['problems', 'cursor', 'language', 'view'])
    assert.equal(
      actions.some((a) => a.id === id),
      false,
      id
    );
  actions.find((a) => a.id === 'format').onSelect();
  assert.deepEqual(calls, ['format']);
});

test('side file: the header is the single top row, a preview tab carries its hint and an unsaved tab its dot', async () => {
  const { sideFileActions, SideFileStrip } = await import('./side-surface-strip.tsx');
  const { renderToStaticMarkup } = await import('react-dom/server');
  const chrome = sideFileChrome();
  const deep = sideFileTab('src/deep/a.ts');
  const header = renderToStaticMarkup(
    React.createElement(SideFileStrip, sideFileStripProps(chrome, [deep], sideFileKey(deep)))
  );
  assert.equal(header.includes('side-file-status-row'), false, 'no second row under the header');
  const previewTab = sideFileTab('src/deep/b.ts', { preview: true });
  const tabs = renderToStaticMarkup(
    React.createElement(
      SideFileStrip,
      sideFileStripProps(chrome, [deep, previewTab], sideFileKey(previewTab), {
        isDirty: (key) => key === sideFileKey(deep),
      })
    )
  );
  assert.equal((tabs.match(/class="browser-tab dock-header-chip/g) ?? []).length, 2);
  assert.equal((tabs.match(/is-preview/g) ?? []).length, 1);
  assert.ok(tabs.includes('Preview tab'), 'preview hint');
  assert.equal((tabs.match(/aria-label="Unsaved"/g) ?? []).length, 1, 'only the unsaved tab is dotted');
  const keepActions = sideFileActions(
    chrome,
    () => {},
    () => {}
  );
  assert.ok(keepActions.some((a) => a.id === 'keep-open'));
});

test('side file status row: source mode shows toggle-less problems, cursor and language; rendered mode is empty', async () => {
  const { renderToStaticMarkup } = await import('react-dom/server');
  const { SideFileStatusRow } = await import('./side-file-status-row.tsx');
  const chrome = sideFileChrome();
  const source = renderToStaticMarkup(
    React.createElement(SideFileStatusRow, {
      chrome: { ...chrome, viewToggle: { ...chrome.viewToggle, value: 'source' } },
    })
  );
  assert.equal(source.includes('src/deep/a.ts'), false, 'the footer carries no path');
  assert.equal(source.includes('side-file-path'), false);
  assert.ok(source.includes('side-file-status-problems') && source.includes('>2<') && source.includes('>5<'));
  assert.ok(source.includes('>12:1<'));
  assert.ok(source.includes('TypeScript'));
  assert.equal(source.includes('editor-view-switch') || source.includes('role="radio'), false);
  const rendered = renderToStaticMarkup(React.createElement(SideFileStatusRow, { chrome }));
  for (const marker of ['side-file-status-problems', 'side-file-status-cursor', 'side-file-status-language'])
    assert.equal(rendered.includes(marker), false, `rendered: ${marker}`);
  const code = renderToStaticMarkup(
    React.createElement(SideFileStatusRow, { chrome: { ...chrome, viewToggle: undefined } })
  );
  assert.ok(code.includes('side-file-status-cursor') && code.includes('side-file-status-problems'));
});

test('side file footer exists only when there is something to report', async () => {
  const { sideFileHasFooter } = await import('./side-file-status-row.tsx');
  const chrome = sideFileChrome();
  assert.equal(sideFileHasFooter(sideFilePreviewChrome), false);
  assert.equal(sideFileHasFooter(null), false);
  assert.equal(sideFileHasFooter({ ...chrome, viewToggle: undefined }), true, 'plain code keeps its footer');
  assert.equal(sideFileHasFooter({ ...chrome, viewToggle: { ...chrome.viewToggle, value: 'source' } }), true);
  assert.equal(sideFileHasFooter(chrome), false, 'a rendered Markdown view has nothing to report');
  assert.equal(
    sideFileHasFooter({ ...sideFilePreviewChrome, tableSize: { rows: 2, columns: 3 } }),
    true,
    'a rendered table keeps its size footer'
  );
});

test('side file: the view switch and the outline toggle are reached from ⋯, not drawn in the header', async () => {
  const { SideFileStrip } = await import('./side-surface-strip.tsx');
  const { dom, restore } = installTestDom(null, {
    html: '<!doctype html><html><body><main id="root"></main></body></html>',
    expose: ['navigator', 'Element', 'HTMLElement', 'Node'],
  });
  const picked = [];
  const deep = sideFileTab('src/deep/a.ts');
  const markdownChrome = {
    ...sideFileChrome(),
    viewToggle: {
      value: 'rich',
      renderedLabel: 'Preview',
      modes: ['rendered', 'rich', 'source'],
      onChange: (mode) => picked.push(mode),
    },
    toc: { open: true, onToggle: () => picked.push('toc') },
  };
  const root = createRoot(dom.window.document.getElementById('root'));
  try {
    await act(async () =>
      root.render(React.createElement(SideFileStrip, sideFileStripProps(markdownChrome, [deep], sideFileKey(deep))))
    );
    const header = document.querySelector('.side-file-header');
    assert.equal(header.querySelector('[role="radio"], .editor-view-switch'), null, 'no switch in the row');
    assert.equal(header.querySelector('[aria-label="Table of contents"]'), null);
    assert.deepEqual(
      [...header.querySelectorAll('.dock-header-controls > button, .dock-header-menu-host > button')].map((b) =>
        b.getAttribute('aria-label')
      ),
      ['Open in default app', 'More actions', 'Close panel']
    );
    const openMenu = () => act(async () => header.querySelector('.dock-header-more').click());
    await openMenu();
    const items = () => [...document.querySelectorAll('.dock-header-menu button')];
    assert.deepEqual(
      items()
        .slice(0, 4)
        .map((item) => [item.textContent, item.getAttribute('role'), item.getAttribute('aria-checked')]),
      [
        ['Preview', 'menuitemradio', 'false'],
        ['Rich', 'menuitemradio', 'true'],
        ['Source', 'menuitemradio', 'false'],
        ['Table of contents', 'menuitemcheckbox', 'true'],
      ]
    );
    await act(async () => items()[2].click());
    await openMenu();
    await act(async () => items()[3].click());
    assert.deepEqual(picked, ['source', 'toc']);
  } finally {
    await act(async () => root.unmount());
    restore();
  }
});

test('side file: a preview file has no footer and its chip tooltip carries the path', async () => {
  const { SideFileStrip } = await import('./side-surface-strip.tsx');
  const { renderToStaticMarkup } = await import('react-dom/server');
  const deck = sideFileTab('decks/deck.pptx');
  const previewHeader = renderToStaticMarkup(
    React.createElement(SideFileStrip, sideFileStripProps(sideFilePreviewChrome, [deck], sideFileKey(deck)))
  );
  assert.ok(previewHeader.includes('class="browser-tab-select" title="decks/deck.pptx"'));
});

test('side file second row hides language first, then the cursor; counts stay', async () => {
  const L = await import('./side-file-status-layout.ts');
  const base = L.SIDE_STATUS_PADDING + L.SIDE_STATUS_PATH_MIN_WIDTH + L.SIDE_STATUS_PROBLEMS_WIDTH;
  assert.deepEqual(L.sideStatusLayout(500), { cursor: true, language: true });
  assert.deepEqual(L.sideStatusLayout(280), { cursor: true, language: true });
  const full = base + L.SIDE_STATUS_CURSOR_WIDTH + L.SIDE_STATUS_LANGUAGE_WIDTH;
  assert.deepEqual(L.sideStatusLayout(full), { cursor: true, language: true });
  assert.deepEqual(L.sideStatusLayout(full - 1), { cursor: true, language: false });
  assert.deepEqual(L.sideStatusLayout(base + L.SIDE_STATUS_CURSOR_WIDTH - 1), { cursor: false, language: false });
  assert.deepEqual(L.sideStatusLayout(0), { cursor: true, language: true });
  assert.equal(L.SIDE_STATUS_TOGGLE_WIDTH, undefined);
});

test('browser nav row hides Forward first, then Import; Back, Reload and the address always stay', async () => {
  const { browserNavLayout, BROWSER_NAV_PADDING, BROWSER_NAV_SLOT_WIDTH, BROWSER_NAV_ADDRESS_MIN_WIDTH } = await import(
    './browser-nav-layout.ts'
  );
  const base = BROWSER_NAV_PADDING + 2 * BROWSER_NAV_SLOT_WIDTH + BROWSER_NAV_ADDRESS_MIN_WIDTH;
  assert.deepEqual(browserNavLayout(500, true), { forward: true, import: true });
  assert.deepEqual(browserNavLayout(280, true), { forward: true, import: true });
  // Narrowing: Forward goes first...
  assert.deepEqual(browserNavLayout(base + BROWSER_NAV_SLOT_WIDTH * 2 - 1, true), { forward: false, import: true });
  // ...then Import.
  assert.deepEqual(browserNavLayout(base + BROWSER_NAV_SLOT_WIDTH - 1, true), { forward: false, import: false });
  assert.deepEqual(browserNavLayout(120, true), { forward: false, import: false });
  // Without an import source Forward only needs one extra slot.
  assert.deepEqual(browserNavLayout(base + BROWSER_NAV_SLOT_WIDTH, false), { forward: true, import: false });
  assert.deepEqual(browserNavLayout(0, true), { forward: true, import: true });
});

test('expanded surfaces stay inside the main panel frame (no overlap of its border pixels)', async () => {
  const { expandedDockRect, expandedSheetBounds, expandedSurfaceRect } = await import('./surface-slots.ts');
  const { installTestDom } = await import('./test-support/test-dom.mjs');
  const { restore, dom } = installTestDom(null, {
    html: '<!doctype html><html><body><div class="app-shell"><div class="main-panel"><div id="h"></div></div></div></body></html>',
    expose: ['Element'],
  });
  try {
    dom.window.matchMedia = () => ({ matches: true });
    const panel = document.querySelector('.main-panel');
    // Border box 304..1314 x 36..783: the frame occupies the outer 1px on top / right / bottom.
    panel.getBoundingClientRect = () => ({ left: 304, top: 36, width: 1010, height: 747, right: 1314, bottom: 783 });
    // Measured while the panel has NO border yet (dock mode): the constant inset still applies.
    panel.style.border = '0';
    assert.deepEqual(expandedSheetBounds(panel), { left: 304, top: 37, width: 1009, bottom: 782 });
    assert.deepEqual(expandedDockRect(document.getElementById('h')), { left: 304, top: 37, width: 1009, height: 745 });
    const rect = expandedSurfaceRect(document.getElementById('h'), true, { header: null });
    assert.ok(rect.left >= 304 && rect.left + rect.width <= 1313 && rect.top >= 37 && rect.top + rect.height <= 782);
    // Folded sidebar: the left border belongs to the panel's frame too.
    document.querySelector('.app-shell').classList.add('sidebar-collapsed');
    assert.deepEqual(expandedSheetBounds(panel), { left: 305, top: 37, width: 1008, bottom: 782 });
    // Phone / narrow layouts have no frame.
    dom.window.matchMedia = () => ({ matches: false });
    assert.deepEqual(expandedSheetBounds(panel), { left: 304, top: 36, width: 1010, bottom: 783 });
  } finally {
    restore();
  }
});

// Mounts a dock in jsdom with pointer capture stubbed, so the panel's resize
// handle runs its real preview/cancel/commit gesture.
function mountResizableDock({ stored = {}, cellWidth = 0, pointerType = 'mouse' } = {}) {
  const { dom, restore } = installTestDom(null, {
    html: '<!doctype html><html><body><main id="root"></main></body></html>',
    expose: ['navigator', 'Element', 'HTMLElement', 'Node', 'MouseEvent', 'MutationObserver'],
  });
  dom.window.requestAnimationFrame = (callback) => {
    callback(16);
    return 1;
  };
  dom.window.cancelAnimationFrame = () => {};
  for (const [key, value] of Object.entries(stored)) dom.window.localStorage.setItem(key, String(value));
  const captured = new Set();
  const proto = dom.window.Element.prototype;
  proto.setPointerCapture = (id) => {
    captured.add(`${id}`);
  };
  proto.hasPointerCapture = (id) => captured.has(`${id}`);
  proto.releasePointerCapture = (id) => captured.delete(`${id}`);
  const host = document.getElementById('root');
  let width = cellWidth;
  Object.defineProperty(host, 'clientWidth', { configurable: true, get: () => width });
  const pointer = (type, clientX) => {
    const event = new dom.window.MouseEvent(type, { bubbles: true, cancelable: true, clientX, button: 0 });
    Object.defineProperty(event, 'pointerId', { value: 1 });
    Object.defineProperty(event, 'pointerType', { value: pointerType });
    return event;
  };
  const handle = () => document.querySelector('.workbench-side-panel-resize');
  const renderedWidth = () =>
    document.querySelector('.workbench-side-panel')?.style.getPropertyValue('--workbench-side-panel-width');
  return {
    dom,
    restore,
    root: createRoot(host),
    setCellWidth: (next) => {
      width = next;
    },
    renderedWidth,
    stored: (key) => dom.window.localStorage.getItem(key),
    down: (x) => act(async () => handle().dispatchEvent(pointer('pointerdown', x))),
    move: (x) => act(async () => handle().dispatchEvent(pointer('pointermove', x))),
    up: (x) => act(async () => handle().dispatchEvent(pointer('pointerup', x))),
    cancel: () => act(async () => dom.window.dispatchEvent(new dom.window.Event('blur'))),
    escape: () =>
      act(async () =>
        dom.window.dispatchEvent(new dom.window.KeyboardEvent('keydown', { key: 'Escape', bubbles: true }))
      ),
    press: (key) =>
      act(async () =>
        handle().dispatchEvent(new dom.window.KeyboardEvent('keydown', { key, bubbles: true, cancelable: true }))
      ),
    doubleClick: () =>
      act(async () => handle().dispatchEvent(new dom.window.MouseEvent('dblclick', { bubbles: true }))),
  };
}

/** Where the width of what the dock shows is stored. */
const widthKey = (content) =>
  content === 'diff'
    ? 'mixdog.desktop.pane-side-dock-diff-width.v1'
    : `mixdog.desktop.pane-side-dock-width.${content}.v3`;
const PANEL_WIDTH_KEY = widthKey('source-control');
const DIFF_WIDTH_KEY = widthKey('diff');

function resizableDockProps(entry, groups = [['source-control'], ['browser'], ['terminal']]) {
  const Icon = () => React.createElement('span');
  return {
    leafId: 'pane-1',
    groups,
    descriptors: new Map([['source-control', { id: 'source-control', label: 'Source Control', icon: Icon }]]),
    focused: true,
    onSelect() {},
    onClose() {},
    onCloseDiff() {},
    onFocusPane() {},
    openFileTab() {},
    renderBrowserSurface: () => React.createElement('div', { 'data-testid': 'browser' }),
    renderTerminalSurface: () => React.createElement('div', { 'data-testid': 'terminal' }),
    renderView: () => React.createElement('div', { 'data-testid': 'view' }),
    entry,
  };
}

/** One dock entry for each thing that has a width of its own, by its name. */
const DOCK_CONTENTS = {
  'source-control': { ...closed(), open: true },
  search: { ...closed('search'), open: true },
  'agent-session': { ...closed('agent-session'), open: true },
  visualize: { ...closed('visualize'), open: true },
  terminal: { ...closed(), open: true, surface: 'terminal' },
  browser: { ...closed(), open: true, surface: 'browser' },
  files: { ...closed(), open: true, surface: 'files', folder: { project: 'C:/p', rel: '', nonce: 1 } },
  file: withPaneDockFileOpened({ ...closed(), open: true }, fileLink, 1, { now: 1 }),
};
const dockOf = (entry) =>
  withEditors(
    React.createElement(
      PaneSideDock,
      resizableDockProps(entry, [['source-control'], ['search'], ['agent-session'], ['visualize']])
    )
  );

test('panel resize (rendered): preview applies live, commit persists the width of what is shown', async () => {
  const dock = mountResizableDock({ stored: { [PANEL_WIDTH_KEY]: 500, [DIFF_WIDTH_KEY]: 700 } });
  try {
    const panel = { ...closed(), open: true };
    await act(async () => dock.root.render(React.createElement(PaneSideDock, resizableDockProps(panel))));
    assert.equal(dock.renderedWidth(), '500px');
    await dock.down(1000);
    await dock.move(950);
    assert.equal(dock.renderedWidth(), '550px', 'preview applies the dragged width');
    assert.equal(dock.stored(PANEL_WIDTH_KEY), '500', 'preview never persists');
    await dock.up(950);
    assert.equal(dock.renderedWidth(), '550px');
    assert.equal(dock.stored(PANEL_WIDTH_KEY), '550', 'commit persists the panel preference');
    assert.equal(dock.stored(DIFF_WIDTH_KEY), '700', 'the diff width is independent');
    assert.equal(dock.stored(widthKey('terminal')), null);
  } finally {
    await act(async () => dock.root.unmount());
    dock.restore();
  }
});

test('each thing the dock shows has its own width: a drag, the keys, a double click and a cancel change no other', async () => {
  const { paneDockDefaultWidth } = await import('./pane-side-dock-width.ts');
  const dock = mountResizableDock({ cellWidth: 2_000 });
  const names = Object.keys(DOCK_CONTENTS);
  const show = (name) => act(async () => dock.root.render(dockOf(DOCK_CONTENTS[name])));
  const stored = () => Object.fromEntries(names.map((name) => [name, dock.stored(widthKey(name))]));
  try {
    const expected = Object.fromEntries(names.map((name) => [name, null]));
    for (const [at, name] of names.entries()) {
      const initial = paneDockDefaultWidth(name);
      const least = name === 'agent-session' ? 360 : 280;
      await show(name);
      assert.equal(dock.renderedWidth(), `${initial}px`, `${name}: opens at its default`);
      await dock.down(1000);
      await dock.move(900);
      await dock.escape();
      assert.deepEqual(stored(), expected, `${name}: a cancelled drag stores nothing`);
      assert.equal(dock.renderedWidth(), `${initial}px`);
      for (const [key, width] of [
        ['ArrowLeft', initial + 16],
        ['Home', least],
        ['End', 1160],
      ]) {
        await dock.press(key);
        assert.equal(dock.renderedWidth(), `${width}px`, `${name}: ${key}`);
      }
      await dock.doubleClick();
      assert.equal(dock.renderedWidth(), `${initial}px`, `${name}: a double click gives the default back`);
      const dragged = initial + 10 + at;
      await dock.down(1000);
      await dock.move(1000 - 10 - at);
      await dock.up(1000 - 10 - at);
      expected[name] = String(dragged);
      assert.deepEqual(stored(), expected, `${name}: alone resized`);
    }
    for (const name of names) {
      await show(name);
      assert.equal(dock.renderedWidth(), `${expected[name]}px`, `${name}: comes back at its width`);
    }
  } finally {
    await act(async () => dock.root.unmount());
    dock.restore();
  }
});

test('what comes in front while an edge is dragged ends the drag: neither width changes', async () => {
  const dock = mountResizableDock({ cellWidth: 2_000 });
  const show = (name) => act(async () => dock.root.render(dockOf(DOCK_CONTENTS[name])));
  try {
    await show('files');
    await dock.down(1000);
    await dock.move(900);
    assert.equal(dock.renderedWidth(), '420px');
    await show('browser');
    assert.equal(dock.renderedWidth(), '640px', 'the browser stands at its own width');
    await dock.move(800);
    await dock.up(800);
    assert.equal(dock.renderedWidth(), '640px');
    await show('files');
    assert.equal(dock.renderedWidth(), '320px');
    assert.deepEqual([dock.stored(widthKey('files')), dock.stored(widthKey('browser'))], [null, null]);
  } finally {
    await act(async () => dock.root.unmount());
    dock.restore();
  }
});

test('a width set in one pane, or in another window, is that of every pane showing the same thing', async () => {
  const { setPaneDockWidth } = await import('./pane-side-dock-width.ts');
  const dock = mountResizableDock();
  const widths = () =>
    [...document.querySelectorAll('.workbench-side-panel')].map((panel) =>
      panel.style.getPropertyValue('--workbench-side-panel-width')
    );
  try {
    await act(async () =>
      dock.root.render(
        ['browser', 'files', 'browser'].map((name, key) =>
          React.createElement('div', { key }, dockOf(DOCK_CONTENTS[name]))
        )
      )
    );
    assert.deepEqual(widths(), ['640px', '320px', '640px']);
    await act(async () => setPaneDockWidth('browser', 700, true));
    assert.deepEqual(widths(), ['700px', '320px', '700px']);
    dock.dom.window.localStorage.setItem(widthKey('files'), '400');
    await act(async () =>
      dock.dom.window.dispatchEvent(new dock.dom.window.StorageEvent('storage', { key: widthKey('files') }))
    );
    assert.deepEqual(widths(), ['700px', '400px', '700px']);
  } finally {
    await act(async () => dock.root.unmount());
    dock.restore();
  }
});

test('a diff stacked over the list has the width of the diff, and its edge sets that', async () => {
  // A 600px cell: too narrow for the pair, so the diff is all the dock shows, over the conversation.
  const dock = mountResizableDock({ cellWidth: 600 });
  try {
    const entry = { open: true, view: 'source-control', surface: 'diff', diff: diffA };
    await act(async () => dock.root.render(React.createElement(PaneSideDock, resizableDockProps(entry))));
    assert.equal(dock.renderedWidth(), '500px');
    await dock.down(1000);
    await dock.move(1050);
    assert.equal(dock.renderedWidth(), '450px');
    await dock.up(1050);
    assert.deepEqual([dock.stored(DIFF_WIDTH_KEY), dock.stored(PANEL_WIDTH_KEY)], ['450', null]);
  } finally {
    await act(async () => dock.root.unmount());
    dock.restore();
  }
});

test('a default wider than 500 gives way beside a diff before the pair covers the conversation; a width the user set does not', async () => {
  const entry = { open: true, view: 'visualize', surface: 'diff', diff: diffA };
  const layoutAt = async (cellWidth, stored = {}) => {
    const dock = mountResizableDock({ cellWidth, stored });
    try {
      await act(async () => dock.root.render(dockOf(entry)));
      const diff = document.querySelector('.pane-dock-diff-column').style.getPropertyValue('--pane-dock-diff-width');
      return [document.querySelector('.pane-side-dock').dataset.overlay, dock.renderedWidth(), diff];
    } finally {
      await act(async () => dock.root.unmount());
      dock.restore();
    }
  };
  // The conversation's floor and the sheet's frame take 364px of the cell.
  assert.deepEqual(await layoutAt(364 + 1140), ['false', '640px', '500px']);
  assert.deepEqual(await layoutAt(364 + 1050), ['false', '550px', '500px']);
  assert.deepEqual(await layoutAt(364 + 1000), ['false', '500px', '500px']);
  assert.equal((await layoutAt(364 + 999))[0], 'true');
  assert.equal((await layoutAt(364 + 1050, { [widthKey('visualize')]: 600 }))[0], 'true');
});

/** Visualize beside a 500px diff in a cell where its 640 default gives way to 576. */
async function mountPairBelowDefault(stored = {}) {
  const dock = mountResizableDock({ cellWidth: 364 + 1076, stored });
  const entry = { open: true, view: 'visualize', surface: 'diff', diff: diffA };
  await act(async () => dock.root.render(dockOf(entry)));
  const shown = () => [document.querySelector('.pane-side-dock').dataset.overlay, dock.renderedWidth()];
  return { ...dock, shown };
}

test('the keys take the panel beside a diff past its default width, one step at a time', async () => {
  const dock = await mountPairBelowDefault();
  try {
    assert.deepEqual(dock.shown(), ['false', '576px']);
    for (const width of [592, 608, 624, 640, 656]) {
      await dock.press('ArrowLeft');
      assert.deepEqual(dock.shown(), ['true', `${width}px`]);
      assert.equal(dock.stored(widthKey('visualize')), String(width));
    }
    for (const width of [640, 624, 608, 592]) {
      await dock.press('ArrowRight');
      assert.deepEqual(dock.shown(), ['true', `${width}px`]);
    }
    await dock.press('ArrowRight');
    assert.deepEqual(dock.shown(), ['false', '576px']);
  } finally {
    await act(async () => dock.root.unmount());
    dock.restore();
  }
});

test('a drag of the panel beside a diff runs across its default width and may end on it', async () => {
  const key = widthKey('visualize');
  for (const [stored, start] of [
    [{}, 576],
    [{ [key]: 640 }, 640],
  ]) {
    const dock = await mountPairBelowDefault(stored);
    try {
      assert.deepEqual(dock.shown(), [String(start === 640), `${start}px`]);
      await dock.down(1000);
      for (const width of [639, 640, 641, 640, 630]) {
        await dock.move(1000 + start - width);
        await act(() => new Promise((resolve) => requestAnimationFrame(resolve)));
        assert.deepEqual(dock.shown(), ['true', `${width}px`]);
      }
      await dock.up(1000 + start - 630);
      await dock.down(1000);
      await dock.move(990);
      await dock.up(990);
      assert.deepEqual(dock.shown(), ['true', '640px'], 'released at the default');
      assert.equal(dock.stored(key), '640');
    } finally {
      await act(async () => dock.root.unmount());
      dock.restore();
    }
  }
});

test('a double click on the edge makes the width the default again, also over the former shared one and after a restart', async () => {
  const SHARED = 'mixdog.desktop.pane-side-dock-width.v2';
  const key = widthKey('visualize');
  const kept = { [SHARED]: 640 };
  for (const restarted of [false, true]) {
    const dock = await mountPairBelowDefault(kept);
    try {
      if (!restarted) {
        assert.deepEqual(dock.shown(), ['true', '640px'], 'the shared width was set by the user');
        await dock.doubleClick();
        kept[key] = dock.stored(key);
      }
      assert.deepEqual(dock.shown(), ['false', '576px']);
    } finally {
      await act(async () => dock.root.unmount());
      dock.restore();
    }
  }
});

test('panel resize (rendered): Escape cancels the drag and restores the size it started at', async () => {
  const dock = mountResizableDock({ stored: { [PANEL_WIDTH_KEY]: 500 }, cellWidth: 2_000 });
  try {
    const open = { ...closed(), open: true };
    await act(async () => dock.root.render(React.createElement(PaneSideDock, resizableDockProps(open))));
    await dock.down(1000);
    await dock.move(1100);
    assert.equal(dock.renderedWidth(), '400px', 'preview applies');
    await dock.escape();
    assert.equal(dock.renderedWidth(), '500px');
    assert.equal(dock.stored(PANEL_WIDTH_KEY), '500', 'cancel never persists');
  } finally {
    await act(async () => dock.root.unmount());
    dock.restore();
  }
});

test('panel resize (rendered): cancel restores the stored preference, not the constrained rendered width', async () => {
  // room = 764 - 360 (workspace floor) - 4 (sheet frame) = 400 < the stored 500.
  const dock = mountResizableDock({ stored: { [PANEL_WIDTH_KEY]: 500 }, cellWidth: 764 });
  try {
    const open = { ...closed(), open: true };
    await act(async () => dock.root.render(React.createElement(PaneSideDock, resizableDockProps(open))));
    assert.equal(dock.renderedWidth(), '400px', 'rendered width is constrained by the cell');
    await dock.down(1000);
    await dock.move(1100);
    assert.equal(dock.renderedWidth(), '300px', 'preview applies');
    await dock.cancel();
    assert.equal(dock.renderedWidth(), '400px');
    assert.equal(dock.stored(PANEL_WIDTH_KEY), '500', 'cancel never persists');
    // Widen the cell (re-measured on reopen): the restored preference is the
    // stored 500, not the 400 that was rendered when the gesture began.
    dock.setCellWidth(2_000);
    await act(async () => dock.root.render(React.createElement(PaneSideDock, resizableDockProps(closed()))));
    await act(async () => dock.root.render(React.createElement(PaneSideDock, resizableDockProps(open))));
    assert.equal(dock.renderedWidth(), '500px');
  } finally {
    await act(async () => dock.root.unmount());
    dock.restore();
  }
});

test('a 1160 stored width in a narrow window still leaves the conversation its floor', async () => {
  // room = 764 - 360 (workspace floor) - 4 (sheet frame) = 400.
  const dock = mountResizableDock({ stored: { [PANEL_WIDTH_KEY]: 1160 }, cellWidth: 764 });
  try {
    const open = { ...closed(), open: true };
    await act(async () => dock.root.render(React.createElement(PaneSideDock, resizableDockProps(open))));
    assert.equal(dock.renderedWidth(), '400px');
  } finally {
    await act(async () => dock.root.unmount());
    dock.restore();
  }
});

// Module-level so its identity is stable; holds an unsaved buffer in state.
function DirtyFileStub({ rel, active, side }) {
  const [edits, setEdits] = React.useState(0);
  React.useEffect(() => {
    side.onChrome({
      editable: true,
      dirty: edits > 0,
      saving: false,
      save() {},
      reveal() {},
      cursor: { short: 'Ln 1, Col 1', label: 'Ln 1, Col 1', onGoto() {} },
    });
  }, [side.onChrome, edits]);
  return React.createElement(
    'div',
    { 'data-testid': `editor-${rel}`, 'data-active': active ? 'true' : 'false', 'data-edits': String(edits) },
    React.createElement('button', {
      type: 'button',
      'data-testid': `edit-${rel}`,
      onClick: () => setEdits((n) => n + 1),
    }),
    React.createElement('button', { type: 'button', 'data-testid': `problems-${rel}`, onClick: side.onShowProblems })
  );
}

async function mountFileSurface() {
  const { dom, restore } = installTestDom(null, {
    html: '<!doctype html><html><body><main id="root"></main></body></html>',
    expose: ['navigator', 'Element', 'HTMLElement', 'Node', 'MouseEvent'],
  });
  dom.window.requestAnimationFrame = (callback) => {
    callback(16);
    return 1;
  };
  dom.window.cancelAnimationFrame = () => {};
  const Icon = () => React.createElement('span');
  let entry = withPaneDockFileOpened(closed(), fileLink, 1, { now: 1 });
  entry = withPaneDockFileOpened(entry, { project: 'C:/p', rel: 'src/b.ts' }, 2, { now: 2 });
  const props = (next) => ({
    leafId: 'pane-1',
    groups: [['source-control']],
    descriptors: new Map([['source-control', { id: 'source-control', label: 'Source Control', icon: Icon }]]),
    focused: true,
    onSelect() {},
    onClose() {},
    onCloseDiff() {},
    onFocusPane() {},
    openFileTab() {},
    renderFileSurface: (file, active, side) => React.createElement(DirtyFileStub, { rel: file.rel, active, side }),
    renderFileProblems: (file) => React.createElement('div', { 'data-testid': 'side-problems' }, file.rel),
    renderView: () => null,
    entry: next,
  });
  const root = createRoot(document.getElementById('root'));
  const render = (next) => act(async () => root.render(withEditors(React.createElement(PaneSideDock, props(next)))));
  await render(entry);
  return {
    entry,
    render,
    editor: (rel) => document.querySelector(`[data-testid="editor-${rel}"]`),
    async unmount() {
      await act(async () => root.unmount());
      restore();
    },
  };
}

test('file surface (rendered): header → editor → problems → footer, one mounted editor per tab', async () => {
  const view = await mountFileSurface();
  try {
    await act(async () => document.querySelector('[data-testid="problems-src/b.ts"]').click());
    const card = document.querySelector('.workbench-side-surface-slot');
    assert.equal(card.dataset.surfaceActive, 'true');
    assert.deepEqual(
      [...card.children].map((child) => child.className.split(' ')[0]),
      ['dock-header-row', 'pane-side-file-body', 'side-file-status-row'],
      'header, body, footer last'
    );
    assert.ok(card.children[0].classList.contains('side-file-header'));
    const body = card.querySelector('.pane-side-file-body');
    assert.deepEqual(
      [...body.children].map((child) => child.className.split(' ')[0]),
      ['pane-side-file-editor', 'pane-side-file-problems']
    );
    assert.equal(body.querySelector('[data-testid="side-problems"]').textContent, 'src/b.ts');
    const tabs = [...body.querySelectorAll('.pane-side-file-editor > .pane-side-file-tab')];
    assert.deepEqual(
      tabs.map((tab) => tab.hidden),
      [true, false]
    );
    assert.ok(view.editor('src/b.ts').closest('.pane-side-file-tab') === tabs[1], "each editor sits in its tab's slot");
    assert.equal(view.editor('src/a.ts').dataset.active, 'false');
    assert.equal(view.editor('src/b.ts').dataset.active, 'true');
  } finally {
    await view.unmount();
  }
});

test('file surface: switching tabs or folding the dock hides a dirty editor without unmounting it', async () => {
  const view = await mountFileSurface();
  try {
    await act(async () => document.querySelector('[data-testid="edit-src/b.ts"]').click());
    const dirty = view.editor('src/b.ts');
    await view.render({ ...view.entry, activeFile: sideFileKey(fileLink) });
    assert.equal(view.editor('src/b.ts'), dirty, 'same mounted editor');
    assert.equal(dirty.dataset.edits, '1', 'unsaved buffer survives');
    assert.equal(dirty.closest('.pane-side-file-tab').hidden, true);
    assert.equal(view.editor('src/a.ts').dataset.active, 'true');
    await view.render({ ...view.entry, surface: '' });
    const hiddenCard = document.querySelector('.workbench-side-surface-slot');
    assert.equal(hiddenCard.dataset.surfaceActive, 'false');
    assert.equal(hiddenCard.getAttribute('aria-hidden'), 'true');
    assert.equal(view.editor('src/b.ts'), dirty);
    assert.equal(dirty.dataset.edits, '1');
    assert.equal(view.editor('src/b.ts').dataset.active, 'false');
  } finally {
    await view.unmount();
  }
});

// ── Phone header (behavioural) ──
const PHONE_UA = 'Mozilla/5.0 (iPhone; CPU iPhone OS 17_0 like Mac OS X) AppleWebKit/605.1.15 Mobile/15E148';

function mountPhoneDock() {
  const { dom, restore } = installTestDom(null, {
    html: '<!doctype html><html><body><main id="root"></main></body></html>',
    globals: { navigator: { userAgent: PHONE_UA, platform: 'iPhone', maxTouchPoints: 5 } },
    expose: ['Element', 'HTMLElement', 'Node', 'MutationObserver'],
  });
  dom.window.requestAnimationFrame = (callback) => {
    callback(16);
    return 1;
  };
  dom.window.cancelAnimationFrame = () => {};
  return { dom, restore, root: createRoot(document.getElementById('root')) };
}

const phoneDescriptors = () => {
  const Icon = () => React.createElement('span');
  return new Map(
    ['source-control', 'browser', 'terminal', 'pull-requests'].map((id) => [
      id,
      { id, label: id[0].toUpperCase() + id.slice(1), icon: Icon },
    ])
  );
};

function phoneDockProps(leafId, extra) {
  return {
    leafId,
    groups: [['source-control'], ['browser'], ['terminal'], ['pull-requests']],
    descriptors: phoneDescriptors(),
    onSelect() {},
    onClose() {},
    onCloseDiff() {},
    onFocusPane() {},
    openFileTab() {},
    renderView: () => null,
    entry: { ...closed(), open: true },
    ...extra,
  };
}

const headerOf = (leafId) => document.querySelector(`[data-pane-id="${leafId}"] .dock-header-row`);
async function openMore(leafId) {
  await act(async () => headerOf(leafId).querySelector('.dock-header-more').click());
  return [...document.querySelectorAll('.dock-header-menu button')];
}
const menuItem = (items, label) => items.find((button) => button.textContent === label);

test('phone header: only the focused pane drives the ⋯ switch, never a hidden pane with a draft', async () => {
  const { root, restore } = mountPhoneDock();
  const selected = [];
  const panes = (focusedLeaf) =>
    React.createElement(
      React.Fragment,
      null,
      // Pane A has a session; pane B is an unfocused New Task draft.
      React.createElement(PaneSideDock, {
        ...phoneDockProps('A', { focused: focusedLeaf === 'A', sessionBound: true }),
        onSelect: (id) => selected.push(['A', id]),
      }),
      React.createElement(PaneSideDock, {
        ...phoneDockProps('B', { focused: focusedLeaf === 'B', sessionBound: false }),
        onSelect: (id) => selected.push(['B', id]),
      })
    );
  try {
    await act(async () => root.render(panes('A')));
    let items = await openMore('A');
    assert.equal(menuItem(items, 'Terminal').disabled, false, 'the hidden draft pane must not disable Terminal');
    assert.equal(menuItem(items, 'Source-control').disabled, true, 'the showing pane is listed, not selectable');
    await act(async () => menuItem(items, 'Browser').click());
    assert.deepEqual(selected, [['A', 'browser']]);

    // Focus moves to the draft pane: the store follows it, with nothing left from A.
    await act(async () => root.render(panes('B')));
    items = await openMore('B');
    assert.equal(menuItem(items, 'Terminal').disabled, true, 'the focused draft pane disables Terminal');
    assert.equal(menuItem(items, 'Browser').disabled, true, 'session-bound views are inert in the draft');
    await act(async () => menuItem(items, 'Pull-requests').click());
    assert.deepEqual(
      selected,
      [
        ['A', 'browser'],
        ['B', 'pull-requests'],
      ],
      'the menu now acts on the focused pane B'
    );

    // No focused pane: no stale switch entries, so neither header has a ⋯.
    await act(async () => root.render(panes('none')));
    assert.equal(document.querySelectorAll('.dock-header-more').length, 0);
  } finally {
    await act(async () => root.unmount());
    restore();
  }
});

test('phone Changes panel: shared header with ⋯ switching and a × that closes the panel', async () => {
  const { root, restore } = mountPhoneDock();
  const selected = [];
  function Harness() {
    const [entry, setEntry] = React.useState({
      ...closed(),
      open: true,
      surface: 'diff',
      diff: diffA,
    });
    return React.createElement(PaneSideDock, {
      ...phoneDockProps('A', { focused: true, sessionBound: true, entry }),
      onSelect: (id) => selected.push(id),
      onClose: () => setEntry((current) => ({ ...current, open: false })),
    });
  }
  try {
    await act(async () => root.render(React.createElement(Harness)));
    const header = headerOf('A');
    assert.ok(header, 'the Changes panel draws the shared header on the phone');
    assert.equal(header.getAttribute('aria-label'), 'Changes');
    assert.equal(header.querySelector('.browser-tab-select')?.textContent, 'a.ts');
    const items = await openMore('A');
    await act(async () => menuItem(items, 'Terminal').click());
    assert.deepEqual(selected, ['terminal'], '⋯ switches the pane');
    await act(async () => headerOf('A').querySelector('.dock-header-close').click());
    assert.equal(headerOf('A'), null, '× closes the panel');
    assert.equal(document.querySelector('[data-pane-id="A"]').getAttribute('data-open'), 'false');
  } finally {
    await act(async () => root.unmount());
    restore();
  }
});

test('a paired device downloads a Git diff’s file as the pane’s conversation', async () => {
  const { dom, root, restore } = mountPhoneDock();
  const requests = [];
  dom.window.mixdogRemoteServer = 'https://relay.test';
  dom.window.mixdogDesktop = {
    fileDownloads: {
      available: () => true,
      authorize: async (request) => {
        requests.push(request);
        throw new FileDownloadError('not-linked', 'No reply links that file.');
      },
      begin: async () => assert.fail('never begins'),
      readRange: async () => assert.fail('never reads'),
      finish: async () => assert.fail('never finishes'),
      abort: async () => true,
    },
  };
  try {
    await act(async () =>
      root.render(
        React.createElement(
          DownloadSessionContext.Provider,
          { value: 'sess-1' },
          React.createElement(PaneSideDock, {
            ...phoneDockProps('A', { focused: true, sessionBound: true }),
            entry: { ...closed(), open: true, surface: 'diff', diff: diffA },
          })
        )
      )
    );
    const external = headerOf('A').querySelector('.dock-header-external');
    assert.equal(external.getAttribute('aria-label'), 'Download / Share');
    await act(async () => external.click());
    await act(async () => new Promise((resolve) => setTimeout(resolve, 0)));
    assert.deepEqual(
      requests.map((request) => request.source),
      [{ kind: 'project', sessionId: 'sess-1', relPath: 'src/a.ts' }]
    );
  } finally {
    await act(async () => root.unmount());
    delete dom.window.mixdogRemoteServer;
    restore();
  }
});

test('phone Changes view lists no Profile after the profile was shown', async () => {
  const { root, restore } = mountPhoneDock();
  const Icon = () => React.createElement('span');
  const descriptors = new Map([
    ['routines', { id: 'routines', label: 'Profile', icon: Icon }],
    ['session-diff', { id: 'session-diff', label: 'Changes', icon: Icon }],
    ['terminal', { id: 'terminal', label: 'Terminal', icon: Icon }],
  ]);
  const resetAction = [{ id: 'agent-reset', label: 'Reset conversation', icon: Icon, onSelect() {} }];
  function ProfileStub({ active }) {
    usePublishDockPanelActions('A', active, resetAction);
    return null;
  }
  const renderView = (id, active) => {
    if (id === 'routines') return React.createElement(ProfileStub, { active });
    // The Changes view draws its own shared header, as SessionDiffPane does.
    if (id === 'session-diff') {
      return React.createElement(DockHeaderRow, { left: 'Changes', ariaLabel: 'Changes', actions: [] });
    }
    return null;
  };
  const dock = (entry, groups) =>
    React.createElement(PaneSideDock, {
      ...phoneDockProps('A', { focused: true, sessionBound: true, entry, groups, descriptors, renderView }),
    });
  // A coding session's right side never holds the home thread's Profile.
  const codingGroups = [['session-diff'], ['terminal']];
  const labels = (items) => items.map((button) => button.textContent);
  try {
    // A home thread showed its Profile (its ⋯ actions are published) ...
    await act(async () =>
      root.render(dock({ ...closed('routines'), open: true }, [['routines'], ['session-diff'], ['terminal']]))
    );
    assert.ok(labels(await openMore('A')).includes('Reset conversation'));
    await act(async () => document.body.click());
    // ... then the pane's session is a coding one showing Changes.
    await act(async () => root.render(dock({ ...closed('session-diff'), open: true }, codingGroups)));
    const items = labels(await openMore('A'));
    assert.equal(items.includes('Profile'), false, 'no Profile entry in the Changes header');
    assert.equal(items.includes('Reset conversation'), false, 'no stale Profile action either');
    assert.equal(items.includes('Terminal'), true);
    await act(async () => document.body.click());
    // The changes card of a home thread opens a diff over the Profile view.
    const home = [['routines'], ['session-diff'], ['terminal']];
    await act(async () =>
      root.render(
        dock({ ...closed('routines'), open: true, surface: 'diff', diff: { ...diffA, source: 'session' } }, home)
      )
    );
    const diffItems = await openMore('A');
    assert.equal(menuItem(diffItems, 'Profile').disabled, false, 'Profile is a target, not the showing pane');
    assert.equal(menuItem(diffItems, 'Changes').disabled, true, 'Changes is the showing pane');
  } finally {
    await act(async () => root.unmount());
    restore();
  }
});

// A PNG tapped in the transcript, an attachment chip or the Changes list opens
// as a side-dock file tab while the pane's view is still Changes.
const pngFile = { project: 'C:/p', rel: 'shots/Screenshot 2025-10-18.png' };
function pngDockProps() {
  const Icon = () => React.createElement('span');
  return phoneDockProps('A', {
    focused: true,
    sessionBound: true,
    changesTab: true,
    groups: [['session-diff'], ['terminal']],
    descriptors: new Map([
      ['session-diff', { id: 'session-diff', label: 'Changes', icon: Icon }],
      ['terminal', { id: 'terminal', label: 'Terminal', icon: Icon }],
    ]),
    entry: withPaneDockFileOpened(closed('session-diff'), pngFile, 1, { now: 1 }),
    renderFileSurface: (file, _active, side) => React.createElement(SideFileStub, { rel: file.rel, side }),
  });
}

test('phone sheet: a PNG opened beside Changes is headed by its file name, Changes stays in ⋯', async () => {
  const { root, restore } = mountPhoneDock();
  try {
    await act(async () => root.render(React.createElement(PaneSideDock, pngDockProps())));
    const header = document.querySelector('[data-pane-id="A"] .side-file-header');
    assert.equal(header.querySelector('[data-side-leading-tab]'), null, 'no Changes chip ahead of the file');
    assert.deepEqual(
      [...header.querySelectorAll('[role="tab"]')].map((tab) => tab.textContent),
      ['Screenshot 2025-10-18.png']
    );
    assert.equal(header.querySelector('.dock-header-left').textContent, 'Screenshot 2025-10-18.png');
    // The way back to Changes is the shared pane switch.
    const items = await openMore('A');
    assert.equal(menuItem(items, 'Changes').disabled, false);
  } finally {
    await act(async () => root.unmount());
    restore();
  }
});

test("a New Task's pane draws the session panel as a session's does, and its first message keeps it", async () => {
  const { restore } = installTestDom(null, {
    html: '<!doctype html><html><body><main id="root"></main></body></html>',
    expose: ['navigator', 'Element', 'HTMLElement', 'Node'],
  });
  const { renderPaneSideDockView } = await import('./app-shell-side-dock.tsx');
  const Icon = () => React.createElement('span');
  const context = {
    paneWorkspace: { focusLeaf() {} },
    paneSideDocks: { entryFor: () => closed() },
    sessionSurfaces: {
      sessionSideSurfaces: new Map(),
      sessionDiffs: new Map(),
      sessionPanelViews: new Map(),
      sessionSurfaceSources: new Map(),
      panelViewFronts: new Set(),
      terminalSurfaces: { prewarm() {} },
    },
    workbenchSideLayout: { layout: { left: [], right: [['source-control']] } },
    sideViewDescriptors: new Map([['source-control', { id: 'source-control', label: 'Source Control', icon: Icon }]]),
    paneProjectPathFor: () => '',
    renderRightView: () => null,
  };
  const pane = (selection) =>
    renderPaneSideDockView({ id: 'pane-draft', activeKey: navigationKey(selection), tabs: [selection] }, true, context);
  const { sessionRailSlot } = await import('./session-rail-layout.ts');
  const cell = document.getElementById('root');
  const root = createRoot(cell);
  try {
    await act(async () => root.render(pane({ kind: 'new', draftId: 'd1' })));
    assert.ok(document.querySelector('.pane-side-dock'), 'the pane dock is drawn');
    const card = document.querySelector('.session-rail');
    assert.ok(card, "the draft's panel");
    const slot = sessionRailSlot('pane-draft');
    assert.deepEqual([slot.sessionId, slot.draftId], ['', 'd1'], "only the draft's conversation draws in it");
    assert.equal(slot.element, card.querySelector('.session-rail-body'));
    const width = card.style.width;
    const reserve = cell.style.getPropertyValue('--session-rail-reserve');
    assert.notEqual(reserve, '');
    // The first message makes the tab the session's: the same panel, as wide, with the same reserve.
    await act(async () => root.render(pane({ kind: 'session', id: 's1' })));
    assert.equal(document.querySelector('.session-rail'), card, 'the same element');
    assert.equal(card.style.width, width);
    assert.equal(cell.style.getPropertyValue('--session-rail-reserve'), reserve);
    const next = sessionRailSlot('pane-draft');
    assert.deepEqual([next.sessionId, next.draftId], ['s1', ''], "now the session's");
    assert.equal(next.element, slot.element);
  } finally {
    await act(async () => root.unmount());
    restore();
  }
});

test('attached files open in the panel of a New Task without a project, on the folder they were asked for', async () => {
  const { restore } = installTestDom(null, {
    html: '<!doctype html><html><body><main id="root"></main></body></html>',
    expose: ['navigator', 'Element', 'HTMLElement', 'Node'],
  });
  const { renderPaneSideDockView } = await import('./app-shell-side-dock.tsx');
  const Icon = () => React.createElement('span');
  let folder = null;
  const context = {
    paneWorkspace: { focusLeaf() {} },
    paneSideDocks: { entryFor: () => closed() },
    sessionSurfaces: {
      sessionSideSurfaces: new Map(),
      sessionDiffs: new Map(),
      sessionPanelViews: new Map(),
      sessionSurfaceSources: new Map(),
      panelViewFronts: new Set(),
      terminalSurfaces: { prewarm() {} },
    },
    sideViewPlaces: { revealedFolder: () => folder },
    workbenchSideLayout: { layout: { left: [], right: [['source-control']], panel: ['files'] } },
    sideViewDescriptors: new Map([['source-control', { id: 'source-control', label: 'Source Control', icon: Icon }]]),
    paneProjectPathFor: () => '',
    renderRightView: () => null,
  };
  const parts = () => {
    const selection = { kind: 'new', draftId: 'd1' };
    const leaf = { id: 'pane-draft', activeKey: navigationKey(selection), tabs: [selection] };
    const dock = renderPaneSideDockView(leaf, true, context).props.children(context.sideViewDescriptors);
    return dock.props.panelParts.map(({ id }) => id);
  };
  try {
    assert.deepEqual(parts(), [], 'nothing to show yet');
    folder = { project: 'C:/p', rel: '', nonce: 1 };
    assert.deepEqual(parts(), ['files']);
  } finally {
    restore();
  }
});

/** A pane as the app draws it: its tab strip's trailing buttons and its dock with the session panel; with
 *  `composer`, its conversation's composer, whose island goes where the composer dock sends it
 *  (sessionRailPlace: the panel takes it while it draws in this conversation's pane). */
async function stripAndPanel(
  selection,
  {
    entry = closed(),
    closePaneRightRegion = () => {},
    composer = false,
    layout = { left: [], right: [['source-control']] },
  } = {}
) {
  const { renderPaneSideDockView, renderPaneDockStripTrailing } = await import('./app-shell-side-dock.tsx');
  const { ComposerDock } = await import('./ComposerDock.tsx');
  const { sessionRailPlace, useSessionRailSlot } = await import('./session-rail-layout.ts');
  const Icon = () => React.createElement('span');
  const leaf = { id: 'pane-strip', activeKey: navigationKey(selection), tabs: [selection] };
  function Conversation() {
    const place = sessionRailPlace(useSessionRailSlot(leaf.id), {
      sessionId: selection.id ?? '',
      draftId: selection.draftId ?? '',
      onScreen: true,
      handOver: null,
    });
    return React.createElement(
      ComposerDock,
      {
        sessionId: selection.id ?? '',
        goalSubmissionId: '',
        goalIsland: React.createElement('span', { className: 'probe-goal' }, 'goal'),
        showProjectSelector: false,
        reviewItems: [],
        reviewActive: false,
        reviewBusy: false,
        reviewSessionId: selection.id ?? '',
        reviewCwd: 'C:/work/app',
        hiddenInPanel: place.taken ? [] : null,
      },
      React.createElement('form', { className: 'composer' })
    );
  }
  const context = {
    paneWorkspace: { focusLeaf() {} },
    paneSideDocks: { entryFor: () => entry },
    sessionSurfaces: {
      sessionSideSurfaces: new Map(),
      sessionDiffs: new Map(),
      sessionPanelViews: new Map(),
      sessionSurfaceSources: new Map(),
      panelViewFronts: new Set(),
      // An open dock mounts the session's browser and terminal slots; their bodies are not drawn here.
      terminalSurfaces: { prewarm() {}, registerSlot() {}, unregisterSlot() {}, refresh() {} },
      browserSurfaces: { registerSlot() {}, unregisterSlot() {}, refresh() {} },
    },
    workbenchSideLayout: { layout },
    sideViewDescriptors: new Map([['source-control', { id: 'source-control', label: 'Source Control', icon: Icon }]]),
    paneProjectPathFor: () => '',
    renderRightView: () => null,
    selectWorkbenchSideView() {},
    closePaneRightRegion,
    focusLeaf() {},
    focusedLeafId: leaf.id,
  };
  return React.createElement(
    React.Fragment,
    null,
    React.createElement('div', { className: 'workspace-tabs-trailing' }, renderPaneDockStripTrailing(leaf, context)),
    composer && React.createElement(Conversation),
    renderPaneSideDockView(leaf, true, context)
  );
}

test('a dock at the side covering the session panel: the toggle reads Show, and pressing it folds the dock and puts the panel in the island’s place; off, the island is back', async () => {
  const { setSessionPanelShown, getSessionPanelShown } = await import('./side-panel-preferences.ts');
  const { resetSessionRailWidth } = await import('./session-rail-layout.ts');
  const selection = { kind: 'session', id: 's-cover' };
  const toggle = () => document.querySelector('.workspace-tabs-trailing [data-view="session-panel"]');
  const panel = () => Boolean(document.querySelector('.session-rail:not([hidden])'));
  const island = () => Boolean(document.querySelector('.probe-goal'));
  const seen = () => ({
    label: toggle().getAttribute('aria-label'),
    pressed: toggle().getAttribute('aria-pressed'),
    panel: panel(),
    island: island(),
  });
  const SHOWN = { label: 'Close side panel', pressed: 'true', panel: true, island: false };
  const COVERED = { label: 'Open side panel', pressed: 'false', panel: false, island: true };
  for (const stored of [true, false]) {
    const dock = mountResizableDock({ cellWidth: 1400 });
    // The composer island's layout reads the window's media queries.
    window.matchMedia = () => ({ matches: false, addEventListener() {}, removeEventListener() {} });
    resetSessionRailWidth();
    setSessionPanelShown(stored);
    // Source Control open at the pane's side.
    let entry = { ...closed(), open: true };
    let folds = 0;
    const render = () =>
      act(async () =>
        dock.root.render(
          await stripAndPanel(selection, {
            entry,
            composer: true,
            closePaneRightRegion: () => {
              folds++;
              entry = closed();
            },
          })
        )
      );
    try {
      await render();
      assert.deepEqual(seen(), COVERED, `stored ${stored}: covered`);
      await act(async () => toggle().click());
      await render();
      assert.equal(folds, 1, 'the covering dock folds');
      assert.equal(getSessionPanelShown(), true);
      assert.deepEqual(seen(), SHOWN, `stored ${stored}: shown`);
      await act(async () => toggle().click());
      await render();
      assert.equal(getSessionPanelShown(), false);
      assert.deepEqual(seen(), COVERED, 'off: no panel, and the composer draws the island');
      assert.equal(folds, 1, 'hiding folds nothing');
    } finally {
      setSessionPanelShown(true);
      await act(async () => dock.root.unmount());
      dock.restore();
    }
  }
});

test("on a file tab the toggle answers for the panel shown, whatever the pane's session has open in its dock", async () => {
  const { setSessionPanelShown, getSessionPanelShown } = await import('./side-panel-preferences.ts');
  const { resetSessionRailWidth } = await import('./session-rail-layout.ts');
  const toggle = () => document.querySelector('.workspace-tabs-trailing [data-view="session-panel"]');
  const layout = { left: [], right: [['session-diff'], ['browser']], panel: ['search'] };
  for (const open of [{ view: 'session-diff' }, { view: null, surface: 'browser' }]) {
    const dock = mountResizableDock({ cellWidth: 1400 });
    resetSessionRailWidth();
    setSessionPanelShown(true);
    let folds = 0;
    const options = { layout, entry: { ...closed(), open: true, ...open }, closePaneRightRegion: () => folds++ };
    const render = () =>
      act(async () => dock.root.render(await stripAndPanel({ kind: 'file', project: 'C:/p', rel: 'a.ts' }, options)));
    try {
      await render();
      assert.ok(document.querySelector('.session-rail:not([hidden])'), 'the panel is on screen');
      assert.equal(toggle().getAttribute('aria-pressed'), 'true');
      await act(async () => toggle().click());
      await render();
      assert.equal(getSessionPanelShown(), false);
      assert.equal(folds, 0);
      assert.equal(toggle().getAttribute('aria-pressed'), 'false');
    } finally {
      setSessionPanelShown(true);
      await act(async () => dock.root.unmount());
      dock.restore();
    }
  }
});

test("the strip's last toggle hides the session panel and shows it again, on a session and a draft", async () => {
  const { restore } = installTestDom(null, {
    html: '<!doctype html><html><body><main id="root"></main></body></html>',
    expose: ['navigator', 'Element', 'HTMLElement', 'Node', 'MutationObserver'],
  });
  const { getSessionPanelShown, setSessionPanelShown } = await import('./side-panel-preferences.ts');
  setSessionPanelShown(true);
  const root = createRoot(document.getElementById('root'));
  const toggle = () => document.querySelector('.workspace-tabs-trailing [data-view="session-panel"]');
  const state = () => {
    const button = toggle();
    return {
      label: button.getAttribute('aria-label'),
      tooltip: button.dataset.tooltip,
      pressed: button.getAttribute('aria-pressed'),
      icon: button.querySelector('svg').classList[1],
    };
  };
  try {
    for (const selection of [
      { kind: 'session', id: 's-hide' },
      { kind: 'new', draftId: 'd-hide' },
    ]) {
      await act(async () => root.render(await stripAndPanel(selection)));
      assert.ok(document.querySelector('.session-rail'), 'the panel');
      const button = toggle();
      assert.ok(button.classList.contains('pane-dock-toggle'), 'a button of the strip toggles’ own kind');
      assert.equal(button.parentElement.lastElementChild, button, 'at their end');
      assert.deepEqual(state(), {
        label: 'Close side panel',
        tooltip: 'Close side panel',
        pressed: 'true',
        icon: 'lucide-panel-right-close',
      });
      await act(async () => button.click());
      assert.equal(getSessionPanelShown(), false);
      assert.equal(document.querySelector('.session-rail'), null, 'the panel leaves');
      assert.deepEqual(state(), {
        label: 'Open side panel',
        tooltip: 'Open side panel',
        pressed: 'false',
        icon: 'lucide-panel-right-open',
      });
      await act(async () => toggle().click());
      assert.equal(getSessionPanelShown(), true);
      assert.ok(document.querySelector('.session-rail'), 'the panel is back');
      assert.equal(state().label, 'Close side panel');
    }
  } finally {
    setSessionPanelShown(true);
    await act(async () => root.unmount());
    restore();
  }
});

test("a pane too narrow for the session panel beside the conversation hides it: the conversation keeps its width and the composer its island, and the strip's toggle cannot show it", async () => {
  const { setSessionPanelShown, getSessionPanelShown } = await import('./side-panel-preferences.ts');
  const { resetSessionRailWidth, SESSION_RAIL_GAP, SESSION_RAIL_MIN_WIDTH } = await import('./session-rail-layout.ts');
  const { DESKTOP_WORKSPACE_MIN_WIDTH } = await import('../shared/window-layout.ts');
  // The narrowest pane that holds the conversation at its floor beside the panel at its minimum.
  const beside = DESKTOP_WORKSPACE_MIN_WIDTH + SESSION_RAIL_GAP + SESSION_RAIL_MIN_WIDTH;
  const toggle = () => document.querySelector('.workspace-tabs-trailing [data-view="session-panel"]');
  const panel = () => Boolean(document.querySelector('.session-rail:not([hidden])'));
  const reserve = () => document.getElementById('root').style.getPropertyValue('--session-rail-reserve');
  const island = () => Boolean(document.querySelector('.probe-goal'));
  // 900px and 400px windows (the window's least width) leave panes of about these widths.
  for (const cellWidth of [beside - 1, 596, 352]) {
    const dock = mountResizableDock({ cellWidth });
    window.matchMedia = () => ({ matches: false, addEventListener() {}, removeEventListener() {} });
    resetSessionRailWidth();
    setSessionPanelShown(true);
    const render = () =>
      act(async () =>
        dock.root.render(await stripAndPanel({ kind: 'session', id: `s-${cellWidth}` }, { composer: true }))
      );
    try {
      await render();
      assert.equal(panel(), false, `${cellWidth}px: no panel over the conversation`);
      assert.equal(reserve(), '', `${cellWidth}px: the conversation gives up nothing`);
      assert.equal(island(), true, `${cellWidth}px: the composer keeps its island`);
      assert.equal(toggle().getAttribute('aria-pressed'), 'false');
      assert.equal(toggle().getAttribute('aria-disabled'), 'true', `${cellWidth}px: the toggle cannot show it`);
      assert.equal(toggle().dataset.tooltip, 'Open side panel');
      await act(async () => toggle().click());
      await render();
      assert.equal(getSessionPanelShown(), true, `${cellWidth}px: the preference stays`);
      assert.equal(panel(), false);
    } finally {
      setSessionPanelShown(true);
      await act(async () => dock.root.unmount());
      dock.restore();
    }
  }
  // From that width the panel stands beside the conversation, and its toggle hides and shows it.
  const dock = mountResizableDock({ cellWidth: beside });
  resetSessionRailWidth();
  setSessionPanelShown(true);
  try {
    await act(async () => dock.root.render(await stripAndPanel({ kind: 'session', id: 's-beside' })));
    assert.equal(panel(), true, `${beside}px: beside`);
    assert.equal(reserve(), `${SESSION_RAIL_MIN_WIDTH + SESSION_RAIL_GAP}px`);
    assert.equal(toggle().getAttribute('aria-pressed'), 'true');
    assert.equal(toggle().getAttribute('aria-disabled'), null, `${beside}px: the toggle is offered`);
    await act(async () => toggle().click());
    assert.equal(getSessionPanelShown(), false);
    assert.equal(panel(), false, `${beside}px: hidden`);
    await act(async () => toggle().click());
    assert.equal(getSessionPanelShown(), true);
    assert.equal(panel(), true, `${beside}px: shown again`);
  } finally {
    setSessionPanelShown(true);
    await act(async () => dock.root.unmount());
    dock.restore();
  }
});

test('the session panel stands beside the conversation only while the conversation keeps its floor, and the dock keeps its ladder', async () => {
  const { paneDockRailLayout } = await import('./pane-side-dock.tsx');
  const {
    PANE_SIDE_DOCK_DEFAULT_WIDTH,
    PANE_SIDE_DOCK_MIN_WIDTH,
    PANE_SIDE_DOCK_SHEET_FRAME_WIDTH,
    PANE_SIDE_OVERLAY_INSET,
  } = await import('./pane-side-dock-model.ts');
  const { SESSION_RAIL_GAP, SESSION_RAIL_MIN_WIDTH } = await import('./session-rail-layout.ts');
  const { DESKTOP_WORKSPACE_MIN_WIDTH } = await import('../shared/window-layout.ts');
  const besideFrom = DESKTOP_WORKSPACE_MIN_WIDTH + PANE_SIDE_DOCK_SHEET_FRAME_WIDTH + PANE_SIDE_DOCK_MIN_WIDTH;
  const overlayFrom = PANE_SIDE_OVERLAY_INSET + PANE_SIDE_DOCK_MIN_WIDTH;
  const expected = (cellWidth) => {
    if (cellWidth >= besideFrom) return 'beside';
    return cellWidth >= overlayFrom ? 'overlay' : 'full';
  };
  const railFrom = DESKTOP_WORKSPACE_MIN_WIDTH + SESSION_RAIL_GAP + SESSION_RAIL_MIN_WIDTH;
  for (const width of [PANE_SIDE_DOCK_DEFAULT_WIDTH, PANE_SIDE_DOCK_MIN_WIDTH]) {
    const layout = (cellWidth, openNow, sessionSurfaceShowing) =>
      paneDockRailLayout({
        cellWidth,
        bottom: false,
        sheetFrame: PANE_SIDE_DOCK_SHEET_FRAME_WIDTH,
        rail: width,
        dock: {
          openNow,
          mobileSheet: false,
          diffShowing: false,
          sessionSurfaceShowing,
          sessionMin: PANE_SIDE_DOCK_MIN_WIDTH,
          sessionPref: width,
          panelPref: width,
          diffPref: width,
        },
      });
    for (let cellWidth = 200; cellWidth <= 1400; cellWidth += 1) {
      const label = `${width}px wide in a ${cellWidth}px pane`;
      const rail = layout(cellWidth, false, false).rail;
      assert.equal(rail.width > 0, cellWidth >= railFrom, `${label}: the session panel shown`);
      if (rail.width > 0) {
        assert.equal(rail.reserve, rail.width + SESSION_RAIL_GAP, `${label}: the conversation gives up its band`);
        assert.ok(
          cellWidth - rail.reserve >= DESKTOP_WORKSPACE_MIN_WIDTH,
          `${label}: the conversation keeps its floor`
        );
      } else {
        assert.equal(rail.reserve, 0, `${label}: the conversation gives up nothing`);
      }
      // Browser, terminal and visualize (a session surface) and the panel views.
      for (const surface of [true, false]) {
        const { overlay, baseAsideWidth } = layout(cellWidth, true, surface).dock;
        let dock = 'beside';
        if (overlay) dock = baseAsideWidth === cellWidth ? 'full' : 'overlay';
        assert.equal(dock, expected(cellWidth), `${label}: the dock${surface ? "'s session surface" : ''}`);
      }
    }
  }
});

test("a dock open at the pane's side covers the session panel, whose composer keeps the island; closing it or a dock below brings the panel back", async () => {
  const { resetSessionRailWidth, sessionRailPlace, sessionRailSlot } = await import('./session-rail-layout.ts');
  const { setSessionPanelShown, setSidePanelPosition } = await import('./side-panel-preferences.ts');
  const dock = mountResizableDock({ cellWidth: 1400 });
  resetSessionRailWidth();
  setSessionPanelShown(true);
  const render = (entry) =>
    act(async () =>
      dock.root.render(React.createElement(PaneSideDock, { ...resizableDockProps(entry), sessionId: 's1' }))
    );
  const panel = () => document.querySelector('.session-rail:not([hidden])');
  const taken = () =>
    sessionRailPlace(sessionRailSlot('pane-1'), { sessionId: 's1', onScreen: true, handOver: null }).taken;
  try {
    await render(closed());
    assert.ok(panel(), 'no dock: the panel');
    assert.equal(taken(), true, 'its slot takes the composer island');
    await render({ ...closed(), open: true });
    assert.equal(panel(), null, 'a dock at the side: no panel');
    assert.equal(taken(), false, 'the composer keeps its island');
    assert.equal(document.getElementById('root').style.getPropertyValue('--session-rail-reserve'), '');
    await render(closed());
    assert.ok(panel(), 'closed: back');
    assert.equal(taken(), true);
    await act(async () => setSidePanelPosition('bottom'));
    await render({ ...closed(), open: true });
    assert.ok(panel(), 'a dock below covers nothing');
  } finally {
    setSidePanelPosition('right');
    await act(async () => dock.root.unmount());
    dock.restore();
  }
});

test('the session panel a dock at the side covered comes back as its reader left it: the rows drawn in it, scrolled where they were', async () => {
  const { createPortal } = await import('react-dom');
  const { resetSessionRailWidth, sessionRailPlace, useSessionRailSlot } = await import('./session-rail-layout.ts');
  const { setSessionPanelShown } = await import('./side-panel-preferences.ts');
  const dock = mountResizableDock({ cellWidth: 1400 });
  resetSessionRailWidth();
  setSessionPanelShown(true);
  // The pane's conversation draws its rows into the panel it is offered (conversation-pane-composer-dock.tsx).
  function Conversation() {
    const { host, taken } = sessionRailPlace(useSessionRailSlot('pane-1'), {
      sessionId: 's1',
      onScreen: true,
      handOver: null,
    });
    return React.createElement(
      React.Fragment,
      null,
      React.createElement('div', { className: 'probe-island', hidden: taken }),
      host && createPortal(React.createElement('div', { className: 'probe-rows' }), host)
    );
  }
  const render = (entry) =>
    act(async () =>
      dock.root.render(
        React.createElement(
          React.Fragment,
          null,
          React.createElement(PaneSideDock, { ...resizableDockProps(entry), sessionId: 's1' }),
          React.createElement(Conversation)
        )
      )
    );
  const body = () => document.querySelector('.session-rail:not([hidden]) > .session-rail-body');
  const island = () => !document.querySelector('.probe-island').hidden;
  try {
    await render(closed());
    const rows = body().querySelector('.probe-rows');
    assert.ok(rows, "the conversation's rows are in the panel");
    body().scrollTop = 240;
    for (const surface of ['', 'browser', 'terminal']) {
      const label = surface || 'a panel view';
      await render({ ...closed(), open: true, surface });
      assert.equal(body(), null, `${label} covers the panel`);
      assert.equal(island(), true, `${label}: the composer keeps its island`);
      await render(closed());
      assert.equal(island(), false, `${label} closed: the panel takes the island again`);
      assert.equal(body().querySelector('.probe-rows'), rows, `${label} closed: the same rows`);
      assert.equal(body().scrollTop, 240, `${label} closed: where the reader left them`);
    }
  } finally {
    await act(async () => dock.root.unmount());
    dock.restore();
  }
});

test("a sub-agent's conversation a side file covers is not shown until the file closes; the Changes list under its stacked diff stays shown", async () => {
  const Icon = () => React.createElement('span');
  const dock = mountResizableDock({ cellWidth: 1400 });
  const shown = new Map();
  const render = (entry) =>
    act(async () =>
      dock.root.render(
        withEditors(
          React.createElement(PaneSideDock, {
            ...resizableDockProps(entry, [['agent-session'], ['session-diff'], ['terminal']]),
            descriptors: new Map([
              ['agent-session', { id: 'agent-session', label: 'Agent', icon: Icon }],
              ['session-diff', { id: 'session-diff', label: 'Changes', icon: Icon }],
            ]),
            renderFileSurface: (file) => React.createElement('div', { 'data-testid': `file-${file.rel}` }),
            renderView: (id, active) => {
              shown.set(id, active);
              return React.createElement('div', { 'data-testid': `view-${id}` });
            },
          })
        )
      )
    );
  try {
    const agent = { open: true, view: 'agent-session', surface: '', diff: null };
    await render(agent);
    assert.equal(shown.get('agent-session'), true, 'the sub-agent is shown');
    await render(withPaneDockFileOpened(agent, fileLink, 1, { now: 1 }));
    assert.ok(document.querySelector('[data-testid="file-src/a.ts"]'), 'a side file covers it');
    assert.equal(shown.get('agent-session'), false, 'covered: not shown');
    await render(agent);
    assert.equal(shown.get('agent-session'), true, 'the file closed: shown again');
    await render(withPaneDockFileOpened({ ...agent, view: 'session-diff' }, fileLink, 1, { now: 1 }));
    assert.equal(shown.get('session-diff'), true, 'Changes keeps what it shows under a surface');
  } finally {
    await act(async () => dock.root.unmount());
    dock.restore();
  }
});

test('the phone strip has no session panel toggle', async () => {
  const { root, restore } = mountPhoneDock();
  const { setSessionPanelShown } = await import('./side-panel-preferences.ts');
  try {
    for (const shown of [true, false]) {
      setSessionPanelShown(shown);
      await act(async () => root.render(await stripAndPanel({ kind: 'session', id: `s-phone-${shown}` })));
      assert.ok(document.querySelector('.workspace-tabs-trailing .pane-dock-toggle'), 'the strip has its toggles');
      assert.equal(document.querySelector('[data-view="session-panel"]'), null, `shown: ${shown}`);
      assert.equal(document.querySelector('.session-rail'), null, `no panel on the phone (shown: ${shown})`);
    }
  } finally {
    setSessionPanelShown(true);
    await act(async () => root.unmount());
    restore();
  }
});

// What a new pane's first frame paints: read once the first commit's task, with the renders its layout effects asked
// for, is done (not under act, which flushes the passive effects too).
async function firstFrame(cellWidth, props, read) {
  const dock = mountResizableDock({ cellWidth });
  const { resetSessionRailWidth } = await import('./session-rail-layout.ts');
  resetSessionRailWidth();
  const cell = document.getElementById('root');
  const frames = [];
  function FirstFrame(shown) {
    React.useLayoutEffect(() => {
      queueMicrotask(() => frames.push(read(cell)));
    }, []);
    return React.createElement(PaneSideDock, shown);
  }
  const actEnvironment = globalThis.IS_REACT_ACT_ENVIRONMENT;
  globalThis.IS_REACT_ACT_ENVIRONMENT = false;
  try {
    dock.root.render(React.createElement(FirstFrame, props));
    while (!frames.length) await new Promise((resolve) => setImmediate(resolve));
    // Rendered again under act, the pane runs its passive effects and every render they ask for.
    globalThis.IS_REACT_ACT_ENVIRONMENT = true;
    await act(async () => dock.root.render(React.createElement(FirstFrame, props)));
    return { frames, settled: read(cell) };
  } finally {
    globalThis.IS_REACT_ACT_ENVIRONMENT = actEnvironment;
    await act(async () => dock.root.unmount());
    dock.restore();
  }
}

test("a new pane's first painted frame has the dock and the session panel laid out for the measured cell", async () => {
  // 500px: no room for the dock beside the conversation, so it floats over it.
  const overlay = await firstFrame(
    500,
    resizableDockProps({ ...closed(), open: true }),
    (cell) => cell.querySelector('.pane-side-dock').dataset.overlay
  );
  assert.deepEqual(overlay, { frames: ['true'], settled: 'true' });
  // 1,300px: a 300px panel, whose 308px band the conversation gives up.
  const rail = await firstFrame(1300, { ...resizableDockProps(closed()), sessionId: 's1' }, (cell) =>
    cell.style.getPropertyValue('--session-rail-reserve')
  );
  assert.deepEqual(rail, { frames: ['308px'], settled: '308px' });
});

test('panel resize (rendered): a touch drag on the handle previews, toggles data-resizing, and commits like the mouse', async () => {
  const dock = mountResizableDock({ stored: { [PANEL_WIDTH_KEY]: 400 }, pointerType: 'touch' });
  try {
    const panel = { ...closed(), open: true };
    await act(async () => dock.root.render(React.createElement(PaneSideDock, resizableDockProps(panel))));
    await dock.down(1000);
    assert.equal(
      document.documentElement.dataset.resizing,
      'true',
      'active drag marks root for transition suppression'
    );
    await dock.move(920);
    assert.equal(dock.renderedWidth(), '480px', 'the finger drags the edge live');
    assert.equal(dock.stored(PANEL_WIDTH_KEY), '400', 'preview never persists');
    await dock.up(920);
    assert.equal(document.documentElement.dataset.resizing, undefined, 'releasing drag clears root marker');
    assert.equal(dock.stored(PANEL_WIDTH_KEY), '480', 'lifting the finger commits');
  } finally {
    await act(async () => dock.root.unmount());
    dock.restore();
  }
});

test('agent-session side panel enforces the main workspace minimum horizontal width (360px)', async () => {
  const { PANE_SIDE_DOCK_AGENT_SESSION_MIN_WIDTH } = await import('./pane-side-dock-model.ts');
  const { DESKTOP_WORKSPACE_MIN_WIDTH } = await import('../shared/window-layout.ts');
  assert.equal(PANE_SIDE_DOCK_AGENT_SESSION_MIN_WIDTH, DESKTOP_WORKSPACE_MIN_WIDTH);
  const dock = mountResizableDock({ cellWidth: 1400, stored: { [widthKey('agent-session')]: 300 } });
  try {
    const entry = { open: true, view: 'agent-session', surface: '', diff: null };
    await act(async () =>
      dock.root.render(
        React.createElement(PaneSideDock, resizableDockProps(entry, [['agent-session'], ['source-control']]))
      )
    );
    assert.equal(dock.renderedWidth(), `${DESKTOP_WORKSPACE_MIN_WIDTH}px`, 'agent session panel clamps up to 360px');
    await dock.down(1000);
    await dock.move(1150);
    assert.equal(dock.renderedWidth(), `${DESKTOP_WORKSPACE_MIN_WIDTH}px`, 'dragging narrower stops at 360px');
    await dock.up(1150);
  } finally {
    await act(async () => dock.root.unmount());
    dock.restore();
  }
});

test('paired diff dock drag across inline/overlay boundary previews overlay and both column widths coherently', async () => {
  // Cell 1200px, room = 1200 - 360 - 4 = 836px. Start inline with panel=400, diff=400 (sum 800 <= 836).
  const dock = mountResizableDock({
    cellWidth: 1200,
    stored: { [PANEL_WIDTH_KEY]: 400, 'mixdog.desktop.pane-side-dock-diff-width.v1': 400 },
  });
  try {
    const entry = { open: true, view: 'source-control', surface: 'diff', diff: diffA };
    await act(async () => dock.root.render(React.createElement(PaneSideDock, resizableDockProps(entry))));
    const host = document.querySelector('.pane-side-dock');
    const diffCol = document.querySelector('.pane-dock-diff-column');
    assert.equal(host.dataset.overlay, 'false', 'starts inline while panel+diff fits beside conversation');
    // Drag panel handle left by 100px -> panel desired 500, sum 900 > 836 -> crosses into overlay.
    await dock.down(1000);
    await dock.move(900);
    assert.equal(host.dataset.overlay, 'true', 'crossing inline floor flips data-overlay during drag preview');
    assert.equal(dock.renderedWidth(), '500px', 'panel width previews cleanly');
    assert.equal(diffCol.style.getPropertyValue('--pane-dock-diff-width'), '400px', 'diff column width stays coherent');
    await dock.up(900);
    assert.equal(host.dataset.overlay, 'true', 'pointerup matches preview without snapping');
    assert.equal(dock.renderedWidth(), '500px');
  } finally {
    await act(async () => dock.root.unmount());
    dock.restore();
  }
});
