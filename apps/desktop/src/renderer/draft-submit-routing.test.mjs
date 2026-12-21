import assert from 'node:assert/strict';
import test from 'node:test';

import React, { act, useRef } from 'react';
import { createRoot } from 'react-dom/client';
import { installTestDom } from './test-support/test-dom.mjs';

installTestDom(null, {
  html: '<!doctype html><html><body></body></html>',
  jsdom: {
    url: 'https://mixdog.test/',
  },
  expose: ['navigator'],
});

const { useAppSubmitRouting } = await import('./use-app-submit-routing.ts');
const { useSessionCatalog } = await import('./app-session-catalog.ts');
const { draftTitle, retainDraftTitles, setDraftTitle } = await import('./draft-title-store.ts');

const DRAFT = { kind: 'new', draftId: 'd1' };

const NO_PICK = { modelSelection: null };

function mountRouting(desktop, modelPrefs = NO_PICK, app = {}) {
  window.mixdogDesktop = desktop;
  let routing = null;
  const refs = {};
  function Harness() {
    const selectionRef = useRef(DRAFT);
    const focusedLeafIdRef = useRef('leaf-1');
    const paneLeavesRef = useRef([{ type: 'leaf', id: 'leaf-1', tabs: [DRAFT], activeKey: 'new:d1' }]);
    const navigationEpoch = useRef(0);
    Object.assign(refs, { selectionRef, focusedLeafIdRef, paneLeavesRef, navigationEpoch });
    routing = useAppSubmitRouting({
      selectionRef,
      focusedLeafIdRef,
      paneLeavesRef,
      navigationEpoch,
      resolvedDraftPrefsFor: () => ({
        projectPath: '',
        ...modelPrefs,
        workflow: null,
        orchestrationMode: undefined,
      }),
      effectiveDraftProjectPath: (candidate) => String(candidate || ''),
      clearNewTaskPreferences: () => {},
      setNewTaskDeferred: () => {},
      stageCreatedSession: () => {},
      activateSelection: () => {},
      promoteSelectionInLeaf: () => {},
      registerWorkspaceSelection: () => {},
      seedCreatedSessionLane: () => {},
      ...app,
    });
    return null;
  }
  const container = document.createElement('main');
  document.body.append(container);
  const root = createRoot(container);
  return {
    refs,
    render: () => act(async () => root.render(React.createElement(Harness, null))),
    submitDraft: (text, leafId = 'leaf-1') => routing.paneDraftSubmitFor(DRAFT, leafId)(text, { id: `submit-${text}` }),
    cleanup: async () => {
      await act(async () => root.unmount());
      container.remove();
    },
  };
}

test('a prompt sent before the draft promotes joins the session it is minting', async () => {
  let releaseCreation = () => {};
  const creation = new Promise((resolve) => {
    releaseCreation = resolve;
  });
  const calls = { creations: 0, submits: [] };
  const mounted = mountRouting({
    async submitNewTask() {
      calls.creations += 1;
      await creation;
      return { accepted: true, sessionId: 's1', snapshot: { sessionId: 's1' } };
    },
    async submitToSession(sessionId, content) {
      calls.submits.push([sessionId, content]);
      return true;
    },
  });
  try {
    await mounted.render();
    const first = mounted.submitDraft('first prompt');
    const second = mounted.submitDraft('second prompt');
    releaseCreation();
    assert.equal(await first, true);
    assert.equal(await second, true);
    assert.equal(calls.creations, 1, 'the draft minted exactly one session');
    assert.deepEqual(calls.submits, [['s1', 'second prompt']]);

    // A late prompt still addressed to the draft route lands in that session.
    assert.equal(await mounted.submitDraft('third prompt'), true);
    assert.equal(calls.creations, 1);
    assert.deepEqual(calls.submits.at(-1), ['s1', 'third prompt']);
  } finally {
    await mounted.cleanup();
  }
});

