import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act, useState } from 'react';
import { createRoot } from 'react-dom/client';
import { installTestDom } from './test-support/test-dom.mjs';

// The pane as the app wires it: the real side docks and per-session surfaces,
// the header selection, the side-file guard's open/close, and each pane drawn
// by renderPaneSideDockView. Changes is its own panel, never a tab of a file
// strip: the strip the user sees holds only file tabs, and closing the last
// file returns to a session's open Changes.
const session = (id) => ({ kind: 'session', id });
const paneOf = (id, tabs, activeKey) => ({ type: 'leaf', id, tabs, activeKey });
const TERMINAL_STUB = { registerSlot() {}, unregisterSlot() {}, refresh() {}, prewarm() {} };

async function mountApp(initialLeaves, initialFocus, { singleTab = false } = {}) {
  const { restore } = installTestDom(null, {
    html: '<!doctype html><html><body><main id="root"></main></body></html>',
    jsdom: { url: 'https://mixdog.test/' },
    expose: ['navigator', 'Element', 'HTMLElement', 'Node', 'MutationObserver'],
  });
  window.localStorage.clear();
  const { useAppSideDocks } = await import('./use-app-side-docks.ts');
  const { useSessionPaneSurfaces } = await import('./use-session-pane-surfaces.ts');
  const { useSideViewSelection } = await import('./app-shell-side-views.ts');
  const { renderPaneSideDockView, sideFileEditorKept } = await import('./app-shell-side-dock.tsx');
  const { bindAppFrameSideFileGuard } = await import('./app-root/app-frame-side-file-guard.ts');
  const { setLinkPreview } = await import('./link-preview-preference.ts');
  const { SideFileEditorPortals } = await import('./side-file-editor-portals.tsx');
  const { sideFileKey, sideFileTabDirtyKey } = await import('./side-file-tabs.ts');
  setLinkPreview(false);
  const mainTabs = [];
  /** Files the save question was asked about. */
  const asked = [];
  // The app's dirty set (handleFileDirty): what the editors report.
  const dirtyFileKeys = new Set();
  const Icon = () => React.createElement('span');
  const descriptors = new Map(
    ['session-diff', 'terminal', 'visualize', 'routines', 'room', 'browser'].map((id) => [
      id,
      { id, label: id, icon: Icon },
    ])
  );
  const api = {};
  function App() {
    const [state, setState] = useState({ leaves: initialLeaves, focused: initialFocus });
    const { leaves, focused } = state;
    const sessionSurfaces = useSessionPaneSurfaces();
    const sideDocks = useAppSideDocks({
      paneWorkspace: { leaves, focusedLeafId: focused },
      sessionSurfaces,
      applySidebarOpen: () => {},
    });
    const selectView = useSideViewSelection({
      sideOf: sideDocks.workbenchSideLayout.sideOf,
      groupFor: sideDocks.workbenchSideLayout.groupFor,
      showInSidePanel: sideDocks.sideViewPlaces.showInSidePanel,
      showAtHome: sideDocks.workbenchSideLayout.showAtHome,
      selectDock: sideDocks.paneSideDocks.select,
      activeSideViews: sideDocks.activeSideViews,
      setActiveSideViews: sideDocks.setActiveSideViews,
      sidebarOpen: false,
      applySidebarOpen: () => {},
      closeSidebarPanels: () => {},
      mountSidebarPanel: () => {},
      trackSidebarPanelModule: () => {},
      refreshProjects: async () => {},
      paneLeavesRef: { current: leaves },
      focusedLeafIdRef: { current: focused },
      paneLeaves: leaves,
      focusedLeafId: focused,
      browserSurfaces: sessionSurfaces.browserSurfaces,
      pendingBrowserAutoReveal: sessionSurfaces.pendingBrowserAutoReveal,
      setSessionSideSurface: sessionSurfaces.setSessionSideSurface,
      setSessionPanelView: sessionSurfaces.setSessionPanelView,
    });
    const { paneSideDocks } = sideDocks;
    // The app's own guard binding: which pane's tab owns which file tab.
    const guard = bindAppFrameSideFileGuard({
      sideFileGuardRef: { current: null },
      paneSideDocks,
      paneWorkspace: { leaves },
      dirtyFileKeys,
      handleFileDirty: () => {},
      confirmSideFileExit: (_key, target, proceed) => {
        asked.push(target.rel);
        proceed();
      },
      openFileTabRaw: (_project, rel) => mainTabs.push(rel),
      singleTabLeaf: singleTab ? () => focused : undefined,
    });
    const context = {
      paneWorkspace: { focusLeaf: () => {} },
      paneSideDocks,
      // The terminal's xterm body does not load under node; only where the dock stands is read.
      sessionSurfaces: { ...sessionSurfaces, terminalSurfaces: TERMINAL_STUB },
      workbenchSideLayout: sideDocks.workbenchSideLayout,
      sideViewDescriptors: descriptors,
      dockBodyWarm: false,
      closePaneRightRegion: sideDocks.closePaneRightRegion,
      selectWorkbenchSideView: selectView,
      openFileTab: () => {},
      sideFileGuard: guard,
      renderFileProblems: () => null,
      handleFileDirty: () => {},
      registerEditorSaveHandle: () => {},
      paneProjectPathFor: () => 'C:/p',
      renderRightView: () => null,
    };
    Object.assign(api, { sessionSurfaces, sideDocks, selectView, guard, setState });
    return React.createElement(
      React.Fragment,
      null,
      leaves.map((leaf) =>
        React.createElement('div', { key: leaf.id }, renderPaneSideDockView(leaf, leaf.id === focused, context))
      ),
      React.createElement(SideFileEditorPortals, {
        kept: (fileKey) => sideFileEditorKept(sideDocks.paneSideDocks, fileKey),
      })
    );
  }
  const root = createRoot(document.getElementById('root'));
  await act(async () => root.render(React.createElement(App)));
  const fileKey = (rel) => sideFileKey({ project: 'C:/p', rel });
  return {
    api,
    asked,
    mainTabs,
    /** The editor surface `rel` has in pane `leafId` (null when none is mounted there). */
    editor: (leafId, rel) =>
      document
        .getElementById(`side-file-slot:${leafId}:${fileKey(rel)}`)
        ?.querySelector('.side-file-persistent-surface') ?? null,
    /** Every side editor mounted anywhere, by its host element. */
    editors: () => document.querySelectorAll('.side-file-persistent-surface').length,
    /** The editor of `rel` reports unsaved edits. */
    markDirty: (rel) =>
      act(async () => {
        dirtyFileKeys.add(sideFileTabDirtyKey(fileKey(rel)));
        api.setState((state) => ({ ...state }));
      }),
    /** Lets an editor no slot took back leave (side-file-editor-portals). */
    settle: () => act(async () => new Promise((resolve) => setTimeout(resolve, 0))),
    /** The tabs of pane `leafId`'s file strip, as drawn. */
    strip: (leafId) =>
      [...document.querySelectorAll(`[data-pane-id="${leafId}"] .side-file-header [role="tab"]`)].map((tab) =>
        tab.textContent.trim()
      ),
    show: (leaves, focused) => act(async () => api.setState({ leaves, focused })),
    pick: (id, leafId) => act(async () => api.selectView(id, leafId)),
    open: (leafId, rel) => act(async () => api.guard.openFileInSideDock(leafId, 'C:/p', rel)),
    displayed: (leafId) => api.sideDocks.paneSideDocks.entryFor(leafId),
    async unmount() {
      await act(async () => root.unmount());
      restore();
    },
  };
}

