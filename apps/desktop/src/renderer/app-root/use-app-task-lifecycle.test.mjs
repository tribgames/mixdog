import test from 'node:test';
import assert from 'node:assert/strict';
import React, { act } from 'react';
import { createRoot } from 'react-dom/client';
import { installTestDom } from '../test-support/test-dom.mjs';
import { useAppTaskLifecycle } from './use-app-task-lifecycle.ts';
import { createNavigationHistory } from '../navigation-history.ts';
import { setSessionTabMode } from '../session-tab-mode.ts';

async function mountLaunchLifecycle(tabs, prefs = new Map(), sessions = []) {
  const { dom } = installTestDom(null, {
    html: '<!doctype html><html><body><div id="root"></div></body></html>',
    jsdom: { url: 'http://localhost/' },
    expose: [
      'navigator',
      'HTMLElement',
      'HTMLInputElement',
      'HTMLTextAreaElement',
      'Event',
      'CustomEvent',
      'localStorage',
    ],
  });
  setSessionTabMode('multiple');
  const state = { hook: null, selectionRef: null, resets: [], opened: [] };
  const leaf = { id: 'leaf-1', tabs, activeKey: 'new:default' };
  const paneWorkspace = {
    leaves: [leaf],
    focusedLeafId: 'leaf-1',
    focusedLeaf: leaf,
    openInFocused: (sel) => state.opened.push(sel),
    promoteInLeaf: () => {},
    splitFocused: () => {},
  };
  function Harness() {
    const [selection, setSelection] = React.useState(tabs[0]);
    const selectionRef = React.useRef(selection);
    selectionRef.current = selection;
    state.selectionRef = selectionRef;
    state.hook = useAppTaskLifecycle({
      selection,
      setSelection,
      selectionRef,
      paneWorkspace,
      paneLeavesRef: { current: paneWorkspace.leaves },
      focusedLeafIdRef: { current: 'leaf-1' },
      viewedSessionRef: { current: '' },
      unreadViewedSessionRef: { current: '' },
      navigationHistory: { current: createNavigationHistory() },
      pendingConversationHandoff: { current: null },
      setConversationHandoff: () => {},
      navigationEpoch: { current: 0 },
      setRequestedSessionId: () => {},
      setComposerFocusRequest: () => {},
      closeSidebarForNavigation: () => {},
      newTaskDeferred: false,
      lastNewTaskPrefs: { current: null },
      effectiveDraftProjectPath: (p) => p || '',
      preferredDraftProjectPath: '',
      resetNewTaskDraft: (...args) => state.resets.push(args),
      draftPanePrefs: { current: prefs },
      inheritedDraftPrefs: () => ({ projectPath: '', modelSelection: null, workflow: null, orchestrationMode: null }),
      persistDraftPanePrefs: () => {},
      setDraftPrefsVersion: () => {},
      openSessionRef: { current: async () => {} },
      openProjects: () => {},
      refreshProjects: async () => {},
      stageNewTaskProject: () => {},
      sessions,
      refreshSessions: async () => [],
      applySnapshot: () => {},
      projects: [],
      clearNewTaskPreferences: () => {},
      setCommandSurface: () => {},
      setCommandSurfaceSessionId: () => {},
    });
    return null;
  }
  const root = createRoot(dom.window.document.getElementById('root'));
  await act(async () => {
    root.render(React.createElement(Harness));
  });
  return { state, unmount: () => act(async () => root.unmount()) };
}