test('a draft moved to another pane and left and returned to while its first prompt is in flight promotes there', async () => {
  let releaseCreation = () => {};
  const creation = new Promise((resolve) => {
    releaseCreation = resolve;
  });
  const calls = { creations: 0, submits: [], activated: [], promoted: [], cleared: 0 };
  const mounted = mountRouting(
    {
      async submitNewTask() {
        calls.creations += 1;
        await creation;
        return { accepted: true, sessionId: 's1', snapshot: { sessionId: 's1' } };
      },
      async submitToSession(sessionId, content) {
        calls.submits.push([sessionId, content]);
        return true;
      },
    },
    NO_PICK,
    {
      activateSelection: (selection, _title, replaceKey) => calls.activated.push([selection.id, replaceKey]),
      promoteSelectionInLeaf: (leafId, selection, replaceKey) =>
        calls.promoted.push([leafId, selection.id, replaceKey]),
      clearNewTaskPreferences: () => {
        calls.cleared += 1;
      },
    }
  );
  try {
    await mounted.render();
    const first = mounted.submitDraft('first prompt');
    // The draft's tab is split off into a pane of its own; the user visits
    // another session and comes back to the draft before the session exists.
    const { paneLeavesRef, focusedLeafIdRef, navigationEpoch } = mounted.refs;
    paneLeavesRef.current = [
      { type: 'leaf', id: 'leaf-1', tabs: [{ kind: 'session', id: 'other' }], activeKey: 'session:other' },
      { type: 'leaf', id: 'leaf-2', tabs: [DRAFT], activeKey: 'new:d1' },
    ];
    focusedLeafIdRef.current = 'leaf-2';
    navigationEpoch.current += 2;
    releaseCreation();
    assert.equal(await first, true);
    assert.deepEqual(calls.activated, [['s1', 'new:d1']], 'the shown draft becomes the selected session');
    assert.deepEqual(calls.promoted, []);
    assert.equal(calls.cleared, 1, 'the draft hands its preferences back');

    assert.equal(await mounted.submitDraft('second prompt', 'leaf-2'), true);
    assert.equal(calls.creations, 1, 'the moved draft keeps its one session');
    assert.deepEqual(calls.submits, [['s1', 'second prompt']]);
  } finally {
    await mounted.cleanup();
  }
});

// Issue #149: a New task wrote its draft's selection over the Main (Lead)
// route, so a model/effort the draft merely inherited (a cache from before the
// Lead was edited) replaced the Lead's saved choice.
test('a New task sends a route only for a model the user picked in that draft', async () => {
  const inherited = { provider: 'anthropic-oauth', model: 'claude-opus-5-5', effort: 'high' };
  const submitted = async (modelPrefs) => {
    const drafts = [];
    const mounted = mountRouting(
      {
        async submitNewTask(_prompt, _options, draft) {
          drafts.push(draft);
          return { accepted: true, sessionId: 's3', snapshot: { sessionId: 's3' } };
        },
        async submitToSession() {
          return true;
        },
      },
      modelPrefs
    );
    try {
      await mounted.render();
      await mounted.submitDraft('go');
    } finally {
      await mounted.cleanup();
    }
    return drafts[0];
  };

  const unpicked = await submitted({ modelSelection: inherited, explicitModelSelection: null });
  assert.equal(Object.hasOwn(unpicked, 'route'), false, 'an inherited selection is not sent as the Lead route');

  const picked = await submitted({ modelSelection: inherited, explicitModelSelection: inherited });
  assert.deepEqual(picked.route, inherited, 'an explicit pick in the draft is the route');
});

test('a draft whose creation failed still mints its session on retry', async () => {
  const calls = { creations: 0 };
  const mounted = mountRouting({
    async submitNewTask() {
      calls.creations += 1;
      if (calls.creations === 1) throw new Error('transport closed');
      return { accepted: true, sessionId: 's2', snapshot: { sessionId: 's2' } };
    },
    async submitToSession() {
      return true;
    },
  });
  try {
    await mounted.render();
    await assert.rejects(mounted.submitDraft('first prompt'), /transport closed/);
    assert.equal(await mounted.submitDraft('retry prompt'), true);
    assert.equal(calls.creations, 2);
  } finally {
    await mounted.cleanup();
  }
});

const settle = () => new Promise((resolve) => setTimeout(resolve, 0));

