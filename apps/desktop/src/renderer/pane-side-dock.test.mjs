import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import { createRoot } from 'react-dom/client';
import { installTestDom } from './test-support/test-dom.mjs';
import {
  PaneSideDock,
  normalizePaneSideDocks,
  paneDockActiveFile,
  paneDockActiveRoot,
  samePaneSideDocks,
  withPaneDockFileClosed,
  withPaneDockFileOpened,
} from './pane-side-dock.tsx';
import { sessionSideDockEntryForSession } from './session-side-surface-policy.ts';
import { sideFileKey } from './side-file-tabs.ts';
import { SideFileEditorPortals } from './side-file-editor-portals.tsx';

/** A dock as the app draws it: its file editors come from the app's one portal host. */
const withEditors = (dock) =>
  React.createElement(React.Fragment, null, dock, React.createElement(SideFileEditorPortals, { kept: () => false }));

const RIGHT = [['source-control'], ['browser'], ['terminal'], ['pull-requests']];
const diffA = { kind: 'diff', project: 'C:/p', rel: 'src/a.ts', source: 'unstaged' };
const diffB = { kind: 'diff', project: 'C:/p', rel: 'src/b.ts', source: 'staged' };
const keyOf = (diff) => `diff:${diff.project}:${diff.source}:${diff.hash || ''}:${diff.rel}`;
const closed = (view = 'source-control') => ({ open: false, view, surface: '', diff: null });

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

test('malformed stored values degrade to defaults instead of throwing', () => {
  assert.deepEqual(normalizePaneSideDocks('garbage', ['pane-1'], RIGHT, false), { 'pane-1': closed() });
  assert.deepEqual(normalizePaneSideDocks({ 'pane-1': 42 }, ['pane-1'], RIGHT, false), { 'pane-1': closed() });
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
  assert.equal(entry.activeFile, undefined);
  assert.equal(entry.surface, '');
  assert.equal(entry.open, true);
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
