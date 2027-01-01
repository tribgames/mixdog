// Side files with unsaved edits through the window's real panes, docks and closes.
import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import { createRoot } from 'react-dom/client';
import { installTestDom } from './test-support/test-dom.mjs';
import { paneActiveSelection } from './pane-layout.ts';
import { paneDockOwnerOf } from './pane-side-dock-model.ts';
import { sessionOpenReplaceKey, usePaneWorkspace } from './pane-workspace-state.ts';
import { paneDockEntryForSession } from './session-side-surface-policy.ts';
import { setSessionTabMode } from './session-tab-mode.ts';
import { sideFileDirtyKey } from './side-file-tabs.ts';
import { navigationKey } from './text-format.ts';
import { useAppSideDocks } from './use-app-side-docks.ts';
import { usePaneTabClose } from './use-pane-tab-close.ts';
import { useSessionPaneSurfaces } from './use-session-pane-surfaces.ts';

const session = (id) => ({ kind: 'session', id });
const studio = { kind: 'studio', id: 'st' };
const web = { kind: 'browser', id: 'w1' };
const keyOf = (rel) => sideFileDirtyKey({ project: 'C:/p', rel });

/** Several launches share one storage: the second `launch` of a window is its restart. */
function install(t, mode) {
  installTestDom(t, {
    html: '<!doctype html><body></body>',
    jsdom: { url: 'https://mixdog.test/' },
    expose: ['navigator', 'Element', 'HTMLElement', 'Node', 'CustomEvent', 'Event'],
  });
  window.localStorage.clear();
  setSessionTabMode(mode);
  t.after(() => setSessionTabMode('multiple'));
}

async function launch() {
  const app = {};
  const handles = new Map();
  const discarded = [];
  function App() {
    const answers = React.useRef({});
    const [dirty, setDirty] = React.useState(() => new Set());
    const workspace = usePaneWorkspace(null, answers);
    const surfaces = useSessionPaneSurfaces();
    const { paneSideDocks } = useAppSideDocks({
      paneWorkspace: workspace,
      sessionSurfaces: surfaces,
      applySidebarOpen() {},
    });
    paneSideDocks.dirtyKeysRef.current = dirty;
    const mark = (key, on) =>
      setDirty((current) => {
        const next = new Set(current);
        if (on) next.add(key);
        else next.delete(key);
        return next;
      });
    const close = usePaneTabClose({
      paneWorkspace: workspace,
      paneSideDocks,
      dirtyFileKeys: dirty,
      editorSaveHandles: { current: handles },
      handleFileDirty: mark,
      setTabs() {},
      pendingConversationHandoff: { current: null },
      setConversationHandoff() {},
      openSession: async (id) => app.show(session(id)),
      navigateTab: (tab) => app.show(tab.selection),
      selectionRef: { current: { kind: 'new' } },
      viewedSessionRef: { current: '' },
      unreadViewedSessionRef: { current: '' },
      setSelection() {},
      setRequestedSessionId() {},
      setComposerFocusRequest() {},
      lastSessionStorageKey: 'last',
      forgetDraftName() {},
    });
    Object.assign(answers.current, { holdsUnsaved: paneSideDocks.holdsUnsaved, changePanes: close.changePanes });
    app.show = (selection) =>
      workspace.openInFocused(selection, sessionOpenReplaceKey(workspace.now, selection), { front: true });
    Object.assign(app, { workspace, docks: paneSideDocks, close, mark });
    return null;
  }
  const root = createRoot(document.createElement('div'));
  await act(async () => root.render(React.createElement(App)));
  const run = (change) => act(async () => void change(app));
  const leafOf = (id) => app.workspace.leaves.find((leaf) => leaf.id === id) ?? app.workspace.focusedLeaf;
  return {
    app,
    run,
    discarded,
    show: (selection) => run(() => app.show(selection)),
    /** Opens `rel` beside the focused tab; with `dirty` its editor reports unsaved edits. */
    open: async (rel, dirty = true) => {
      await run(() => app.docks.openFile(app.workspace.focusedLeafId, 'C:/p', rel));
      if (!dirty) return;
      handles.set(keyOf(rel), { save: async () => true, discard: async () => void discarded.push(rel) });
      await run(() => app.mark(keyOf(rel), true));
    },
    /** An editor with `key` is there, this far with its backup (editor-pane-model). */
    editor: (key, backupState, dirty = false) => {
      handles.set(key, {
        save: async () => true,
        discard: async () => void discarded.push(key),
        backupState: () => backupState,
      });
      return run(() => app.mark(key, dirty));
    },
    /** The file tabs the front tab of a pane has on screen. */
    seen: (leafId) => {
      const leaf = leafOf(leafId);
      const owner = paneDockOwnerOf(paneActiveSelection(leaf));
      const entry = paneDockEntryForSession(app.docks.entryFor(leaf.id), owner);
      return entry.open && entry.surface === 'file' ? entry.files.map((file) => file.rel) : [];
    },
    closeTab: (selection, leafId = app.workspace.focusedLeafId) =>
      run(() => app.close.closeTab(leafId, { key: navigationKey(selection), title: '', selection })),
    /** The files the question on screen names; null without one. */
    asked: () => app.close.pendingUnsavedClose?.files.map((file) => file.title) ?? null,
    discard: () => run(() => app.close.discardAndClosePendingTab()),
    cancel: () => run(() => app.close.cancelPendingTabClose()),
    tabs: () => app.workspace.leaves.map((leaf) => leaf.tabs.map(navigationKey)),
    // As an app's exit: the page is hidden, which writes the layout still held back, and goes.
    quit: () =>
      act(async () => {
        window.dispatchEvent(new window.Event('pagehide'));
        root.unmount();
      }),
  };
}