test("another tab's file keeps an editor only while it holds unsaved edits", async () => {
  const tabs = [session('s1'), session('s2')];
  const app = await mountApp([paneOf('L1', tabs, 'session:s1')], 'L1');
  try {
    await app.open('L1', 'a.ts');
    await app.settle();
    assert.ok(app.editor('L1', 'a.ts'), "s1's file has its editor");
    // Clean behind s2: nothing of it stays mounted.
    await app.show([paneOf('L1', tabs, 'session:s2')], 'L1');
    await app.settle();
    assert.equal(app.editors(), 0, 'a clean held file costs nothing');
    // In front again it opens as a file tab opens.
    await app.show([paneOf('L1', tabs, 'session:s1')], 'L1');
    await app.settle();
    assert.ok(app.editor('L1', 'a.ts'));
    // Unsaved: behind s2 its editor stays, unseen, and is the same one back in front.
    await app.markDirty('a.ts');
    const editor = app.editor('L1', 'a.ts');
    const body = editor.firstElementChild;
    await app.show([paneOf('L1', tabs, 'session:s2')], 'L1');
    await app.settle();
    assert.strictEqual(app.editor('L1', 'a.ts'), editor);
    assert.equal(editor.parentElement.hidden, true);
    await app.show([paneOf('L1', tabs, 'session:s1')], 'L1');
    await app.settle();
    assert.strictEqual(app.editor('L1', 'a.ts'), editor);
    assert.strictEqual(editor.firstElementChild, body, 'not remounted');
    assert.equal(editor.parentElement.hidden, false);
  } finally {
    await app.unmount();
  }
});

test("an unsaved file's editor is never remounted when its draft becomes the session", async () => {
  const draft = { kind: 'new', draftId: 'd2' };
  const app = await mountApp([paneOf('L1', [draft], 'new:d2')], 'L1');
  try {
    await app.open('L1', 'notes.md');
    await app.settle();
    await app.markDirty('notes.md');
    const editor = app.editor('L1', 'notes.md');
    const body = editor.firstElementChild;
    assert.ok(body);
    const { noteDraftPromotion } = await import('./composer-draft.ts');
    noteDraftPromotion('d2', 's4');
    await app.show([paneOf('L1', [session('s4')], 'session:s4')], 'L1');
    await app.settle();
    assert.deepEqual(app.strip('L1'), ['notes.md']);
    assert.strictEqual(app.editor('L1', 'notes.md'), editor);
    assert.strictEqual(editor.firstElementChild, body, 'the same editor, edit and cursor included');
    assert.equal(editor.parentElement.hidden, false);
  } finally {
    await app.unmount();
  }
});

