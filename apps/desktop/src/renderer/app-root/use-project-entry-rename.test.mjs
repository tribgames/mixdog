import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import { createRoot } from 'react-dom/client';
import { installTestDom } from '../test-support/test-dom.mjs';

installTestDom(null, {
  html: '<!doctype html><html><body><div id="root"></div></body></html>',
  jsdom: {
    url: 'https://mixdog.test/',
  },
  expose: ['navigator', 'HTMLElement', 'Event', 'CustomEvent'],
});

const { useProjectEntryMove, useProjectEntryRename } = await import('./use-project-entry-rename.ts');
const { navigationKey } = await import('../text-format.ts');
const { sideFileDirtyKey, sideFileKey } = await import('../side-file-tabs.ts');
const { useUnsavedQuestion } = await import('../use-unsaved-question.ts');
const { withPaneDockFilesRetargeted } = await import('../pane-side-dock-model.ts');

const project = 'C:\\work\\demo';
const file = (rel) => ({ kind: 'file', project, rel });

async function mountRename(t, { leaves, docks = {}, dirty = [], dirtySide = [] }) {
  const renamed = [];
  const moved = [];
  const promoted = [];
  const registered = [];
  const retargets = [];
  window.mixdogDesktop = {
    renameProjectEntry: async (...args) => {
      renamed.push(args);
    },
    moveProjectEntry: async (...args) => {
      moved.push(args);
    },
  };
  let rename = null;
  let move = null;
  const dirtyKeys = new Set([...dirty.map(navigationKey), ...dirtySide.map(sideFileDirtyKey)]);
  const editorSaveHandles = { current: new Map() };
  function Harness() {
    const { askEdits } = useUnsavedQuestion({ dirtyFileKeys: dirtyKeys, editorSaveHandles, handleFileDirty() {} });
    const options = {
      paneWorkspace: {
        leaves,
        promoteInLeaf: (leafId, selection, replaceKey) => promoted.push([leafId, selection.rel, replaceKey]),
      },
      paneSideDocks: { docks, retargetFiles: (retarget) => retargets.push(retarget) },
      askEdits,
      registerWorkspaceSelection: (selection, title, replaceKey) => registered.push([selection.rel, title, replaceKey]),
    };
    rename = useProjectEntryRename(options);
    move = useProjectEntryMove(options);
    return null;
  }
  const root = createRoot(document.getElementById('root'));
  await act(async () => root.render(React.createElement(Harness)));
  t.after(async () => {
    await act(async () => root.unmount());
    delete window.mixdogDesktop;
  });
  return {
    rename: (...args) => rename(...args),
    move: (...args) => move(...args),
    renamed,
    moved,
    promoted,
    registered,
    retargets,
    dirtyKeys,
  };
}

test('renaming a folder moves every open tab inside it, in every pane', async (t) => {
  const view = await mountRename(t, {
    leaves: [
      { id: 'left', tabs: [file('src/x/a.ts'), file('src/xy.ts')] },
      // Another spelling of the same project path still matches.
      { id: 'right', tabs: [{ kind: 'file', project: 'c:/work/demo/', rel: 'src/x/y/b.ts' }] },
    ],
  });
  await view.rename(project, 'src/x', 'z');
  assert.deepEqual(
    view.promoted.map(([leafId, rel]) => [leafId, rel]),
    [
      ['left', 'src/z/a.ts'],
      ['right', 'src/z/y/b.ts'],
    ]
  );
});

test('renaming a folder moves its side-dock file tabs, held ones included, and an unsaved one refuses it', async (t) => {
  const sideFile = (rel) => ({ project, rel, nonce: 1, openedAt: 1 });
  const moved = sideFile('src/x/a.ts');
  const held = sideFile('src/x/y/b.ts');
  const other = sideFile('src/xy.ts');
  const entry = {
    open: true,
    view: null,
    surface: 'file',
    diff: null,
    files: [moved, other],
    activeFile: sideFileKey(moved),
    owner: 's1',
    held: { s2: { open: true, surface: 'file', diff: null, files: [held], activeFile: sideFileKey(held) } },
  };
  const view = await mountRename(t, { leaves: [], docks: { right: entry }, dirtySide: [held] });
  await assert.rejects(view.rename(project, 'src/x', 'z'), /b\.ts/);
  assert.deepEqual(view.renamed, [], 'nothing moves on disk while a side tab holds unsaved edits');
  assert.deepEqual(view.retargets, []);

  view.dirtyKeys.clear();
  await view.rename(project, 'src/x', 'z');
  assert.equal(view.retargets.length, 1);
  const next = withPaneDockFilesRetargeted(entry, view.retargets[0]);
  assert.deepEqual(
    next.files.map((f) => f.rel),
    ['src/z/a.ts', 'src/xy.ts']
  );
  assert.equal(next.activeFile, sideFileKey(next.files[0]), 'the active tab stays active on its new path');
  assert.deepEqual(
    next.held.s2.files.map((f) => f.rel),
    ['src/z/y/b.ts']
  );
  assert.equal(next.held.s2.activeFile, sideFileKey(next.held.s2.files[0]));
});