function namedDraftRun(renameSession) {
  const calls = { renames: [], staged: [], activated: [] };
  const mounted = mountRouting(
    {
      async submitNewTask() {
        return { accepted: true, sessionId: 's4', snapshot: { sessionId: 's4' } };
      },
      async submitToSession() {
        return true;
      },
      async renameSession(sessionId, title) {
        calls.renames.push([sessionId, title]);
        return renameSession?.();
      },
    },
    NO_PICK,
    {
      stageCreatedSession: (session) => calls.staged.push([session.id, session.title, session.preview]),
      activateSelection: (selection, title, replaceKey) => calls.activated.push([selection.id, title, replaceKey]),
    }
  );
  return { calls, mounted };
}

test('a draft the user named sends its first prompt as that session, its name saved over auto-titling', async () => {
  const { calls, mounted } = namedDraftRun();
  try {
    await mounted.render();
    setDraftTitle('new:d1', 'Release plan');
    assert.equal(await mounted.submitDraft('draft the release notes'), true);
    await settle();
    assert.deepEqual(calls.staged, [['s4', 'Release plan', 'draft the release notes']], 'staged under its name');
    assert.deepEqual(calls.activated, [['s4', 'Release plan', 'new:d1']], 'the tab never shows the prompt as title');
    assert.deepEqual(calls.renames, [['s4', 'Release plan']], 'the core saves the user title (titleLocked)');
    assert.equal(draftTitle('new:d1'), '', 'the next draft on this key starts as New task');
  } finally {
    await mounted.cleanup();
  }
});

test('a failed title save leaves the named session promoted', async () => {
  const { calls, mounted } = namedDraftRun(() => {
    throw new Error('rename refused');
  });
  try {
    await mounted.render();
    setDraftTitle('new:d1', 'Release plan');
    assert.equal(await mounted.submitDraft('go'), true);
    await settle();
    assert.deepEqual(calls.renames, [['s4', 'Release plan']]);
    assert.deepEqual(calls.activated, [['s4', 'Release plan', 'new:d1']]);
  } finally {
    await mounted.cleanup();
  }
});

test('an unnamed draft keeps the prompt title and leaves titling to the core', async () => {
  const { calls, mounted } = namedDraftRun();
  try {
    await mounted.render();
    assert.equal(await mounted.submitDraft('plain prompt'), true);
    await settle();
    assert.deepEqual(calls.renames, [], 'no title is saved: auto-titling stays on');
    assert.deepEqual(calls.staged, [['s4', 'plain prompt', 'plain prompt']]);
    assert.deepEqual(calls.activated, [['s4', 'plain prompt', 'new:d1']]);
  } finally {
    await mounted.cleanup();
  }
});

test('a draft whose tab left every pane drops its title; an open draft keeps it', async () => {
  const { mounted } = namedDraftRun();
  try {
    setDraftTitle('new:d1', 'Kept');
    setDraftTitle('new:closed', 'Gone');
    await mounted.render();
    assert.equal(draftTitle('new:d1'), 'Kept');
    assert.equal(draftTitle('new:closed'), '');
  } finally {
    await mounted.cleanup();
    retainDraftTitles(() => false);
  }
});