test('a launch focuses an untouched draft tab instead of adding another blank one', async () => {
  const { stashComposerDraft } = await import('../composer-draft.ts');
  // The fresh-profile layout: one default draft tab that nobody typed into.
  const blank = await mountLaunchLifecycle([{ kind: 'new' }]);
  await act(async () => blank.state.hook.startLaunchProjectlessTask());
  assert.deepEqual(blank.state.selectionRef.current, { kind: 'new' }, 'the existing blank draft takes the launch');
  assert.deepEqual(blank.state.resets, [[null, { projectless: true }]]);
  await blank.unmount();

  // A draft with typed text is the user's work: the launch opens its own.
  stashComposerDraft('draft:typed', 'half a thought');
  const typed = await mountLaunchLifecycle([{ kind: 'new', draftId: 'typed' }]);
  await act(async () => typed.state.hook.startLaunchProjectlessTask());
  const fresh = typed.state.selectionRef.current;
  assert.equal(fresh.kind, 'new');
  assert.notEqual(fresh.draftId, 'typed');
  await typed.unmount();

  // A configured empty draft (project chosen, no text) is not untouched: the
  // launch takes the genuinely untouched one and leaves the project alone.
  const configured = { projectPath: '/work/a', modelSelection: null, workflow: null };
  const prefs = new Map([['cfg', configured]]);
  const both = await mountLaunchLifecycle(
    [
      { kind: 'new', draftId: 'cfg' },
      { kind: 'new', draftId: 'clean' },
    ],
    prefs
  );
  await act(async () => both.state.hook.startLaunchProjectlessTask());
  assert.deepEqual(both.state.selectionRef.current, { kind: 'new', draftId: 'clean' });
  assert.equal(prefs.get('cfg').projectPath, '/work/a');
  await both.unmount();

  // Only configured drafts exist: the launch adds its own and keeps them.
  const only = await mountLaunchLifecycle([{ kind: 'new', draftId: 'cfg' }], new Map([['cfg', configured]]));
  await act(async () => only.state.hook.startLaunchProjectlessTask());
  const added = only.state.selectionRef.current;
  assert.notEqual(added.draftId, 'cfg');
  assert.ok(added.draftId);
  await only.unmount();

  // The user-invoked projectless task still always opens a new tab.
  const manual = await mountLaunchLifecycle([{ kind: 'new' }]);
  await act(async () => manual.state.hook.startProjectlessTask());
  assert.ok(manual.state.selectionRef.current.draftId, 'Ctrl+Alt+N adds a draft tab');
  await manual.unmount();
});

test('a draft the user only named is not an untouched draft a launch may take', async () => {
  const { dom } = installTestDom(null, {
    html: '<!doctype html><html><body><div id="root"></div></body></html>',
    jsdom: { url: 'http://localhost/' },
    expose: ['navigator', 'HTMLElement', 'Event', 'CustomEvent'],
  });
  window.localStorage.clear();
  window.mixdogDesktop = { rendererDiagnostic() {} };
  const { useDraftPanePreferences } = await import('../use-draft-pane-preferences.ts');
  const named = { kind: 'new', draftId: 'named' };
  let drafts = null;
  function DraftState() {
    const selectionRef = React.useRef(named);
    drafts = useDraftPanePreferences({
      selection: named,
      selectionRef,
      snapshot: {},
      projectCatalogValidated: false,
      preferredDraftProjectPath: '',
      effectiveDraftProjectPath: (path) => String(path || ''),
    });
    return null;
  }
  const root = createRoot(dom.window.document.getElementById('root'));
  await act(async () => root.render(React.createElement(DraftState)));
  await act(async () => drafts.renameDraft(named, 'Release plan'));
  const prefs = drafts.draftPanePrefs.current;
  await act(async () => root.unmount());

  const launch = await mountLaunchLifecycle([named], prefs);
  await act(async () => launch.state.hook.startLaunchProjectlessTask());
  const taken = launch.state.selectionRef.current;
  assert.equal(taken.kind, 'new');
  assert.notEqual(taken.draftId, 'named', 'the named draft is the user’s work: the launch opens its own');
  assert.equal(prefs.get('named').title, 'Release plan');
  await launch.unmount();
});