test("an unsaved file's editor is kept when its folded tab moves into a pane whose dock never opened", async () => {
  const { sideFileKey } = await import('./side-file-tabs.ts');
  const app = await mountApp(
    [paneOf('L1', [session('s1'), session('s2')], 'session:s1'), paneOf('L2', [session('s3')], 'session:s3')],
    'L1'
  );
  try {
    await app.open('L1', 'a.ts');
    await app.settle();
    await app.markDirty('a.ts');
    const editor = app.editor('L1', 'a.ts');
    const body = editor.firstElementChild;
    await act(async () => app.api.sideDocks.closePaneRightRegion('L1'));
    await app.show(
      [paneOf('L1', [session('s2')], 'session:s2'), paneOf('L2', [session('s3'), session('s1')], 'session:s1')],
      'L2'
    );
    await app.settle();
    assert.equal(document.querySelector('.pane-side-file-tab'), null, 'no pane draws a slot for it');
    // The user opens the file in its new pane: the same editor, edit included.
    await act(async () =>
      app.api.sideDocks.paneSideDocks.activateFile('L2', sideFileKey({ project: 'C:/p', rel: 'a.ts' }))
    );
    await app.settle();
    assert.strictEqual(app.editor('L2', 'a.ts'), editor);
    assert.strictEqual(editor.firstElementChild, body);
    assert.equal(editor.parentElement.hidden, false);
  } finally {
    await app.unmount();
  }
});

test("a tab dragged to another pane takes its file strip and an unsaved file's editor, the same one, along; Changes stays out of it", async () => {
  const app = await mountApp(
    [paneOf('L1', [session('s1'), session('s2')], 'session:s1'), paneOf('L2', [session('s3')], 'session:s3')],
    'L1'
  );
  try {
    await app.pick('session-diff', 'L1');
    await app.open('L1', 'a.ts');
    assert.deepEqual(app.strip('L1'), ['a.ts']);
    await app.settle();
    await app.markDirty('a.ts');
    const editor = app.editor('L1', 'a.ts');
    const body = editor.firstElementChild;
    assert.ok(body);
    await app.show(
      [paneOf('L1', [session('s2')], 'session:s2'), paneOf('L2', [session('s3'), session('s1')], 'session:s1')],
      'L2'
    );
    await app.settle();
    assert.deepEqual(app.strip('L1'), []);
    assert.deepEqual(app.strip('L2'), ['a.ts']);
    assert.equal(app.editor('L1', 'a.ts'), null);
    assert.strictEqual(app.editor('L2', 'a.ts'), editor);
    assert.strictEqual(editor.firstElementChild, body, 'the same editor, edit and cursor included');
    assert.equal(editor.parentElement.hidden, false, 'on screen in its new pane');
  } finally {
    await app.unmount();
  }
});

test('unsaved edits beside a draft go along to the pane its tab goes to, back in front there', async () => {
  const draft = { kind: 'new', draftId: 'd9' };
  const other = paneOf('L2', [session('s3')], 'session:s3');
  const app = await mountApp([paneOf('L1', [draft], 'new:d9'), other], 'L1');
  try {
    await app.open('L1', 'a.ts');
    await app.settle();
    await app.markDirty('a.ts');
    const editor = app.editor('L1', 'a.ts');
    const body = editor.firstElementChild;
    await app.show([paneOf('L1', [draft, session('s2')], 'session:s2'), other], 'L1');
    await app.open('L1', 'b.ts');
    await app.settle();
    await app.show([paneOf('L2', [session('s3'), draft, session('s2')], 'session:s3')], 'L2');
    await app.settle();
    await app.show([paneOf('L2', [session('s3'), session('s2'), draft], 'new:d9')], 'L2');
    await app.settle();
    assert.deepEqual(app.strip('L2'), ['a.ts']);
    assert.strictEqual(app.editor('L2', 'a.ts'), editor);
    assert.strictEqual(editor.firstElementChild, body, 'the same editor, edits included');
    assert.deepEqual(app.asked, []);
  } finally {
    await app.unmount();
  }
});

test('single tab: a file with unsaved edits behind another session opens where it is asked for, edits kept, no question', async () => {
  const app = await mountApp([paneOf('L1', [session('s1')], 'session:s1')], 'L1', { singleTab: true });
  try {
    await app.open('L1', 'a.ts');
    await app.settle();
    await app.markDirty('a.ts');
    const editor = app.editor('L1', 'a.ts');
    const body = editor.firstElementChild;
    await app.show([paneOf('L1', [session('s2')], 'session:s2')], 'L1');
    await app.settle();
    assert.deepEqual(app.strip('L1'), []);
    await app.open('L1', 'a.ts');
    await app.settle();
    assert.deepEqual(app.asked, []);
    assert.deepEqual(app.strip('L1'), ['a.ts']);
    assert.strictEqual(app.editor('L1', 'a.ts'), editor);
    assert.strictEqual(editor.firstElementChild, body, 'the same editor, edits included');
    assert.equal(editor.parentElement.hidden, false);
  } finally {
    await app.unmount();
  }
});