test('closing the draft tab while session creation is in flight keeps its latest edit or clear and drops it on failure', async () => {
  let resolveSubmit = () => {};
  let submitGate = new Promise((resolve) => {
    resolveSubmit = resolve;
  });
  const renamed = [];
  const mounted = mountRouting({
    async submitNewTask() {
      return await submitGate;
    },
    async submitToSession() {
      return true;
    },
    async renameSession(id, title) {
      renamed.push([id, title]);
    },
  });
  try {
    await mounted.render();
    setDraftTitle('new:d1', 'Initial');
    const pendingRename = mounted.submitDraft('First prompt');
    // Edit the draft title mid-submit, then close the tab before creation resolves.
    setDraftTitle('new:d1', 'Updated mid-submit');
    mounted.refs.paneLeavesRef.current = [{ type: 'leaf', id: 'leaf-1', tabs: [], activeKey: '' }];
    await mounted.render();
    assert.equal(draftTitle('new:d1'), 'Updated mid-submit', 'in-flight submission retains the latest title');

    resolveSubmit({ accepted: true, sessionId: 's-closed', snapshot: { sessionId: 's-closed' } });
    assert.equal(await pendingRename, true);
    await settle();
    assert.deepEqual(renamed, [['s-closed', 'Updated mid-submit']]);
    assert.equal(draftTitle('new:d1'), '', 'title is consumed once the session is created');

    // Clearing the title mid-submit and closing the tab does not restore an earlier title.
    mounted.refs.paneLeavesRef.current = [{ type: 'leaf', id: 'leaf-1', tabs: [DRAFT], activeKey: 'new:d1' }];
    await mounted.render();
    submitGate = new Promise((resolve) => {
      resolveSubmit = resolve;
    });
    setDraftTitle('new:d1', 'Will clear');
    const pendingClear = mounted.submitDraft('Second prompt');
    setDraftTitle('new:d1', '');
    mounted.refs.paneLeavesRef.current = [{ type: 'leaf', id: 'leaf-1', tabs: [], activeKey: '' }];
    await mounted.render();
    resolveSubmit({ accepted: true, sessionId: 's-cleared', snapshot: { sessionId: 's-cleared' } });
    assert.equal(await pendingClear, true);
    await settle();
    assert.deepEqual(renamed, [['s-closed', 'Updated mid-submit']], 'cleared title is not reapplied');

    // If creation fails after the draft tab already closed, its retained title is dropped.
    mounted.refs.paneLeavesRef.current = [{ type: 'leaf', id: 'leaf-1', tabs: [DRAFT], activeKey: 'new:d1' }];
    await mounted.render();
    submitGate = new Promise((resolve) => {
      resolveSubmit = resolve;
    });
    setDraftTitle('new:d1', 'Dropped on fail');
    const pendingFail = mounted.submitDraft('Third prompt');
    mounted.refs.paneLeavesRef.current = [{ type: 'leaf', id: 'leaf-1', tabs: [], activeKey: '' }];
    await mounted.render();
    resolveSubmit({ accepted: false, sessionId: '', snapshot: null });
    assert.equal(await pendingFail, false);
    assert.equal(draftTitle('new:d1'), '', 'failed creation clears title for a closed draft tab');
  } finally {
    await mounted.cleanup();
    retainDraftTitles(() => false);
  }
});