for (const mode of ['single', 'multiple']) {
  test(`${mode}: a file edited beside Studio shows beside Studio only`, async (t) => {
    install(t, mode);
    const { show, open, seen, quit } = await launch();
    await show(studio);
    await open('a.ts');
    await show(session('s1'));
    assert.deepEqual(seen(), [], 's1 never had it');
    await open('b.ts', false);
    await show(session('s2'));
    assert.deepEqual(seen(), []);
    await show(studio);
    assert.deepEqual(seen(), ['a.ts'], 'back with the tab it was opened beside');
    await quit();
  });

  test(`${mode}: closing the last view asks once for its unsaved files, which leave with it`, async (t) => {
    install(t, mode);
    const { app, show, open, seen, closeTab, asked, discard, cancel, tabs, discarded, quit } = await launch();
    await show(session('s1'));
    await show(web);
    await open('a.ts');
    await open('b.ts');
    const before = tabs();
    await closeTab(web);
    assert.deepEqual(asked(), ['a.ts', 'b.ts']);
    await cancel();
    assert.deepEqual([asked(), tabs(), seen()], [null, before, ['a.ts', 'b.ts']], 'cancelled: as it was');
    await closeTab(web);
    await discard();
    assert.equal(asked(), null);
    assert.deepEqual(discarded, ['a.ts', 'b.ts']);
    await show(session('s2'));
    assert.deepEqual(seen(), []);
    assert.equal(app.docks.entryFor(app.workspace.focusedLeafId).files, undefined, 'gone, not left behind s2');
    await quit();
  });
}

test('an unsaved file under a dock that shows something else is asked about where its pane goes, never moved', async (t) => {
  install(t, 'single');
  const { app, run, show, open, seen, asked, discard, cancel, tabs, quit } = await launch();
  await show(session('s1'));
  const left = app.workspace.focusedLeafId;
  await run(() => app.workspace.splitLeafAt(left, 'right', studio));
  const right = app.workspace.focusedLeafId;
  await open('a.ts');
  await run(() => app.docks.select(right, 'terminal'));
  await run(() => app.workspace.focusLeaf(left));
  const before = tabs();
  const close = () => {
    const change = () => app.workspace.closePaneKeepingTabs(right);
    (app.workspace.changePanes ?? ((now) => now()))(change);
  };
  await run(close);
  assert.deepEqual(asked(), ['a.ts']);
  await cancel();
  assert.deepEqual(tabs(), before);
  assert.deepEqual(app.docks.entryFor(right).files?.length, 1);
  await run(close);
  await discard();
  assert.equal(app.workspace.leaves.length, 1);
  assert.deepEqual([seen(), app.docks.entryFor(left).held], [[], undefined], 'nothing came over from the pane');
  await quit();
});

test('sessions archived or deleted ask once for all their unsaved side files, on screen or behind another', async (t) => {
  install(t, 'single');
  const { app, run, show, open, seen, asked, discard, cancel, tabs, quit } = await launch();
  for (const [id, rel] of [
    ['s1', 'a.ts'],
    ['s2', 'b.ts'],
  ]) {
    await show(session(id));
    await open(rel);
  }
  await show(session('s3'));
  assert.equal(asked(), null, 'another session in their place asks nothing');
  const before = tabs();
  let ran = 0;
  const archive = (ids) => run(() => app.close.closeSessions(ids, () => ran++));
  await archive(['s1', 's2', 's3']);
  assert.deepEqual(asked()?.sort(), ['a.ts', 'b.ts']);
  await cancel();
  assert.deepEqual([ran, tabs()], [0, before]);
  await show(session('s1'));
  assert.deepEqual(seen(), ['a.ts']);
  await archive(['s1', 's2']);
  await discard();
  assert.deepEqual([ran, asked()], [1, null]);
  await archive(['s1', 's2']);
  assert.equal(ran, 2, 'nothing unsaved: at once');
  await quit();
});