async function mountLifecycle() {
  const { dom } = installTestDom(null, {
    html: '<!doctype html><html><body><div id="root"></div></body></html>',
    jsdom: {
      url: 'http://localhost/',
    },
    expose: ['navigator', 'HTMLElement', 'Event', 'CustomEvent'],
  });
  setSessionTabMode('multiple');

  let hookResult = null;
  const navigationEpoch = { current: 0 };
  const viewedSessionRef = { current: '' };
  const unreadViewedSessionRef = { current: '' };
  const pendingConversationHandoff = { current: null };
  const lastNewTaskPrefs = { current: null };
  const draftPanePrefs = { current: new Map() };
  const openSessionRef = { current: async () => {} };
  const navigationHistory = { current: createNavigationHistory() };
  const resetCalls = [];
  const splitCalls = [];

  let focusedSelection = null;
  let harnessSelection = null;
  let harnessSelectionRef = null;
  const paneWorkspace = {
    leaves: [{ id: 'leaf-1', tabs: [{ kind: 'new', draftId: 'd1' }], activeTabKey: 'new:d1' }],
    focusedLeafId: 'leaf-1',
    focusedLeaf: { id: 'leaf-1', tabs: [{ kind: 'new', draftId: 'd1' }], activeTabKey: 'new:d1' },
    openInFocused: (sel) => {
      focusedSelection = sel;
    },
    promoteInLeaf: () => {},
    splitFocused: (...args) => {
      splitCalls.push(args);
    },
  };

  function TestHarness() {
    // The caller owns the selection (App.tsx reads it for draft-pane
    // preferences before this hook runs); the hook only navigates it.
    const [selection, setSelection] = React.useState({ kind: 'new', draftId: 'd1' });
    const selectionRef = React.useRef(selection);
    selectionRef.current = selection;
    harnessSelection = selection;
    harnessSelectionRef = selectionRef;
    hookResult = useAppTaskLifecycle({
      selection,
      setSelection,
      selectionRef,
      paneWorkspace,
      paneLeavesRef: { current: paneWorkspace.leaves },
      focusedLeafIdRef: { current: 'leaf-1' },
      viewedSessionRef,
      unreadViewedSessionRef,
      navigationHistory,
      pendingConversationHandoff,
      setConversationHandoff: () => {},
      navigationEpoch,
      setRequestedSessionId: () => {},
      setComposerFocusRequest: () => {},
      closeSidebarForNavigation: () => {},
      newTaskDeferred: false,
      lastNewTaskPrefs,
      effectiveDraftProjectPath: (p) => p || '/default',
      preferredDraftProjectPath: '/preferred',
      resetNewTaskDraft: (...args) => resetCalls.push(args),
      draftPanePrefs,
      inheritedDraftPrefs: () => ({
        projectPath: '/default',
        modelSelection: null,
        workflow: null,
        orchestrationMode: 'none',
      }),
      persistDraftPanePrefs: () => {},
      setDraftPrefsVersion: () => {},
      openSessionRef,
      openProjects: () => {},
      refreshProjects: async () => {},
      stageNewTaskProject: () => {},
      sessions: [{ id: 's1', projectPath: '/projects/p1' }],
      refreshSessions: async () => [],
      applySnapshot: () => {},
      projects: [],
      clearNewTaskPreferences: () => {},
      setCommandSurface: () => {},
      setCommandSurfaceSessionId: () => {},
    });
    return null;
  }

  const root = createRoot(dom.window.document.getElementById('root'));
  await act(async () => {
    root.render(React.createElement(TestHarness));
  });

  assert.notEqual(hookResult, null);
  return {
    hook: () => hookResult,
    harnessSelection: () => harnessSelection,
    harnessSelectionRef: () => harnessSelectionRef,
    navigationEpoch,
    viewedSessionRef,
    resetCalls,
    splitCalls,
    focusedSelection: () => focusedSelection,
    unmount: () =>
      act(async () => {
        root.unmount();
      }),
  };
}

test('the lifecycle exposes the selection the caller owns', async () => {
  const mounted = await mountLifecycle();
  assert.equal(mounted.hook().selection.kind, 'new');
  assert.equal(mounted.hook().selection, mounted.harnessSelection());
  assert.equal(mounted.hook().selectionRef, mounted.harnessSelectionRef());
  await mounted.unmount();
});

test('activateSelection switches the selection, updates viewedSessionRef and registers the tab', async () => {
  const mounted = await mountLifecycle();
  const activateSelection = mounted.hook().activateSelection;
  await act(async () => {
    mounted.hook().activateSelection({ kind: 'session', id: 's1' }, 'Session 1');
  });
  assert.equal(mounted.hook().selection.kind, 'session');
  assert.equal(mounted.harnessSelection().kind, 'session');
  assert.equal(mounted.harnessSelectionRef().current.kind, 'session');
  assert.equal(mounted.viewedSessionRef.current, 's1');
  assert.equal(mounted.focusedSelection().kind, 'session');
  assert.equal(mounted.hook().activateSelection, activateSelection);
  assert.equal(mounted.hook().tabs.length, 1);
  assert.equal(mounted.hook().tabs[0].key, 'session:s1');
  await mounted.unmount();
});