test('a named draft holds pendingRenames while renameSession is in flight and reconciles on completion', async () => {
  let releaseRename = () => {};
  const renameGate = new Promise((resolve) => {
    releaseRename = resolve;
  });
  let pushSessions = () => {};
  const listedRows = [{ id: 's5', title: '가나다', preview: '이름바꾸기 테스트', updatedAt: 3, messageCount: 1 }];
  let routing = null;
  let catalog = null;
  window.mixdogDesktop = {
    async submitNewTask() {
      return { accepted: true, sessionId: 's5', snapshot: { sessionId: 's5' } };
    },
    async submitToSession() {
      return true;
    },
    async renameSession() {
      await renameGate;
    },
    async listSessions() {
      return listedRows;
    },
    subscribeSessions(listener) {
      pushSessions = listener;
      return () => {};
    },
    subscribeSessionDeleted() {
      return () => {};
    },
  };
  function Harness() {
    const selectionRef = useRef(DRAFT);
    const focusedLeafIdRef = useRef('leaf-1');
    const paneLeavesRef = useRef([{ type: 'leaf', id: 'leaf-1', tabs: [DRAFT], activeKey: 'new:d1' }]);
    const navigationEpoch = useRef(0);
    catalog = useSessionCatalog(() => {});
    routing = useAppSubmitRouting({
      selectionRef,
      focusedLeafIdRef,
      paneLeavesRef,
      navigationEpoch,
      resolvedDraftPrefsFor: () => ({ projectPath: '', modelSelection: null, workflow: null, orchestrationMode: undefined }),
      effectiveDraftProjectPath: (candidate) => String(candidate || ''),
      clearNewTaskPreferences: () => {},
      setNewTaskDeferred: () => {},
      stageCreatedSession: catalog.stageCreatedSession,
      pendingRenames: catalog.pendingRenames,
      refreshSessions: catalog.refreshSessions,
      activateSelection: () => {},
      promoteSelectionInLeaf: () => {},
      registerWorkspaceSelection: () => {},
      seedCreatedSessionLane: () => {},
    });
    return null;
  }
  const container = document.createElement('main');
  document.body.append(container);
  const root = createRoot(container);
  try {
    await act(async () => root.render(React.createElement(Harness, null)));
    setDraftTitle('new:d1', '가나다');
    await act(async () => {
      assert.equal(await routing.paneDraftSubmitFor(DRAFT, 'leaf-1')('이름바꾸기 테스트', { id: 'submit-1' }), true);
    });
    assert.equal(catalog.pendingRenames.current.get('s5')?.title, '가나다');
    assert.equal(catalog.sessions.find((s) => s.id === 's5')?.title, '가나다');

    // Early fallback push while renameSession is still in flight is masked.
    await act(async () => {
      pushSessions([{ id: 's5', title: '이름바꾸기 테스트', preview: '이름바꾸기 테스트', updatedAt: 2, messageCount: 1 }]);
    });
    assert.equal(catalog.sessions.find((s) => s.id === 's5')?.title, '가나다');

    // Once renameSession completes and refreshes, pendingRenames clears and the saved title stays.
    await act(async () => {
      releaseRename();
      await settle();
    });
    assert.equal(catalog.pendingRenames.current.has('s5'), false);
    assert.equal(catalog.sessions.find((s) => s.id === 's5')?.title, '가나다');
  } finally {
    await act(async () => root.unmount());
    container.remove();
    retainDraftTitles(() => false);
  }
});
test('a newer manual rename supersedes the draft lock without being cleared when the draft save finishes', async () => {
  let releaseRename = () => {};
  const renameGate = new Promise((resolve) => {
    releaseRename = resolve;
  });
  const pendingRenames = { current: new Map() };
  let refreshes = 0;
  const mounted = mountRouting(
    {
      async submitNewTask() {
        return { accepted: true, sessionId: 's6', snapshot: { sessionId: 's6' } };
      },
      async submitToSession() {
        return true;
      },
      async renameSession() {
        await renameGate;
      },
    },
    NO_PICK,
    {
      pendingRenames,
      refreshSessions: async () => {
        refreshes += 1;
        return [];
      },
    }
  );
  try {
    await mounted.render();
    setDraftTitle('new:d1', '가나다');
    assert.equal(await mounted.submitDraft('이름바꾸기 테스트'), true);
    const manual = { title: '다라마' };
    pendingRenames.current.set('s6', manual);
    releaseRename();
    await settle();
    assert.equal(pendingRenames.current.get('s6'), manual, 'newer manual rename entry stays intact');
    assert.equal(refreshes, 0, 'superseded draft save skips refreshSessions');
  } finally {
    await mounted.cleanup();
  }
});

test('a failed draft title save clears pendingRenames and refreshes back to the core title', async () => {
  const pendingRenames = { current: new Map() };
  let refreshes = 0;
  let pendingDuringRefresh = true;
  const mounted = mountRouting(
    {
      async submitNewTask() {
        return { accepted: true, sessionId: 's7', snapshot: { sessionId: 's7' } };
      },
      async submitToSession() {
        return true;
      },
      async renameSession() {
        throw new Error('rename refused');
      },
    },
    NO_PICK,
    {
      pendingRenames,
      refreshSessions: async () => {
        refreshes += 1;
        pendingDuringRefresh = pendingRenames.current.has('s7');
        return [];
      },
    }
  );
  try {
    await mounted.render();
    setDraftTitle('new:d1', '가나다');
    assert.equal(await mounted.submitDraft('이름바꾸기 테스트'), true);
    await settle();
    assert.equal(pendingRenames.current.has('s7'), false);
    assert.equal(refreshes, 1, 'failed save refreshes catalog so unsaved title is not left stale');
    assert.equal(pendingDuringRefresh, false, 'pendingRenames was cleared before reprojection');
  } finally {
    await mounted.cleanup();
  }
});