test('a restart keeps the tabs of unsaved side files behind another session, before their editors load', async (t) => {
  install(t, 'single');
  const first = await launch();
  await first.show(session('s1'));
  await first.open('a.ts');
  await first.show(session('s2'));
  await first.open('b.ts', false);
  await first.quit();

  const second = await launch();
  await second.show(session('s3'));
  await second.show(session('s1'));
  assert.deepEqual(second.seen(), ['a.ts'], 'its text comes back with its editor');
  await second.show(session('s2'));
  assert.deepEqual(second.seen(), [], 'a clean file went when another session took the place of its own');
  await second.quit();
});

test('after a restart, archiving a session whose unsaved side file no editor has loaded asks nothing and leaves nothing held', async (t) => {
  install(t, 'single');
  const first = await launch();
  await first.show(session('s1'));
  await first.open('a.ts');
  await first.show(session('s2'));
  await first.quit();

  const { app, run, show, asked, quit } = await launch();
  let ran = 0;
  await run(() => app.close.closeSessions(['s1'], () => ran++));
  assert.deepEqual([asked(), ran], [null, 1]);
  await show(session('s3'));
  assert.equal(app.docks.holdsUnsaved('s1'), false);
  assert.equal(app.docks.entryFor(app.workspace.focusedLeafId).held, undefined);
  await quit();
});

test('side files stored by v1.5.9, which wrote down none as unsaved, are not taken for unsaved', async (t) => {
  install(t, 'single');
  const first = await launch();
  await first.show(session('s1'));
  await first.open('a.ts', false);
  await first.quit();
  window.localStorage.removeItem('mixdog.desktop.pane-side-dock-unsaved.v1');

  const { app, show, seen, quit } = await launch();
  assert.deepEqual(seen(), ['a.ts']);
  assert.equal(app.docks.holdsUnsaved('s1'), false);
  await show(session('s2'));
  await show(session('s1'));
  assert.deepEqual(seen(), [], 'released like any clean file');
  await quit();
});

/** The core's backups of the files `names`. Their reads wait for `answer` once it is set. */
function keepBackups(...names) {
  const backups = { names: new Set(names), read: [], answer: null, fails: null };
  window.mixdogDesktop = {
    subscribeActivityRailPins: () => () => {},
    readActivityRailPins: async () => null,
    readEditorBackup: async (_project, rel) => {
      backups.read.push(rel);
      await backups.answer;
      if (backups.fails) throw backups.fails;
      return backups.names.has(rel) ? { content: 'edit', expectedContent: 'disk', updatedAt: 1 } : null;
    },
  };
  return backups;
}
const fileTab = (rel) => ({ kind: 'file', project: 'C:/p', rel });

test('a tab closed while its editor loads the edit of its backup comes up, and is asked about once the edit is there', async (t) => {
  install(t, 'multiple');
  const { app, run, show, editor, closeTab, asked, discard, discarded, quit } = await launch();
  const backups = keepBackups('a.ts');
  const a = fileTab('a.ts');
  const b = fileTab('b.ts');
  for (const tab of [a, b]) await show(tab);
  const open = () => app.workspace.focusedLeaf.tabs.map((tab) => tab.rel ?? tab.kind);
  const front = () => app.workspace.focusedLeaf.activeKey;
  const before = open();

  let answer;
  backups.answer = new Promise((resolve) => (answer = resolve));
  await run(() => {
    for (let press = 0; press < 2; press += 1)
      app.close.closeTab(app.workspace.focusedLeafId, { key: navigationKey(a), title: 'a.ts', selection: a });
  });
  assert.deepEqual([asked(), open(), front()], [null, before, navigationKey(b)]);
  await editor(navigationKey(a), 'reading');
  await run(() => answer());
  assert.deepEqual([asked(), open(), front()], [null, before, navigationKey(a)]);
  await closeTab(a);
  assert.deepEqual([asked(), open()], [null, before], 'still loading');

  await editor(navigationKey(a), 'done', true);
  assert.equal(asked(), null, 'no question waited for it');
  await closeTab(a);
  assert.deepEqual([asked()?.length, open()], [1, before]);
  await discard();
  assert.deepEqual([discarded, open().includes('a.ts')], [[navigationKey(a)], false]);
  await quit();
});

