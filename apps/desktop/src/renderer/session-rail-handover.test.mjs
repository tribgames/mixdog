import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import { installTestDom } from './test-support/test-dom.mjs';
import { sessionRailSlot } from './session-rail-layout.ts';

// The session panel beside the conversation its pane shows: on the first
// panel, through a pane's hand-over between two conversations, and as a New
// Task's picks change. The first test needs the panel's module not yet loaded:
// it runs first in this file's process.

const MODEL = {
  provider: 'openai',
  model: 'gpt-rail-draft',
  display: 'Rail draft model',
  effortOptions: [
    { value: 'high', label: 'High' },
    { value: 'low', label: 'Low' },
  ],
  fastCapable: false,
  fastEfforts: [],
  fastPreferred: false,
  modelParameterOptions: [],
  parameterVariants: [],
  defaultModelParameters: {},
  savedModelParameters: {},
};
/** A model that offers Persistent reasoning past its levels. */
const PERSISTENT_MODEL = {
  ...MODEL,
  model: 'gpt-rail-persistent',
  display: 'Rail persistent model',
  effortOptions: [...MODEL.effortOptions, { value: 'persistent', label: 'Persistent' }],
};
const PROJECTS = [
  { path: 'C:/work/app', name: 'app' },
  { path: 'C:/work/other', name: 'other' },
];
const branch = (name, current = false) => ({ name, current, remote: false, upstream: '' });
const PROJECT_MENU = {
  workspace: {
    projectPath: 'C:/work/app',
    repoCommonDir: 'C:/work/app/.git',
    cwd: 'C:/work/app',
    worktreeId: null,
    branch: 'main',
    baseCommit: null,
    mergeTarget: 'main',
    revision: 0,
    transition: { state: 'idle', txId: null },
  },
  branches: [branch('main', true), branch('dev')],
  occupancy: [
    { branch: 'main', kind: 'current' },
    { branch: 'dev', kind: 'free' },
  ],
  retainedWorktree: null,
};

