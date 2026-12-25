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
      forgetDraftName: () => {},
      freezeDraftName: () => {},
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
test('a New task sends the route its draft resolves to send, never the Main route it only inherits', async () => {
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

  const unpicked = await submitted({ modelSelection: inherited, sentModelSelection: null });
  assert.equal(Object.hasOwn(unpicked, 'route'), false, 'an inherited selection is not sent as the Lead route');

  const picked = await submitted({ modelSelection: inherited, sentModelSelection: inherited });
  assert.deepEqual(picked.route, inherited, "the draft's own model is the route");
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

test('a named draft starts its task under that name, sent as the draft title, and hands the name over', async () => {
  const calls = { drafts: [], staged: [], activated: [], renames: [] };
  const mounted = mountRouting(
    {
      async submitNewTask(_prompt, _options, draft) {
        calls.drafts.push(draft);
        return { accepted: true, sessionId: 's4', snapshot: { sessionId: 's4' } };
      },
      async submitToSession() {
        return true;
      },
    },
    { modelSelection: null, title: 'Release plan' },
    {
      stageCreatedSession: (session) => calls.staged.push([session.id, session.title, session.preview]),
      activateSelection: (selection, title, replaceKey) => calls.activated.push([selection.id, title, replaceKey]),
      forgetDraftName: (draft) => calls.renames.push([draft.draftId, '']),
    }
  );
  try {
    await mounted.render();
    assert.equal(await mounted.submitDraft('draft the release notes'), true);
    assert.equal(calls.drafts[0].title, 'Release plan', 'the core creates the task with the user title');
    assert.deepEqual(calls.staged, [['s4', 'Release plan', 'draft the release notes']]);
    assert.deepEqual(calls.activated, [['s4', 'Release plan', 'new:d1']], 'the tab keeps the name, not the prompt');
    assert.deepEqual(calls.renames, [['d1', '']], 'the name went to the task, not to the next draft');
  } finally {
    await mounted.cleanup();
  }
});

test('an unnamed draft sends no title and leaves titling to the core', async () => {
  const calls = { drafts: [], sessionRenames: [] };
  const mounted = mountRouting(
    {
      async submitNewTask(_prompt, _options, draft) {
        calls.drafts.push(draft);
        return { accepted: true, sessionId: 's5', snapshot: { sessionId: 's5' } };
      },
      async submitToSession() {
        return true;
      },
      async renameSession(sessionId, title) {
        calls.sessionRenames.push([sessionId, title]);
      },
    },
    NO_PICK
  );
  try {
    await mounted.render();
    assert.equal(await mounted.submitDraft('plain prompt'), true);
    assert.equal(Object.hasOwn(calls.drafts[0], 'title'), false);
    assert.deepEqual(calls.sessionRenames, [], 'no title is saved: auto-titling stays on');
  } finally {
    await mounted.cleanup();
  }
});

test('the draft name is held while the first prompt is sent and released after, whatever is selected after', async () => {
  let release = () => {};
  const gate = new Promise((resolve) => {
    release = resolve;
  });
  const calls = { titles: [], freezes: [], draftRenames: [], staged: [] };
  const mounted = mountRouting(
    {
      async submitNewTask(_prompt, _options, draft) {
        calls.titles.push(draft.title);
        await gate;
        return { accepted: true, sessionId: 's7', snapshot: { sessionId: 's7' } };
      },
      async submitToSession() {
        return true;
      },
    },
    { modelSelection: null, title: 'Release plan' },
    {
      stageCreatedSession: (session) => calls.staged.push(session.title),
      freezeDraftName: (draft, frozen) => calls.freezes.push([draft.draftId, frozen]),
      forgetDraftName: (draft) => calls.draftRenames.push([draft.draftId, '']),
    }
  );
  try {
    await mounted.render();
    const sent = mounted.submitDraft('go');
    assert.deepEqual(calls.freezes, [['d1', true]], 'the name is held while the send is pending');
    mounted.refs.selectionRef.current = { kind: 'session', id: 'other' };
    release();
    assert.equal(await sent, true);
    assert.deepEqual(calls.titles, ['Release plan']);
    assert.deepEqual(calls.staged, ['Release plan']);
    assert.equal(calls.freezes.at(-1)[1], false, 'the hold ends once the send settles');
    assert.deepEqual(calls.draftRenames, [['d1', '']], 'the name leaves exactly the draft that was sent');
  } finally {
    await mounted.cleanup();
  }
});

test('a named draft whose send fails keeps its name for the retry', async () => {
  const calls = { titles: [], renames: [], freezes: [] };
  const answers = [
    () => {
      throw new Error('transport closed');
    },
    () => ({ accepted: false, sessionId: '', snapshot: null }),
    () => ({ accepted: true, sessionId: 's6', snapshot: { sessionId: 's6' } }),
  ];
  const mounted = mountRouting(
    {
      async submitNewTask(_prompt, _options, draft) {
        calls.titles.push(draft.title);
        return answers[calls.titles.length - 1]();
      },
      async submitToSession() {
        return true;
      },
    },
    { modelSelection: null, title: 'Release plan' },
    {
      forgetDraftName: (draft) => calls.renames.push([draft.draftId, '']),
      freezeDraftName: (_draft, frozen) => calls.freezes.push(frozen),
    }
  );
  try {
    await mounted.render();
    await assert.rejects(mounted.submitDraft('first'), /transport closed/);
    assert.equal(await mounted.submitDraft('second'), false);
    assert.deepEqual(calls.renames, [], 'a failed send leaves the name with the draft');
    assert.deepEqual(calls.freezes, [true, false, true, false], 'a failed send releases the name for editing');
    assert.equal(await mounted.submitDraft('third'), true);
    assert.deepEqual(calls.titles, ['Release plan', 'Release plan', 'Release plan']);
    assert.deepEqual(calls.renames, [['d1', '']]);
  } finally {
    await mounted.cleanup();
  }
});