test('an edit beside the text is asked about, a file without a backup closes, and a backup that cannot be read keeps the tab', async (t) => {
  install(t, 'multiple');
  const { app, show, editor, closeTab, asked, cancel, quit } = await launch();
  const backups = keepBackups('a.ts');
  const open = () => app.workspace.focusedLeaf.tabs.flatMap((tab) => tab.rel ?? []);
  const [a, b, c] = ['a.ts', 'b.ts', 'c.ts'].map(fileTab);
  for (const tab of [a, b, c]) await show(tab);
  await editor(navigationKey(a), 'beside');
  await closeTab(a);
  assert.deepEqual([asked()?.length, open()], [1, ['a.ts', 'b.ts', 'c.ts']]);
  await cancel();
  await editor(navigationKey(b), 'beside');
  await closeTab(b);
  assert.deepEqual([asked(), open()], [null, ['a.ts', 'c.ts']]);

  const told = [];
  window.addEventListener('mixdog:desktop-toast', (event) => told.push(event.detail.text));
  backups.fails = new Error('EIO: i/o error, read');
  await closeTab(c);
  assert.deepEqual([asked(), open(), told.length], [null, ['a.ts', 'c.ts'], 1]);
  backups.fails = Object.assign(new Error('Project is not available.'), { code: 'PROJECT_UNAVAILABLE' });
  await closeTab(c);
  assert.deepEqual([open(), told.length], [['a.ts'], 1], 'no later read could tell more');
  await quit();
});

test('of several tabs closed at once those without an edit go, and the first whose edit is not back yet comes up', async (t) => {
  install(t, 'multiple');
  const { app, run, show, editor, asked, quit } = await launch();
  keepBackups('b.ts', 'd.ts');
  const names = ['a.ts', 'b.ts', 'c.ts', 'd.ts', 'e.ts'];
  for (const rel of names) await show(fileTab(rel));
  await editor(navigationKey(fileTab('c.ts')), 'done', true);
  const others = names
    .slice(0, 4)
    .map((rel) => ({ key: navigationKey(fileTab(rel)), title: rel, selection: fileTab(rel) }));
  const closeOthers = () => run(() => app.close.closeTab(app.workspace.focusedLeafId, ...others));
  const open = () => app.workspace.focusedLeaf.tabs.flatMap((tab) => tab.rel ?? []);
  await closeOthers();
  assert.deepEqual([asked(), open()], [null, ['b.ts', 'c.ts', 'd.ts', 'e.ts']]);
  assert.equal(app.workspace.focusedLeaf.activeKey, navigationKey(fileTab('b.ts')));

  for (const rel of ['b.ts', 'd.ts']) await editor(navigationKey(fileTab(rel)), 'done', true);
  await closeOthers();
  assert.deepEqual([asked(), open()], [['b.ts'], ['b.ts', 'c.ts', 'd.ts', 'e.ts']], 'each is asked about in turn');
  await quit();
});

test('after a restart a session deleted from behind another comes up with its edited file, which no editor had loaded', async (t) => {
  install(t, 'single');
  const first = await launch();
  await first.show(session('s1'));
  for (const rel of ['a.ts', 'b.ts']) await first.open(rel);
  await first.show(session('s2'));
  await first.quit();

  const { app, run, seen, editor, asked, discard, quit } = await launch();
  keepBackups('a.ts');
  let ran = 0;
  const remove = () => run(() => app.close.closeSessions(['s1'], () => ran++));
  await remove();
  assert.deepEqual([asked(), ran, seen()], [null, 0, ['a.ts', 'b.ts']]);
  assert.match(app.docks.entryFor(app.workspace.focusedLeafId).activeFile, /a\.ts$/);
  await editor(keyOf('a.ts'), 'done', true);
  await remove();
  assert.deepEqual([asked(), ran], [['a.ts'], 0]);
  await discard();
  assert.equal(ran, 1);
  await quit();
});

test('several tabs: the close shortcut on the only New task asks nothing, since it stays open', async (t) => {
  install(t, 'multiple');
  const { app, open, seen, closeTab, asked, tabs, quit } = await launch();
  const draft = paneActiveSelection(app.workspace.focusedLeaf);
  assert.equal(draft.kind, 'new');
  await open('a.ts');
  const before = tabs();
  await closeTab(draft);
  assert.deepEqual([asked(), tabs(), seen()], [null, before, ['a.ts']]);
  await quit();
});

test('what v1.5.9 stored without an owner goes to the session it showed beside', async (t) => {
  install(t, 'single');
  const first = await launch();
  await first.show(session('s1'));
  await first.open('a.ts', false);
  await first.quit();
  const key = 'mixdog.desktop.pane-side-dock.v1';
  const stored = JSON.parse(window.localStorage.getItem(key));
  for (const entry of Object.values(stored)) delete entry.owner;
  window.localStorage.setItem(key, JSON.stringify(stored));

  const second = await launch();
  assert.deepEqual(second.seen(), ['a.ts']);
  await second.quit();
});