async function setup(t) {
  const { document, root } = installTestDom(t, {
    rootId: 'root',
    expose: ['navigator', 'Element', 'HTMLElement', 'Node', 'Event', 'CustomEvent', 'MutationObserver'],
  });
  const noop = () => {};
  window.mixdogDesktop = {
    rendererDiagnostic: noop,
    listProviderModels: async () => [MODEL, PERSISTENT_MODEL],
    sessionStreamPosition: async () => ({ epoch: 'unfed', seq: 1, order: 1 }),
    invokeCapability: async (request) => {
      if (request.capability === 'getProviderSetup') return { value: { api: [{ id: 'openai', authenticated: true }] } };
      if (request.capability === 'getProjectBranchMenu') return { value: PROJECT_MENU };
      return { value: null };
    },
  };
  window.matchMedia ??= () => ({ matches: false, addEventListener() {}, removeEventListener() {} });
  window.requestAnimationFrame ??= globalThis.requestAnimationFrame;
  window.cancelAnimationFrame ??= globalThis.cancelAnimationFrame;
  if (!globalThis.getComputedStyle) {
    globalThis.getComputedStyle = window.getComputedStyle.bind(window);
    t.after(() => delete globalThis.getComputedStyle);
  }
  window.HTMLElement.prototype.scrollIntoView ??= noop;
  // React's input-event fallback for an engine without `input` events, which jsdom looks like to it.
  window.HTMLElement.prototype.attachEvent ??= noop;
  window.HTMLElement.prototype.detachEvent ??= noop;
  const { ConversationComposerDock } = await import('./conversation-pane-composer-dock.tsx');
  const { SessionRailCard } = await import('./SessionRailCard.tsx');
  const { storeWorkflowOptions } = await import('./workflow-options-cache.ts');
  const { clearBranchMenuCache } = await import('./branch-menu.tsx');
  clearBranchMenuCache();
  storeWorkflowOptions([
    { value: 'default', label: 'Default', active: true },
    { value: 'review', label: 'Review', active: false },
  ]);
  const actionCache = new Map();
  const actions = new Proxy(
    {},
    {
      get: (_, name) => {
        if (!actionCache.has(name))
          actionCache.set(name, name === 'composerInvokeResult' ? (action) => action() : noop);
        return actionCache.get(name);
      },
    }
  );
  const island = {
    wrapSubmit: (submit) => submit,
    approval: null,
    islandFlash: null,
    quotaCard: null,
    quotaResume: null,
  };
  const submission = {
    goalSubmissionId: '',
    reviewItems: [],
    steerItems: [],
    pendingPromptIds: [],
    holdSlashCommand: noop,
    actions,
  };
  /** Each conversation has a distinct project name so the panel identifies which conversation it shows. */
  const conversation = (selection, leafId, overrides = {}) => {
    const draft = selection.kind === 'new';
    const projectPath = draft ? PROJECTS[0].path : `C:/work/${selection.id}`;
    const projectLabel = draft ? `draft ${selection.draftId}` : `session ${selection.id}`;
    const snapshot = draft
      ? {}
      : { sessionId: selection.id, provider: MODEL.provider, model: MODEL.model, effort: 'high' };
    return React.createElement(ConversationComposerDock, {
      snapshot,
      routeSnapshot: snapshot,
      sessionAddress: draft ? '' : selection.id,
      transitioning: false,
      composerFocusRequest: 0,
      projects: draft ? PROJECTS : [{ path: projectPath, name: projectLabel }],
      showProjectSelector: draft,
      activeProjectPath: projectPath,
      activeProjectLabel: projectLabel,
      onClearProject: noop,
      onSelectProject: noop,
      draftWorkflow: null,
      onDraftWorkflow: draft ? noop : undefined,
      draftOrchestrationMode: draft ? 'none' : null,
      onDraftOrchestrationMode: draft ? noop : undefined,
      draftModelSelection: draft ? { provider: MODEL.provider, model: MODEL.model, effort: 'high' } : null,
      onDraftModelSelection: draft ? noop : undefined,
      contextIndicator: null,
      usageReadout: null,
      goalIsland: null,
      onAddProject: noop,
      paneLeafId: leafId,
      draftMode: draft,
      draftId: draft ? selection.draftId : '',
      agentMode: false,
      reviewActive: true,
      dropTargetRef: { current: null },
      routeProject: projectPath,
      island,
      submission,
      settledItems: [],
      openFile: noop,
      recoveryScope: `${leafId}:${draft ? selection.draftId : selection.id}`,
      hasConversation: !draft,
      ...overrides,
    });
  };
  const card = (leafId, selection) =>
    React.createElement(SessionRailCard, {
      leafId,
      sessionId: selection.kind === 'session' ? selection.id : '',
      draftId: selection.kind === 'new' ? selection.draftId : '',
      width: 400,
      reserve: 0,
    });
  const settle = () =>
    act(async () => {
      for (let tick = 0; tick < 5; tick += 1) await new Promise((resolve) => setTimeout(resolve, 0));
    });
  return { document, root, conversation, card, settle };
}

/** What a panel body holds: its Info's Project text (a draft's project select, or a session's row when it cannot be
 *  moved), '' while it has no rows. */
const panelProject = (body) =>
  body.querySelector(
    '[data-category="info"] :is(.session-rail-select .mx-select-value, .session-rail-row[title="Project"] .session-rail-cut)'
  )?.textContent ?? '';
/** A composer's own controls: a new task's project picker and the model's place (its pill once the models are listed). */
const controls = (composer) => ({
  contextBar: Boolean(composer.querySelector('.composer-project-context')),
  modelControls: Boolean(composer.querySelector('[data-item="model"]')),
});