test('startTask increments the navigation epoch and opens a new draft', async () => {
  const mounted = await mountLifecycle();
  const activateSelection = mounted.hook().activateSelection;
  await act(async () => {
    mounted.hook().activateSelection({ kind: 'session', id: 's1' }, 'Session 1');
  });
  const epochBefore = mounted.navigationEpoch.current;
  await act(async () => {
    mounted.hook().startTask();
  });
  assert.equal(mounted.navigationEpoch.current, epochBefore + 1);
  assert.equal(mounted.hook().selection.kind, 'new');
  assert.equal(mounted.hook().activateSelection, activateSelection);
  await mounted.unmount();
});

test('startProjectlessTask opens a fresh draft with No project, even from a draft', async () => {
  const mounted = await mountLifecycle();
  const draftBefore = mounted.harnessSelectionRef().current;
  await act(async () => {
    mounted.hook().startProjectlessTask();
  });
  assert.equal(mounted.hook().selection.kind, 'new');
  assert.notEqual(mounted.harnessSelectionRef().current, draftBefore);
  assert.deepEqual(mounted.resetCalls, [[null, { projectless: true }]]);
  await mounted.unmount();
});

test('clearSessionToNewTask creates a draft seeded from the session', async () => {
  const mounted = await mountLifecycle();
  await act(async () => {
    mounted.hook().clearSessionToNewTask('s1');
  });
  assert.equal(mounted.hook().selection.kind, 'new');
  await mounted.unmount();
});

test('Ctrl+\\ does nothing while a modal dialog is open and splits the pane once closed', async () => {
  const mounted = await mountLifecycle();
  const dialog = document.createElement('section');
  dialog.setAttribute('role', 'alertdialog');
  dialog.setAttribute('aria-modal', 'true');
  document.body.append(dialog);

  const blocked = new window.KeyboardEvent('keydown', {
    key: '\\',
    ctrlKey: true,
    bubbles: true,
    cancelable: true,
  });
  await act(async () => {
    window.dispatchEvent(blocked);
  });
  assert.equal(mounted.splitCalls.length, 0, 'Ctrl+\\ must not split behind a modal dialog');
  assert.equal(blocked.defaultPrevented, false);

  dialog.remove();
  const allowed = new window.KeyboardEvent('keydown', {
    key: '\\',
    ctrlKey: true,
    bubbles: true,
    cancelable: true,
  });
  await act(async () => {
    window.dispatchEvent(allowed);
  });
  assert.equal(mounted.splitCalls.length, 1, 'Ctrl+\\ splits the pane once no dialog is open');
  assert.equal(allowed.defaultPrevented, true);
  await mounted.unmount();
});

test('on a phone, text in a tab the reload does not open again is a loss, text it opens again is not', async () => {
  const { stashComposerDraft } = await import('../composer-draft.ts');
  const { reloadLosesInput } = await import('../unsent-input.ts');
  const phone = 'Mozilla/5.0 (Linux; Android 15; Pixel 8) AppleWebKit/537.36 Chrome/131 Mobile Safari/537.36';
  const losesWith = async (tabs, { lastSession, sessions = [{ id: 's1' }], userAgent = phone } = {}) => {
    const mounted = await mountLaunchLifecycle(tabs, new Map(), sessions);
    Object.defineProperty(window.navigator, 'userAgent', { configurable: true, value: userAgent });
    if (lastSession) window.localStorage.setItem('mixdog.desktop-last-session.v1', lastSession);
    const loses = reloadLosesInput();
    await mounted.unmount();
    return loses;
  };
  const first = { kind: 'new' };
  const added = { kind: 'new', draftId: 'added' };
  const session = { kind: 'session', id: 's1' };

  assert.equal(await losesWith([first, added]), false, 'nothing typed');

  stashComposerDraft('draft:added', 'typed after +');
  assert.equal(await losesWith([first, added]), true);
  assert.equal(await losesWith([first]), false, 'its tab is closed: gone before any reload');
  assert.equal(await losesWith([first, added], { userAgent: 'Mozilla/5.0 Chrome/131' }), false, 'a PC keeps its tabs');
  stashComposerDraft('draft:added', '');

  stashComposerDraft('draft:default', 'left behind');
  assert.equal(await losesWith([first]), false);
  assert.equal(await losesWith([first, session], { lastSession: 's1' }), true);
  stashComposerDraft('draft:default', '');

  stashComposerDraft('s1', 'half a reply');
  assert.equal(await losesWith([session], { lastSession: 's1' }), false);
  assert.equal(await losesWith([session], { lastSession: 's1', sessions: [] }), true, 'no longer listed');
  stashComposerDraft('s1', '');
});
