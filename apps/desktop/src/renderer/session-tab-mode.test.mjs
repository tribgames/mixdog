import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import { createRoot } from 'react-dom/client';
import { installTestDom } from './test-support/test-dom.mjs';

installTestDom(null, {
  html: '<!doctype html><html><body></body></html>',
  jsdom: { url: 'https://mixdog.test/', pretendToBeVisual: true },
  expose: ['Element', 'HTMLElement', 'Node', 'KeyboardEvent', 'MouseEvent', 'Event', 'CustomEvent', 'navigator'],
});
window.matchMedia = () => ({ matches: false, addEventListener() {}, removeEventListener() {} });
window.HTMLElement.prototype.scrollIntoView = () => {};
globalThis.ResizeObserver = window.ResizeObserver = class {
  observe() {}
  unobserve() {}
  disconnect() {}
};
globalThis.MutationObserver ??= window.MutationObserver;
window.mixdogDesktop = {};

const { usePaneWorkspace, sessionOpenReplaceKey } = await import('./pane-workspace-state.ts');
const { useAppPaneChrome } = await import('./use-app-pane-chrome.tsx');
const { getSessionTabMode, setSessionTabMode } = await import('./session-tab-mode.ts');
const { navigationKey } = await import('./text-format.ts');
const { createSideFileGuard } = await import('./side-file-guard.ts');
const { sideFileKey } = await import('./side-file-tabs.ts');
const release = { kind: 'session', id: 'release', title: 'Release prep' };
const billing = { kind: 'session', id: 'billing', title: 'Billing error' };
const changelog = { kind: 'file', project: 'p', rel: 'CHANGELOG.md' };

async function mount(t) {
  // Each test starts from a fresh workspace, not the one the last test saved, with multiple tabs.
  window.localStorage.clear();
  setSessionTabMode('multiple');
  const host = document.createElement('div');
  document.body.append(host);
  const root = createRoot(host);
  const view = { workspace: null };
  function Harness() {
    const workspace = usePaneWorkspace(null);
    view.workspace = workspace;
    const chrome = useAppPaneChrome({
      tabs: [],
      sessions: [],
      paneWorkspace: workspace,
      dirtyFileKeys: new Set(),
      workingSessionIds: new Set(['release']),
      unreadSessionIds: new Set(),
      selectionRef: { current: { kind: 'new' } },
      viewedSessionRef: { current: '' },
      unreadViewedSessionRef: { current: '' },
      setSelection() {},
      startTask() {},
      activateSelection() {},
      openFileTab() {},
      startProject() {},
      navigateTab() {},
      closeTab() {},
      pinPaneTab() {},
      renameSession: async () => {},
      stripTrailing: () => React.createElement('span', { className: 'test-toggles' }),
      lastSessionStorageKey: 'test:last-session',
    });
    return React.createElement(
      'div',
      null,
      ...workspace.leaves.map((leaf) =>
        React.createElement('div', { key: leaf.id, className: 'test-strip' }, chrome.paneStripFor(leaf))
      )
    );
  }
  await act(async () => root.render(React.createElement(Harness)));
  t.after(async () => {
    await act(async () => root.unmount());
    host.remove();
    setSessionTabMode('multiple');
  });
  return { host, view, strips: () => [...host.querySelectorAll('.test-strip')] };
}

const tabKeys = (leaf) => leaf.tabs.map(navigationKey);

test('switching to single tab and back keeps every open tab; the header shows only the current session', async (t) => {
  const { host, view, strips } = await mount(t);
  await act(async () => {
    view.workspace.openInFocused(billing);
    view.workspace.openInFocused(changelog);
    view.workspace.openInFocused(release);
  });
  const opened = tabKeys(view.workspace.leaves[0]);
  assert.equal(opened.length, 3);
  assert.equal(host.querySelectorAll('.workspace-tab').length, 3, 'multiple tabs: the strip lists every tab');
  assert.ok(host.querySelector('.workspace-tab-new'), 'multiple tabs: the strip keeps its +');

  await act(async () => setSessionTabMode('single'));
  const [strip] = strips();
  assert.equal(strip.querySelectorAll('.workspace-tab').length, 0, 'single tab: no tab run');
  assert.equal(strip.querySelector('.workspace-tab-new'), null, 'single tab: no +');
  assert.equal(strip.querySelector('.workspace-pane-close'), null, 'a lone pane has no ✕');
  const title = strip.querySelector('.workspace-tab-compact-current');
  assert.equal(title.textContent, 'Release prep');
  assert.equal(title.querySelector('[role="status"]'), null, 'the working session’s title shows no spinner');
  assert.ok(strip.querySelector('.test-toggles'), 'the panel toggles stay');
  assert.deepEqual(tabKeys(view.workspace.leaves[0]), opened, 'the switch closes no tab');

  await act(async () => setSessionTabMode('multiple'));
  assert.deepEqual(
    [...host.querySelectorAll('.workspace-tab')].map((tab) => tab.getAttribute('data-tab-key')),
    opened,
    'back to multiple tabs, every tab is there again'
  );
});