test('a path with unsaved edits is refused before anything moves on disk', async (t) => {
  const view = await mountRename(t, {
    leaves: [{ id: 'left', tabs: [file('src/a.ts')] }],
    dirty: [file('src/a.ts')],
  });
  await assert.rejects(view.rename(project, 'src', 'lib'), /a\.ts/);
  assert.deepEqual(view.renamed, []);
  assert.deepEqual(view.promoted, []);
});

test('a path with an edit only its backup holds is refused the same, and one whose backup cannot be read says why', async (t) => {
  const sideFile = { project, rel: 'src/b.ts', nonce: 1, openedAt: 1 };
  const entry = { open: true, view: null, surface: 'file', diff: null, files: [sideFile] };
  const view = await mountRename(t, {
    leaves: [{ id: 'left', tabs: [file('src/a.ts')] }],
    docks: { left: entry },
  });
  let backup = async (_project, rel) => (rel === 'src/b.ts' ? { content: 'edit', expectedContent: '' } : null);
  window.mixdogDesktop.readEditorBackup = (...args) => backup(...args);
  await assert.rejects(view.rename(project, 'src', 'lib'), /b\.ts/);
  backup = async () => {
    throw new Error('unreadable');
  };
  await assert.rejects(view.rename(project, 'src', 'lib'), /unreadable/);
  assert.deepEqual(view.renamed, []);
  backup = async () => null;
  await view.rename(project, 'src', 'lib');
  assert.equal(view.renamed.length, 1);
});

test('moving a folder retargets every open pane and side-dock tab inside it, and refuses unsaved edits', async (t) => {
  const sideFile = (rel) => ({ project, rel, nonce: 1, openedAt: 1 });
  const sideOpen = sideFile('src/x/side.ts');
  const sideHeld = sideFile('src/x/sub/held.ts');
  const entry = {
    open: true,
    view: null,
    surface: 'file',
    diff: null,
    files: [sideOpen],
    activeFile: sideFileKey(sideOpen),
    owner: 's1',
    held: { s2: { open: true, surface: 'file', diff: null, files: [sideHeld], activeFile: sideFileKey(sideHeld) } },
  };
  const view = await mountRename(t, {
    leaves: [
      { id: 'left', tabs: [file('src/x/a.ts'), file('src/xy.ts')] },
      { id: 'right', tabs: [{ kind: 'file', project: 'c:/work/demo/', rel: 'src/x/y/b.ts' }] },
    ],
    docks: { right: entry },
    dirty: [file('src/x/a.ts')],
  });
  await assert.rejects(view.move(project, 'src/x', 'dest'), /a\.ts/);
  assert.deepEqual(view.moved, [], 'nothing moves on disk while an open tab under the folder is dirty');
  assert.deepEqual(view.promoted, []);
  assert.deepEqual(view.retargets, []);

  view.dirtyKeys.clear();
  await view.move(project, 'src/x', 'dest');
  assert.deepEqual(view.moved, [[project, 'src/x', 'dest']]);
  assert.deepEqual(
    view.promoted.map(([leafId, rel]) => [leafId, rel]),
    [
      ['left', 'dest/x/a.ts'],
      ['right', 'dest/x/y/b.ts'],
    ]
  );
  assert.equal(view.retargets.length, 1);
  const next = withPaneDockFilesRetargeted(entry, view.retargets[0]);
  assert.deepEqual(
    next.files.map((f) => f.rel),
    ['dest/x/side.ts']
  );
  assert.deepEqual(
    next.held.s2.files.map((f) => f.rel),
    ['dest/x/sub/held.ts']
  );
});