/** One pane of the real workspace with its panel, each conversation answering for when it can be shown. */
async function handOverPane(t) {
  const view = await setup(t);
  await import('./SessionRail.tsx');
  const { flushSync } = await import('react-dom');
  const { PaneWorkspace } = await import('./PaneWorkspace.tsx');
  const { createPaneLeaf } = await import('./pane-layout.ts');
  const { usePanePresentation } = await import('./pane-presentation.ts');
  const { navigationKey } = await import('./text-format.ts');
  const presentations = new Map();
  function Conversation({ selection, leafId }) {
    // Heard: the conversation calls ready itself, here when the test says its rows have landed.
    presentations.set(navigationKey(selection), usePanePresentation());
    return React.createElement('div', { 'data-conv': navigationKey(selection) }, view.conversation(selection, leafId));
  }
  const noop = () => {};
  const tabs = [
    { kind: 'new', draftId: 'd-hand' },
    { kind: 'session', id: 's-a' },
    { kind: 'session', id: 's-b' },
  ];
  const render = (active) => {
    const leaf = { ...createPaneLeaf(active, 'pane-h'), tabs };
    return view.root.render(
      React.createElement(PaneWorkspace, {
        workspace: {
          layout: leaf,
          leaves: [leaf],
          restoredFromStorage: true,
          focusedLeaf: leaf,
          focusedLeafId: leaf.id,
          focusLeaf: noop,
          activateTab: noop,
          setRatio: noop,
        },
        renderActive: () => null,
        renderSideDock: (shown) => view.card(shown.id, active),
        renderConversation: (selection, _focused, _focusPane, leafId) =>
          React.createElement(Conversation, { selection, leafId }),
        onFocusSelection: noop,
      })
    );
  };
  const body = () => view.document.querySelector('.session-rail-body');
  const composer = (selection) => view.document.querySelector(`[data-conv="${navigationKey(selection)}"]`);
  const preparing = () => view.document.querySelectorAll('.persistent-pane-surface[data-preparing]').length;
  /** The pane shows `selection`, with its panel. */
  const show = async (selection) => {
    await act(async () => render(selection));
    await view.settle();
    presentations.get(navigationKey(selection))?.ready();
    await view.settle();
  };
  /** Switches to `selection`; `during` sees each commit until its conversation says it can be shown, then that
   *  commit is returned as painted. */
  const switchTo = async (selection, during) => {
    await act(async () => {
      flushSync(() => render(selection));
      during('the commit of the switch');
    });
    await view.settle();
    during('while the conversation switched to prepares');
    let handed;
    await act(async () => {
      flushSync(() => presentations.get(navigationKey(selection)).ready());
      handed = { preparing: preparing(), project: panelProject(body()), composer: controls(composer(selection)) };
    });
    await view.settle();
    return handed;
  };
  return { ...view, body, composer, preparing, show, switchTo, tabs };
}

for (const [name, fromIndex, toIndex] of [
  ['draft to session', 0, 1],
  ['session to session', 1, 2],
  ['session to draft', 2, 0],
]) {
  test(`a hand-over ${name}: the panel keeps the conversation the pane shows until the pane changes, then both change together`, async (t) => {
    const pane = await handOverPane(t);
    const from = pane.tabs[fromIndex];
    const to = pane.tabs[toIndex];
    const label = (selection) => (selection.kind === 'new' ? `draft ${selection.draftId}` : `session ${selection.id}`);
    await pane.show(from);
    assert.equal(pane.preparing(), 0);
    assert.equal(panelProject(pane.body()), label(from));
    const before = controls(pane.composer(from));
    assert.deepEqual(
      before,
      { contextBar: false, modelControls: false },
      'the shown composer is bare beside its panel'
    );
    const handed = await pane.switchTo(to, (when) => {
      const slot = sessionRailSlot('pane-h');
      assert.deepEqual(
        [slot.sessionId, slot.draftId],
        to.kind === 'new' ? ['', to.draftId] : [to.id, ''],
        `${when}: the tab in front is already ${label(to)}`
      );
      assert.equal(pane.preparing(), 1, `${when}: the pane still shows ${label(from)}`);
      assert.equal(panelProject(pane.body()), label(from), `${when}: the panel too`);
      assert.equal(pane.body().querySelectorAll('[data-category="info"]').length, 1, `${when}: one Info`);
      assert.deepEqual(
        controls(pane.composer(from)),
        before,
        `${when}: the shown composer neither gains nor loses controls`
      );
    });
    assert.deepEqual(
      handed,
      { preparing: 0, project: label(to), composer: { contextBar: false, modelControls: false } },
      'the commit that hands the pane over hands the panel over, its composer bare from its first frame'
    );
    await act(async () => pane.root.render(null));
  });
}