/** The app's open routes over `workspace`: a session as activateSelection
 *  opens it, a file through the side-file guard every file route passes. */
function openRoutes(workspace) {
  const docks = new Map();
  const mainOpens = [];
  const guard = createSideFileGuard({
    sideFiles: () =>
      [...docks].flatMap(([leafId, files]) =>
        files.map((file, index) => ({ leafId, file, active: index === files.length - 1 }))
      ),
    mainTabKeys: () =>
      new Set(
        workspace.now().leaves.flatMap((leaf) => leaf.tabs.filter((tab) => tab.kind === 'file').map(navigationKey))
      ),
    isDirty: () => false,
    clearDirty() {},
    confirm: (_key, _target, proceed) => proceed(),
    dockOpenFile: (leafId, project, rel) => {
      const files = docks.get(leafId) ?? [];
      if (!files.some((file) => sideFileKey(file) === sideFileKey({ project, rel }))) {
        docks.set(leafId, [...files, { project, rel }]);
      }
    },
    dockCloseFile() {},
    openMainTab: (project, rel) => {
      mainOpens.push(rel);
      workspace.openInFocused({ kind: 'file', project, rel });
    },
    singleTabLeaf: () => (getSessionTabMode() === 'single' ? workspace.now().focusedLeafId : ''),
  });
  return {
    docks,
    mainOpens,
    openSession: (id) => {
      const selection = { kind: 'session', id };
      workspace.openInFocused(selection, sessionOpenReplaceKey(workspace.now, selection));
    },
    openFile: (rel) => guard.openFileTab('p', rel),
  };
}

test('a lone new task whose side dock holds unsaved edits stays open behind what opens over it', async (t) => {
  const { usePaneSideDocks } = await import('./pane-side-dock-state.ts');
  const { paneDockOwnerOf } = await import('./pane-side-dock-model.ts');
  const { paneActiveSelection } = await import('./pane-layout.ts');
  const { sideFileDirtyKey } = await import('./side-file-tabs.ts');
  const draft = { kind: 'new', draftId: 'edited' };
  const terminal = { kind: 'terminal', id: 't1', cwd: '/p' };
  const byClick = (workspace, selection) =>
    workspace.openInFocused(selection, sessionOpenReplaceKey(workspace.now, selection), { front: true });
  const byDrop = (workspace, selection) => workspace.openInLeaf(workspace.now().focusedLeafId, selection);
  for (const [mode, open, selection] of [
    ['single', byClick, billing],
    ['single', byDrop, billing],
    ['single', byClick, { kind: 'new', draftId: 'next' }],
    ['single', byClick, terminal],
    ['multiple', byClick, billing],
  ]) {
    for (const dirty of [true, false]) {
      window.localStorage.clear();
      setSessionTabMode(mode);
      const root = createRoot(document.createElement('div'));
      let workspace;
      let docks;
      function Harness() {
        const answers = React.useRef({});
        workspace = usePaneWorkspace(draft, answers);
        const { leaves } = workspace;
        const owners = (tabs) => tabs.map(paneDockOwnerOf).filter(Boolean);
        docks = usePaneSideDocks({
          leafIds: leaves.map((leaf) => leaf.id),
          groups: [['session-diff']],
          sessionOf: (leafId) => paneDockOwnerOf(paneActiveSelection(leaves.find((leaf) => leaf.id === leafId))),
          paneSessions: Object.fromEntries(leaves.map((leaf) => [leaf.id, owners(leaf.tabs)])),
        });
        answers.current.holdsUnsaved = docks.holdsUnsaved;
        return null;
      }
      await act(async () => root.render(React.createElement(Harness)));
      const leafId = workspace.focusedLeafId;
      await act(async () => docks.openFile(leafId, 'C:/p', 'a.ts'));
      if (dirty) docks.dirtyKeysRef.current = new Set([sideFileDirtyKey({ project: 'C:/p', rel: 'a.ts' })]);
      await act(async () => open(workspace, selection));
      const keys = tabKeys(workspace.leaves[0]);
      const label = `${mode}, ${selection.kind}, ${dirty ? 'unsaved' : 'clean'}`;
      assert.equal(keys.includes(navigationKey(draft)), dirty, label);
      assert.equal(workspace.leaves[0].activeKey, navigationKey(selection), label);
      await act(async () => root.unmount());
    }
  }
  t.after(() => setSessionTabMode('multiple'));
});

test('single tab: a lone new task with text stays open behind the session opened over it', async (t) => {
  const { stashComposerDraft } = await import('./composer-draft.ts');
  const { view } = await mount(t);
  await act(async () => setSessionTabMode('single'));
  const [{ tabs }] = view.workspace.leaves;
  const scope = `draft:${tabs[0].draftId || 'default'}`;
  stashComposerDraft(scope, 'half a thought');
  t.after(() => stashComposerDraft(scope, ''));
  await act(async () => openRoutes(view.workspace).openSession('a'));
  assert.deepEqual(tabKeys(view.workspace.leaves[0]), [navigationKey(tabs[0]), 'session:a']);
  assert.equal(view.workspace.leaves[0].activeKey, 'session:a');
});
