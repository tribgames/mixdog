import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act, useState } from 'react';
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
/** A composer's own controls: the New Task context bar and the model controls (the pill once the models are listed). */
const controls = (composer) => ({
  contextBar: Boolean(composer.querySelector('.composer-project-context')),
  modelControls: Boolean(composer.querySelector('.composer-model-line-controls, .model-trigger')),
});

test('the first panel: the composer keeps its controls until the panel draws its rows, and never paints without either', async (t) => {
  const view = await setup(t);
  const panes = [
    { leafId: 'cold-draft', selection: { kind: 'new', draftId: 'd-cold' } },
    { leafId: 'cold-session', selection: { kind: 'session', id: 's-cold' } },
  ];
  const cell = (leafId) => view.document.querySelector(`[data-leaf="${leafId}"]`);
  const body = (leafId) => cell(leafId).querySelector('.session-rail-body');
  const composer = (leafId) => cell(leafId).querySelector('[data-conversation]');
  const lapses = [];
  const check = (when) => {
    for (const { leafId, selection } of panes) {
      if (!cell(leafId)) continue;
      const shown = controls(composer(leafId));
      const own = selection.kind === 'new' ? shown.contextBar && shown.modelControls : shown.modelControls;
      if (!own && !panelProject(body(leafId))) lapses.push(`${leafId} ${when}`);
    }
  };
  // Every DOM change React commits is seen in one batch: a frame could paint any of them.
  const observer = new MutationObserver(() => check('in a commit'));
  observer.observe(view.document.body, { childList: true, subtree: true, attributes: true });
  t.after(() => observer.disconnect());
  const { PaneHandOverContext } = await import('./session-rail-layout.ts');
  const coldOutgoing = { leafId: 'cold-outgoing', selection: { kind: 'session', id: 's-cold-out' } };
  const renderCold = (outgoingHandOver) =>
    act(() =>
      view.root.render(
        React.createElement(
          React.Fragment,
          null,
          ...panes.map(({ leafId, selection }) =>
            React.createElement(
              'div',
              { key: leafId, 'data-leaf': leafId },
              view.card(leafId, selection),
              React.createElement('div', { 'data-conversation': '' }, view.conversation(selection, leafId))
            )
          ),
          React.createElement(
            'div',
            { key: coldOutgoing.leafId, 'data-leaf': coldOutgoing.leafId },
            view.card(coldOutgoing.leafId, coldOutgoing.selection),
            React.createElement(
              PaneHandOverContext.Provider,
              { value: outgoingHandOver },
              React.createElement(
                'div',
                { 'data-conversation': '' },
                view.conversation(coldOutgoing.selection, coldOutgoing.leafId)
              )
            )
          )
        )
      )
    );
  renderCold(null);
  // Enter outgoing handover while SessionRail is still unloading/cold so the committed
  // composer state has `shown: false` even though `taken` is true.
  renderCold('outgoing');
  // The panel's module has not arrived: the panel is empty and each composer keeps what it would take.
  assert.equal(panelProject(body('cold-draft')), '');
  assert.deepEqual(
    controls(composer('cold-draft')),
    { contextBar: true, modelControls: true },
    "the draft's pickers and pill"
  );
  assert.equal(controls(composer('cold-session')).modelControls, true, "the session's model pill");
  assert.equal(controls(composer('cold-outgoing')).modelControls, true, 'cold outgoing composer keeps controls');
  check('before the panel loads');
  await import('./SessionRail.tsx');
  await view.settle();
  assert.equal(panelProject(body('cold-draft')), 'draft d-cold', "the draft's rows");
  assert.equal(panelProject(body('cold-session')), 'session s-cold', "the session's rows");
  assert.deepEqual(
    controls(composer('cold-draft')),
    { contextBar: false, modelControls: false },
    'then the composer is bare'
  );
  assert.deepEqual(controls(composer('cold-session')), { contextBar: false, modelControls: false });
  assert.equal(
    controls(composer('cold-outgoing')).modelControls,
    true,
    'resolving the cold rail module mid-handover must not strip controls from the visible outgoing composer'
  );
  assert.equal(body('cold-outgoing').inert, true, 'outgoing session rail host is inert while handover holds');
  check('after the panel loads');
  assert.deepEqual(lapses, [], 'no frame without the controls in either the composer or the panel');
  await act(async () => view.root.render(null));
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

test("a New Task's panel rows follow each pick: project, branch, model, workflow and delegation", async (t) => {
  const view = await setup(t);
  await import('./SessionRail.tsx');
  const selection = { kind: 'new', draftId: 'd-follow' };
  function DraftPane() {
    const [project, setProject] = useState(PROJECTS[0]);
    const [model, setModel] = useState({ provider: MODEL.provider, model: MODEL.model, effort: 'high' });
    const [workflow, setWorkflow] = useState(null);
    const [mode, setMode] = useState('none');
    return React.createElement(
      'div',
      { 'data-leaf': 'follow' },
      view.card('follow', selection),
      view.conversation(selection, 'follow', {
        activeProjectPath: project.path,
        activeProjectLabel: project.name,
        onSelectProject: (path) => setProject(PROJECTS.find((entry) => entry.path === path)),
        onClearProject: () => setProject({ path: '', name: '' }),
        draftModelSelection: model,
        onDraftModelSelection: setModel,
        draftWorkflow: workflow,
        onDraftWorkflow: setWorkflow,
        draftOrchestrationMode: mode,
        onDraftOrchestrationMode: setMode,
      })
    );
  }
  await act(async () => view.root.render(React.createElement(DraftPane)));
  await view.settle();
  const { document } = view;
  const rail = document.querySelector('.session-rail-body');
  const row = (title) => rail.querySelector(`button.session-rail-row.session-rail-pick[title="${title}"]`);
  const text = (title) => row(title).querySelector('.session-rail-cut').textContent;
  const modelText = () => rail.querySelector('.session-rail-model button').textContent;
  const menuItem = (label) =>
    [...document.querySelectorAll('[role^="menuitem"]')].find((item) => item.textContent.trim().startsWith(label));
  // The Project row is the composer's project select.
  const project = () => rail.querySelector('.session-rail-select button.mx-select-trigger');
  const projectText = () => project().querySelector('.mx-select-value').textContent;
  const option = (label) =>
    [...document.querySelectorAll('.mx-menu [role="option"]')].find((item) => item.textContent.trim() === label);
  assert.deepEqual(
    [projectText(), text('Branch and worktree'), text('Workflow'), text('Delegation mode')],
    ['app', 'main', 'Default', 'Solo']
  );
  assert.match(modelText(), /High/);

  await act(async () => project().click());
  await act(async () => option('other').click());
  assert.equal(projectText(), 'other');
  await act(async () => project().click());
  await act(async () => option('No project').click());
  assert.equal(projectText(), 'No project');
  await act(async () => project().click());
  await act(async () => option('app').click());
  assert.equal(projectText(), 'app');

  rail.querySelector('.session-rail-branch').getBoundingClientRect = () => ({
    x: 300,
    y: 400,
    left: 300,
    right: 600,
    top: 400,
    bottom: 428,
    width: 300,
    height: 28,
  });
  await act(async () => row('Branch and worktree').click());
  await act(async () => document.querySelector('.branch-tab-host [data-branch="dev"]').click());
  assert.equal(text('Branch and worktree'), 'dev');

  await act(async () => row('Workflow').click());
  await act(async () => menuItem('Review').click());
  assert.equal(text('Workflow'), 'Review');
  await act(async () => row('Delegation mode').click());
  await act(async () => menuItem('Swarm').click());
  assert.equal(text('Delegation mode'), 'Swarm');

  const { requestOpenModelPicker } = await import('./model-picker-event.ts');
  await act(async () => requestOpenModelPicker());
  const effort = [...document.querySelectorAll('.route-sheet-row')].find((button) =>
    button.textContent.includes('Reasoning effort')
  );
  await act(async () => effort.click());
  await act(async () => menuItem('Low').click());
  await view.settle();
  assert.match(modelText(), /Low/);
  assert.doesNotMatch(modelText(), /High/);
  await act(async () => view.root.render(null));
});

/** Types `text` into the composer of `composer` (its form) and sends it. */
async function runCommand(view, composer, text) {
  const input = composer.querySelector('textarea');
  await act(async () => {
    input.focus();
    Object.getOwnPropertyDescriptor(window.HTMLTextAreaElement.prototype, 'value').set.call(input, text);
    input.setSelectionRange(text.length, text.length);
    input.dispatchEvent(new window.Event('input', { bubbles: true }));
  });
  await act(async () => {
    input.dispatchEvent(new window.KeyboardEvent('keydown', { key: 'Enter', bubbles: true, cancelable: true }));
  });
  await view.settle();
}

test('/persistent in a composer whose panel holds the model picker: it turns Persistent on and off', async (t) => {
  const view = await setup(t);
  await import('./SessionRail.tsx');
  const selection = { kind: 'new', draftId: 'd-persistent' };
  function DraftPane() {
    const [model, setModel] = useState({ provider: MODEL.provider, model: PERSISTENT_MODEL.model, effort: 'low' });
    return React.createElement(
      'div',
      { 'data-leaf': 'persistent' },
      view.card('persistent', selection),
      view.conversation(selection, 'persistent', { draftModelSelection: model, onDraftModelSelection: setModel })
    );
  }
  await act(async () => view.root.render(React.createElement(DraftPane)));
  await view.settle();
  const { document } = view;
  const composer = document.querySelector('[data-leaf="persistent"] form');
  assert.equal(controls(composer).modelControls, false, 'the composer is bare: the panel holds the picker');
  const panelModel = () => document.querySelector('.session-rail-body .session-rail-model');
  assert.match(panelModel().textContent, /Low/);
  await runCommand(view, composer, '/persistent');
  assert.ok(panelModel().querySelector('.persistent-label'), "the panel's picker names Persistent");
  await runCommand(view, composer, '/persistent');
  assert.equal(panelModel().querySelector('.persistent-label'), null);
  assert.match(panelModel().textContent, /High/, 'off lands on the model default level');
  await act(async () => view.root.render(null));
});

/** A session pane whose panel holds the picker, on `model` at `effort`; `setEffort` lists the efforts the session was
 *  asked for, each call held until the test releases it. */
async function sessionPane(t, { model, effort, served }) {
  const view = await setup(t);
  await import('./SessionRail.tsx');
  window.mixdogDesktop.listProviderModels = async () => served();
  const asked = [];
  const held = [];
  const invoke = window.mixdogDesktop.invokeCapability;
  window.mixdogDesktop.invokeCapability = async (request) => {
    if (request.capability !== 'setEffort') return invoke(request);
    asked.push(request.args[0]);
    await new Promise((resolve) => held.push(resolve));
    return { value: request.args[0] };
  };
  const selection = { kind: 'session', id: `s-${model.model}` };
  const snapshot = { sessionId: selection.id, provider: model.provider, model: model.model, effort };
  await act(async () =>
    view.root.render(
      React.createElement(
        'div',
        { 'data-leaf': 'pane' },
        view.card('pane', selection),
        view.conversation(selection, 'pane', { snapshot, routeSnapshot: snapshot })
      )
    )
  );
  await view.settle();
  const composer = view.document.querySelector('[data-leaf="pane"] form');
  assert.equal(controls(composer).modelControls, false, 'the panel holds the picker');
  const panelModel = () => view.document.querySelector('.session-rail-body .session-rail-model');
  const release = () =>
    act(async () => {
      for (const resolve of held.splice(0)) resolve();
      for (let tick = 0; tick < 5; tick += 1) await new Promise((resolve) => setTimeout(resolve, 0));
    });
  return { view, composer, panelModel, asked, release };
}

test('/persistent follows the catalog a picker refreshed: opening the panel picker updates what the command offers', async (t) => {
  const levels = { ...PERSISTENT_MODEL, model: 'gpt-rail-refresh', effortOptions: MODEL.effortOptions };
  let rows = [levels];
  const pane = await sessionPane(t, { model: levels, effort: 'high', served: () => rows });
  await runCommand(pane.view, pane.composer, '/persistent');
  assert.deepEqual(pane.asked, [], 'the model does not offer Persistent yet');
  // The daemon now lists Persistent for the model; opening the panel's picker asks it again.
  rows = [{ ...levels, effortOptions: PERSISTENT_MODEL.effortOptions }];
  const { requestOpenModelPicker } = await import('./model-picker-event.ts');
  await act(async () => requestOpenModelPicker());
  await pane.view.settle();
  await act(async () =>
    pane.view.document.dispatchEvent(new window.KeyboardEvent('keydown', { key: 'Escape', bubbles: true }))
  );
  await runCommand(pane.view, pane.composer, '/persistent');
  assert.deepEqual(pane.asked, ['persistent'], 'the command sees what the refreshed picker offers');
  await pane.release();
  await act(async () => pane.view.root.render(null));
});

test('/persistent right after a pick still on its way acts on the pick: picked on, the command turns it off', async (t) => {
  const pane = await sessionPane(t, {
    model: { ...PERSISTENT_MODEL, model: 'gpt-rail-pending' },
    effort: 'high',
    served: () => [{ ...PERSISTENT_MODEL, model: 'gpt-rail-pending' }],
  });
  const { document } = pane.view;
  // Pick Persistent in the panel; the session has not answered yet.
  await act(async () => document.querySelector('.session-rail-body .session-rail-model button').click());
  const effortRow = [...document.querySelectorAll('.route-sheet-row')].find((row) =>
    row.textContent.includes('Reasoning effort')
  );
  await act(async () => effortRow.click());
  await act(async () => document.querySelector('[data-effort-option="persistent"]').click());
  await pane.view.settle();
  assert.deepEqual(pane.asked, ['persistent']);
  assert.ok(pane.panelModel().querySelector('.persistent-label'), 'the picker previews the pick');
  await runCommand(pane.view, pane.composer, '/persistent');
  assert.deepEqual(pane.asked, ['persistent', 'high'], 'the command turns off what the picker shows on');
  assert.equal(pane.panelModel().querySelector('.persistent-label'), null, 'and the picker shows its change at once');
  assert.match(pane.panelModel().textContent, /High/);
  await pane.release();
  assert.match(pane.panelModel().textContent, /High/, 'the pick answering late does not bring it back');
  await act(async () => pane.view.root.render(null));
});

test("a session's panel rows follow its route: effort, workflow and delegation, each with the model unchanged", async (t) => {
  const view = await setup(t);
  await import('./SessionRail.tsx');
  const selection = { kind: 'session', id: 's-route' };
  // A new snapshot on every render, as each snapshot of a turn reaches the dock.
  const render = (route = {}) => {
    const snapshot = {
      sessionId: 's-route',
      provider: MODEL.provider,
      model: MODEL.model,
      effort: 'high',
      workflow: { id: 'default', name: 'Default' },
      orchestrationMode: 'balanced',
      ...route,
    };
    return act(async () =>
      view.root.render(
        React.createElement(
          'div',
          { 'data-leaf': 'route' },
          view.card('route', selection),
          view.conversation(selection, 'route', { snapshot, routeSnapshot: snapshot })
        )
      )
    );
  };
  const body = () => view.document.querySelector('[data-leaf="route"] .session-rail-body');
  const model = () => body().querySelector('.session-rail-model')?.textContent ?? '';
  const choice = (title) => body().querySelector(`button[title="${title}"] .session-rail-cut`)?.textContent ?? '';
  await render();
  await view.settle();
  assert.match(model(), /Rail draft model.*High/);
  assert.equal(choice('Workflow'), 'Default');
  assert.equal(choice('Delegation mode'), 'Collaborative');
  await render({ effort: 'low' });
  assert.match(model(), /Rail draft model.*Low/, "the model row shows the route's new effort");
  await render({ effort: 'low', orchestrationMode: 'swarm' });
  assert.equal(choice('Delegation mode'), 'Swarm');
  await render({ effort: 'low', orchestrationMode: 'swarm', workflow: { id: 'review', name: 'Review' } });
  assert.equal(choice('Workflow'), 'Review');
  await act(async () => view.root.render(null));
});

test('rail session handover aligns sessionId and reviewSessionId when sessionAddress leads snapshot.sessionId', async (t) => {
  const view = await setup(t);
  await import('./SessionRail.tsx');
  const { defaultSessionLaneStore } = await import('./session-lane-store.ts');
  defaultSessionLaneStore.setShownSessionIds(['s-prev', 's-next']);
  t.after(() => defaultSessionLaneStore.setShownSessionIds([]));
  defaultSessionLaneStore.apply({
    sessionId: 's-prev',
    snapshot: {
      sessionId: 's-prev',
      provider: MODEL.provider,
      model: MODEL.model,
      effort: 'high',
      contextTokens: 200000,
      stats: { currentContextTokens: 40000, currentContextSource: 'last_api_request' },
    },
    frameSource: 'live',
  });
  defaultSessionLaneStore.apply({
    sessionId: 's-next',
    snapshot: {
      sessionId: 's-next',
      provider: MODEL.provider,
      model: MODEL.model,
      effort: 'high',
      contextTokens: 200000,
      stats: { currentContextTokens: 50000, currentContextSource: 'last_api_request' },
    },
    frameSource: 'live',
  });
  const requestedContextSessions = [];
  const origInvoke = window.mixdogDesktop.invokeCapability;
  window.mixdogDesktop.invokeCapability = async (request) => {
    if (request.capability === 'contextStatus') requestedContextSessions.push(request.sessionId);
    return origInvoke(request);
  };
  const selection = { kind: 'session', id: 's-next' };
  const laggedSnapshot = {
    sessionId: 's-prev',
    provider: MODEL.provider,
    model: MODEL.model,
    effort: 'high',
    contextTokens: 200000,
    stats: { currentContextTokens: 40000, currentContextSource: 'last_api_request' },
  };
  await act(async () =>
    view.root.render(
      React.createElement(
        'div',
        { 'data-leaf': 'align' },
        view.card('align', selection),
        view.conversation(selection, 'align', {
          snapshot: laggedSnapshot,
          routeSnapshot: laggedSnapshot,
          sessionAddress: 's-next',
          activeProjectLabel: 'session s-next',
        })
      )
    )
  );
  await view.settle();
  const body = view.document.querySelector('[data-leaf="align"] .session-rail-body');
  assert.equal(panelProject(body), 'session s-next', 'rail mounts into the incoming s-next slot without splitting');
  assert.equal(body.querySelectorAll('[data-category="info"]').length, 1);
  assert.deepEqual(
    requestedContextSessions,
    ['s-next'],
    'ContextSection queries only the aligned incoming session and never the lagged outgoing session'
  );
  await act(async () => view.root.render(null));
});

test('outgoing handover freezes composer controls when the incoming tab uncovers or covers the session rail', async (t) => {
  const view = await setup(t);
  await import('./SessionRail.tsx');
  const { PaneHandOverContext } = await import('./session-rail-layout.ts');
  const { SessionRailCard } = await import('./SessionRailCard.tsx');
  const sOut = { kind: 'session', id: 's-out' };
  const sIn = { kind: 'session', id: 's-in' };
  const render = async ({ covered, handOver }) => {
    await act(async () =>
      view.root.render(
        React.createElement(
          'div',
          { 'data-leaf': 'freeze' },
          React.createElement(SessionRailCard, {
            leafId: 'freeze',
            sessionId: handOver === 'outgoing' ? sIn.id : sOut.id,
            draftId: '',
            width: 400,
            reserve: 0,
            covered,
          }),
          React.createElement(
            PaneHandOverContext.Provider,
            { value: handOver },
            React.createElement('div', { 'data-conversation': 'out' }, view.conversation(sOut, 'freeze'))
          )
        )
      )
    );
    await view.settle();
  };
  await render({ covered: true, handOver: null });
  const composer = () => view.document.querySelector('[data-conversation="out"]');
  assert.equal(
    controls(composer()).modelControls,
    true,
    'covered panel leaves the composer with its own model controls'
  );
  // Incoming tab has its side dock closed (covered flips false): outgoing freeze-frame keeps its own controls
  // while the newly uncovered panel still shows its rows instead of going blank.
  await render({ covered: false, handOver: 'outgoing' });
  assert.equal(
    controls(composer()).modelControls,
    true,
    'outgoing composer must stay frozen instead of stripping model controls mid-handover'
  );
  const body = () => view.document.querySelector('[data-leaf="freeze"] .session-rail-body');
  assert.equal(
    panelProject(body()),
    'session s-out',
    'uncovered session panel stays populated during outgoing handover'
  );
  assert.equal(body().inert, true, 'outgoing session panel host is inert so old rows cannot fire actions');
  // Reverse direction: settled with uncovered rail (composer bare), then incoming tab opens dock (covered=true).
  await render({ covered: false, handOver: null });
  assert.equal(controls(composer()).modelControls, false, 'uncovered panel takes the composer controls');
  assert.equal(body().inert, false, 'settled session panel host is interactive again');
  await render({ covered: true, handOver: 'outgoing' });
  assert.equal(
    controls(composer()).modelControls,
    false,
    'outgoing composer stays bare instead of expanding controls mid-handover when incoming tab covers the panel'
  );
  await act(async () => view.root.render(null));
});

test('PaneWorkspace keeps right and bottom side docks frozen on the outgoing session during handover', async (t) => {
  const view = await setup(t);
  const [
    { PaneWorkspace },
    { createPaneLeaf },
    { usePanePresentation },
    { useSurfaceActive },
    { PaneHandOverContext, sessionRailPlace, useSessionRailSlot },
    { renderPaneSideDockView },
    { setSidePanelPosition },
  ] = await Promise.all([
    import('./PaneWorkspace.tsx'),
    import('./pane-layout.ts'),
    import('./pane-presentation.ts'),
    import('./surface-activity.ts'),
    import('./session-rail-layout.ts'),
    import('./app-shell-side-dock.tsx'),
    import('./side-panel-preferences.ts'),
  ]);
  t.after(() => setSidePanelPosition('right'));

  const sClosed = { kind: 'session', id: 's-closed', title: 'Closed' };
  const sOpen = { kind: 'session', id: 's-open', title: 'Open' };
  const Icon = () => React.createElement('span');
  const context = {
    paneWorkspace: { focusLeaf() {} },
    paneSideDocks: { entryFor: () => ({ open: false, view: null, surface: '', diff: null }) },
    sessionSurfaces: {
      sessionSideSurfaces: new Map(),
      sessionDiffs: new Map(),
      sessionPanelViews: new Map([['s-open', 'source-control']]),
      sessionSurfaceSources: new Map(),
      panelViewFronts: new Set(['s-open']),
      browserSurfaces: { registerSlot() {}, unregisterSlot() {}, refresh() {} },
      terminalSurfaces: { prewarm() {}, registerSlot() {}, unregisterSlot() {}, refresh() {} },
    },
    workbenchSideLayout: { layout: { left: [], right: [['source-control']] } },
    sideViewDescriptors: new Map([['source-control', { id: 'source-control', label: 'Source Control', icon: Icon }]]),
    dockBodyWarm: false,
    closePaneRightRegion() {},
    selectWorkbenchSideView() {},
    moveWorkbenchSideGroup() {},
    moveWorkbenchSideView() {},
    openFileTab() {},
    sideFileGuard: { closeSideFile() {}, closeSideFileTab() {}, openFileInSideDock() {} },
    renderFileProblems: () => null,
    handleFileDirty() {},
    registerEditorSaveHandle() {},
    paneProjectPathFor: () => '',
    renderRightView: () => null,
  };

  for (const placement of ['right', 'bottom']) {
    setSidePanelPosition(placement);
    const presentations = new Map();
    const places = new Map();
    const renderLog = [];
    function Conversation({ id, leafId }) {
      presentations.set(id, usePanePresentation());
      const handOver = React.useContext(PaneHandOverContext);
      const place = sessionRailPlace(useSessionRailSlot(leafId), {
        sessionId: id,
        onScreen: useSurfaceActive(),
        handOver,
      });
      places.set(id, place);
      renderLog.push(`${id}:${handOver}:${place.taken}`);
      return React.createElement('div', { 'data-session': id, 'data-taken': String(place.taken) });
    }
    const noop = () => {};
    const renderActiveTab = async (active) => {
      const leaf = { ...createPaneLeaf(active, 'p-dock'), tabs: [sClosed, sOpen] };
      await act(async () =>
        view.root.render(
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
            renderSideDock: (shown, focused, presented) => renderPaneSideDockView(shown, focused, context, presented),
            renderConversation: (selection, _focused, _focusPane, leafId) =>
              React.createElement(Conversation, { id: selection.id, leafId }),
            onFocusSelection: noop,
          })
        )
      );
    };
    const dock = () => view.document.querySelector('.pane-side-dock');

    // Start settled on sClosed (dock closed).
    await renderActiveTab(sClosed);
    await act(async () => presentations.get('s-closed').ready());
    assert.equal(dock().dataset.open, 'false', `${placement}: settled on s-closed keeps dock closed`);
    assert.equal(dock().dataset.placement, placement);
    assert.equal(dock().hasAttribute('inert'), false);

    // Switch to sOpen: while sOpen is preparing, dock stays closed and inert on sClosed.
    await renderActiveTab(sOpen);
    assert.equal(
      dock().dataset.open,
      'false',
      `${placement}: dock stays closed on outgoing s-closed while s-open prepares`
    );
    assert.equal(dock().hasAttribute('inert'), true, `${placement}: dock is inert during handover`);
    if (placement === 'right') {
      assert.equal(
        places.get('s-open').taken,
        false,
        'right placement: preparing s-open lays out with rail covered (taken=false)'
      );
    } else {
      assert.equal(
        places.get('s-open').taken,
        true,
        'bottom placement: preparing s-open lays out with rail uncovered (taken=true)'
      );
    }

    // Complete handover: dock opens atomically with sOpen, and bottom mode never flips taken=false mid-commit.
    renderLog.length = 0;
    await act(async () => presentations.get('s-open').ready());
    assert.equal(dock().dataset.open, 'true', `${placement}: dock opens on handover commit`);
    assert.equal(dock().hasAttribute('inert'), false, `${placement}: dock is interactive again after handover`);
    if (placement === 'bottom') {
      assert.equal(
        renderLog.includes('s-open:null:false'),
        false,
        'bottom placement: presenting s-open must not emit a transient taken=false render pass'
      );
    }

    // Reverse: sOpen (dock open) -> sClosed (dock closed) keeps dock open while sClosed prepares.
    await renderActiveTab(sClosed);
    assert.equal(
      dock().dataset.open,
      'true',
      `${placement}: dock stays open on outgoing s-open while s-closed prepares`
    );
    assert.equal(dock().hasAttribute('inert'), true, `${placement}: dock is inert during reverse handover`);
    assert.equal(
      places.get('s-closed').taken,
      true,
      `${placement}: preparing s-closed lays out with rail uncovered (taken=true)`
    );

    renderLog.length = 0;
    await act(async () => presentations.get('s-closed').ready());
    assert.equal(dock().dataset.open, 'false', `${placement}: dock closes on reverse handover commit`);
    assert.equal(dock().hasAttribute('inert'), false);
    assert.equal(
      renderLog.includes('s-closed:null:false'),
      false,
      `${placement}: presenting s-closed must not emit a transient taken=false render pass`
    );

    await act(async () => view.root.render(null));
  }

  // File -> session handover must not freeze the dock on the file tab (which lacks a SessionRailCard),
  // so the incoming session lays out with taken=true while preparing and on presentation.
  setSidePanelPosition('bottom');
  const fileTab = { kind: 'file', project: '/p', rel: 'a.ts', title: 'a.ts' };
  const filePresentations = new Map();
  const filePlaces = new Map();
  function FileSwitchConversation({ id, leafId }) {
    filePresentations.set(id, usePanePresentation());
    const place = sessionRailPlace(useSessionRailSlot(leafId), {
      sessionId: id,
      onScreen: useSurfaceActive(),
      handOver: React.useContext(PaneHandOverContext),
    });
    filePlaces.set(id, place);
    return React.createElement('div', { 'data-session': id, 'data-taken': String(place.taken) });
  }
  const renderFilePane = async (active) => {
    const leaf = { ...createPaneLeaf(active, 'p-file'), tabs: [fileTab, sClosed] };
    await act(async () =>
      view.root.render(
        React.createElement(PaneWorkspace, {
          workspace: {
            layout: leaf,
            leaves: [leaf],
            restoredFromStorage: true,
            focusedLeaf: leaf,
            focusedLeafId: leaf.id,
            focusLeaf() {},
            activateTab() {},
            setRatio() {},
          },
          renderActive: () => React.createElement('div', { className: 'file-view' }),
          renderSideDock: (shown, focused, presented) => renderPaneSideDockView(shown, focused, context, presented),
          renderConversation: (selection, _focused, _focusPane, leafId) =>
            React.createElement(FileSwitchConversation, { id: selection.id, leafId }),
          onFocusSelection() {},
        })
      )
    );
  };
  await renderFilePane(fileTab);
  await renderFilePane(sClosed);
  assert.equal(
    filePlaces.get('s-closed').taken,
    true,
    'file -> session handover lays out incoming session with taken=true while preparing'
  );
  await act(async () => filePresentations.get('s-closed').ready());
  assert.equal(
    filePlaces.get('s-closed').taken,
    true,
    'file -> session handover keeps taken=true immediately on presentation'
  );
  await act(async () => view.root.render(null));
});
