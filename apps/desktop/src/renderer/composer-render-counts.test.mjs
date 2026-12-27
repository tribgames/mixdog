import assert from 'node:assert/strict';
import test from 'node:test';
import { installTestDom } from './test-support/test-dom.mjs';

const PERFORMED_WORK = 1;
const RENDERING_TAGS = new Set([0, 11, 15]);
const renders = new Map();
let commits = 0;
function visit(fiber) {
  for (let f = fiber; f; f = f.sibling) {
    const prev = f.alternate;
    if (prev && f.child === prev.child && !(f.flags & PERFORMED_WORK)) continue;
    if (RENDERING_TAGS.has(f.tag) && f.flags & PERFORMED_WORK) {
      const name = f.type?.displayName || f.type?.name;
      if (name) renders.set(name, (renders.get(name) || 0) + 1);
    }
    visit(f.child);
  }
}
globalThis.__REACT_DEVTOOLS_GLOBAL_HOOK__ = {
  supportsFiber: true,
  renderers: new Map(),
  inject: () => 1,
  checkDCE() {},
  onScheduleFiberRoot() {},
  onCommitFiberRoot: (_id, root) => {
    commits += 1;
    visit(root.current);
  },
  onCommitFiberUnmount() {},
  onPostCommitFiberRoot() {},
};

const { restore } = installTestDom(null, {
  html: '<!doctype html><body><main></main></body>',
  jsdom: { pretendToBeVisual: true },
  expose: ['navigator', 'Node', 'Element', 'HTMLElement', 'MutationObserver', 'sessionStorage'],
  globals: {
    // Files are Node's (jsdom's Blob has no arrayBuffer), so reading is Node's too.
    FileReader: class {
      readAsDataURL(blob) {
        void blob.arrayBuffer().then(
          (buffer) => {
            this.result = `data:${blob.type};base64,${Buffer.from(buffer).toString('base64')}`;
            this.onload?.();
          },
          () => this.onerror?.()
        );
      }
    },
    ResizeObserver: class {
      observe() {}
      unobserve() {}
      disconnect() {}
    },
  },
});
test.after(() => restore());
Object.defineProperty(window.navigator, 'userAgent', { value: 'Electron' });
window.matchMedia = () => ({ matches: false, addEventListener() {}, removeEventListener() {} });
window.HTMLElement.prototype.scrollIntoView = () => {};

const { default: React, act } = await import('react');
const { createRoot } = await import('react-dom/client');
const { Composer } = await import('./Composer.tsx');
const { SteerContext } = await import('./steer-actions.ts');

const CONTROLS = ['ComposerAddMenu', 'ComposerZone', 'ComposerIslandItems'];
const count = (name) => renders.get(name) || 0;

const composerProps = (id, overrides = {}) => ({
  turnBusy: false,
  commandBusy: false,
  transitioning: false,
  focusRequest: 0,
  historyScope: id,
  identityScope: id,
  recoveryScope: id,
  sessionId: id,
  projectScope: 'C:/project',
  hasConversation: true,
  provider: 'openai-oauth',
  model: 'test-model',
  effort: 'medium',
  fast: false,
  fastCapable: false,
  paneActive: true,
  submit: async () => true,
  abort: async () => {},
  invokeResult: (action) => action(),
  applySnapshot() {},
  onNewTask() {},
  onResumeSession() {},
  onOpenSessions() {},
  onOpenProjects() {},
  onOpenSettings() {},
  onOpenCommandSurface() {},
  dropTargetRef: { current: null },
  ...overrides,
});
const capabilities = (voiceInstalled = false) => ({
  invokeCapability: async (request) => {
    if (request.capability === 'getVoiceStatus')
      return { value: { installed: voiceInstalled, enabled: voiceInstalled } };
    if (request.capability === 'transcribeAudio') return { value: 'first words' };
    if (request.capability === 'skillsStatus') return { value: { skills: [] } };
    return { value: {} };
  },
  readCapabilities: async (requests) => requests.map(() => ({ ok: true, value: { skills: [] } })),
  searchProjectFiles: async () => [],
  rendererDiagnostic() {},
});
const mountComposer = () => {
  const host = document.createElement('main');
  document.body.append(host);
  const root = createRoot(host);
  return {
    render: (element) => act(async () => root.render(element)),
    cleanup: async () => {
      await act(async () => root.unmount());
      host.remove();
    },
  };
};
const sendButton = () => document.querySelector('.send-button');
const field = () => document.querySelector('textarea');
const settle = (ms = 30) => act(async () => new Promise((resolve) => window.setTimeout(resolve, ms)));
const click = (node) => act(async () => node.click());

async function mountDraftComposer(id) {
  window.mixdogDesktop = capabilities();
  const submitted = [];
  let finishSubmit = () => {};
  const baseProps = composerProps(id, {
    draftMode: true,
    promptHistoryList: ['recalled prompt'],
    submit: (content) => {
      submitted.push(content);
      return new Promise((resolve) => {
        finishSubmit = () => resolve(true);
      });
    },
  });
  const root = createRoot(document.querySelector('main'));
  await act(async () => root.render(React.createElement(Composer, baseProps)));
  const input = document.querySelector('textarea');
  return {
    root,
    baseProps,
    submitted,
    input,
    finishSubmit: () => finishSubmit(),
    send: () => document.querySelector('.send-button'),
    snapshot: () => ({ controls: CONTROLS.map(count), send: count('SendButton') }),
    type: (value) =>
      act(async () => {
        input.focus();
        Object.getOwnPropertyDescriptor(window.HTMLTextAreaElement.prototype, 'value').set.call(input, value);
        input.setSelectionRange(value.length, value.length);
        input.dispatchEvent(new window.Event('input', { bubbles: true }));
      }),
    unmount: () => act(async () => root.unmount()),
  };
}

test('a key is one commit: the caret it leaves and the palettes it resets run the composer no second time', async () => {
  const view = await mountDraftComposer('render-count-caret');
  const { input, type } = view;
  const released = () =>
    act(async () => input.dispatchEvent(new window.KeyboardEvent('keyup', { key: 'l', bubbles: true })));
  try {
    await type('h');
    await released();
    for (const value of ['he', 'hel', 'hell']) {
      const before = commits;
      await type(value);
      await released();
      assert.equal(commits, before + 1, value);
    }
    // A caret that did move is followed: the slash list opens only with the caret at the end of the draft.
    const listed = () => document.querySelectorAll('.slash-palette [role="option"]').length;
    await type('/');
    assert.ok(listed() > 0, 'the slash list is open');
    input.setSelectionRange(0, 0);
    await released();
    assert.equal(listed(), 0, 'and closes as the caret leaves the end');
  } finally {
    await view.unmount();
  }
});

test('a running turn’s snapshots that change nothing the composer shows leave it alone', async () => {
  const option = (model, display) => ({
    provider: 'openai-oauth',
    model,
    display,
    effortOptions: [{ value: 'medium', label: 'Medium' }],
    fastCapable: false,
    fastEfforts: [],
    fastPreferred: false,
    modelParameterOptions: [],
    parameterVariants: [],
    defaultModelParameters: {},
    savedModelParameters: {},
  });
  const host = capabilities();
  window.mixdogDesktop = {
    ...host,
    listProviderModels: async () => [option('test-model', 'Test Model'), option('other-model', 'Other Model')],
    invokeCapability: async (request) =>
      request.capability === 'getProviderSetup'
        ? { value: { oauth: [{ id: 'openai-oauth', authenticated: true }] } }
        : host.invokeCapability(request),
  };
  const { ConversationComposerDock } = await import('./conversation-pane-composer-dock.tsx');
  const { storeWorkflowOptions } = await import('./workflow-options-cache.ts');
  storeWorkflowOptions([
    { value: 'default', label: 'Default', active: true },
    { value: 'review', label: 'Review', active: false },
  ]);
  const noop = () => {};
  const handlers = new Map();
  const actions = new Proxy(
    {},
    {
      get: (_, name) => {
        if (!handlers.has(name)) handlers.set(name, name === 'composerInvokeResult' ? (action) => action() : noop);
        return handlers.get(name);
      },
    }
  );
  const NONE = [];
  const wrapSubmit = (submit) => submit;
  const dropTargetRef = { current: null };
  // As the conversation draws it on each snapshot of a turn: a new snapshot, island and submission every time.
  const dock = (settledItems, { model = 'test-model', busy = true, ...route } = {}) => {
    const snapshot = {
      sessionId: 'streaming',
      provider: 'openai-oauth',
      model,
      effort: 'medium',
      busy,
      workflow: { id: 'default', name: 'Default' },
      orchestrationMode: 'balanced',
      ...route,
    };
    return React.createElement(ConversationComposerDock, {
      snapshot,
      routeSnapshot: snapshot,
      sessionAddress: 'streaming',
      transitioning: false,
      composerFocusRequest: 0,
      projects: NONE,
      showProjectSelector: false,
      activeProjectPath: '',
      activeProjectLabel: '',
      onClearProject: noop,
      onSelectProject: noop,
      draftWorkflow: null,
      draftOrchestrationMode: null,
      draftModelSelection: null,
      contextIndicator: null,
      usageReadout: null,
      goalIsland: null,
      paneLeafId: '',
      draftMode: false,
      draftId: '',
      agentMode: false,
      reviewActive: true,
      dropTargetRef,
      routeProject: '',
      island: { wrapSubmit, approval: null, islandFlash: null, quotaCard: null, quotaResume: null },
      submission: {
        goalSubmissionId: '',
        reviewItems: NONE,
        steerItems: NONE,
        pendingPromptIds: NONE,
        holdSlashCommand: noop,
        actions,
      },
      settledItems,
      openFile: noop,
      recoveryScope: 'streaming',
      heldItems: NONE,
      hasConversation: true,
    });
  };
  const { setHistoryPositions } = await import('../../../../packages/protocol-client/src/rows.ts');
  const userPrompt = (id, text) => setHistoryPositions({ id, kind: 'user', text }, id, id);
  const prompt = userPrompt('p1', 'run the steps');
  const tool = (id) => ({ id, kind: 'tool', name: 'read', status: 'done' });
  const turn = [prompt, tool('t1'), tool('t2'), { id: 'a1', kind: 'assistant', text: 'Step 2' }];
  // Esc-Esc lists the prompts the conversation can be rewound to.
  const recalled = async () => {
    await act(async () => {
      for (let press = 0; press < 2; press += 1)
        field().dispatchEvent(new window.KeyboardEvent('keydown', { key: 'Escape', bubbles: true, cancelable: true }));
    });
    const listed = document.querySelector('.message-selector')?.textContent ?? '';
    await act(async () =>
      field().dispatchEvent(new window.KeyboardEvent('keydown', { key: 'Escape', bubbles: true, cancelable: true }))
    );
    return listed;
  };
  const shownModel = () => document.querySelector('.model-trigger')?.textContent ?? '';
  const mounted = mountComposer();
  try {
    await mounted.render(dock([prompt]));
    await settle();
    const before = count('Composer');
    await mounted.render(dock(turn.slice(0, 2)));
    await mounted.render(dock(turn.slice(0, 3)));
    await mounted.render(dock(turn));
    assert.equal(count('Composer'), before, 'tool and reply items of the turn do not draw the composer again');

    // Between turns (Esc stops a running one): the recall list and the model as the composer shows them.
    await mounted.render(dock(turn, { busy: false }));
    assert.match(await recalled(), /run the steps/);
    await mounted.render(dock([...turn, userPrompt('p2', 'a second prompt')], { busy: false }));
    assert.match(await recalled(), /run the steps.*a second prompt/s, 'a new prompt reaches the recall list');
    assert.match(shownModel(), /Test Model/);
    await mounted.render(dock(turn, { model: 'other-model', busy: false }));
    assert.match(shownModel(), /Other Model/, 'the composer shows the new model');

    // The model menu's workflow and delegation rows follow the route with the model unchanged.
    const menuRows = async (route) => {
      await mounted.render(dock(turn, { busy: false, ...route }));
      await click(document.querySelector('.model-trigger'));
      const rows = [...document.querySelectorAll('.route-sheet-rows > .route-sheet-row')]
        .map((row) => row.textContent.trim())
        .filter((text) => /^(Workflow|Delegation mode)/.test(text));
      await click(document.querySelector('.model-trigger'));
      return rows;
    };
    // Each step changes one field of the step before.
    assert.deepEqual(await menuRows({}), ['WorkflowDefault', 'Delegation modeCollaborative']);
    assert.deepEqual(await menuRows({ orchestrationMode: 'swarm' }), ['WorkflowDefault', 'Delegation modeSwarm']);
    assert.deepEqual(await menuRows({ orchestrationMode: 'swarm', pendingWorkflowSwitch: true }), [
      'WorkflowDefault · From the next response',
      'Delegation modeSwarm',
    ]);
    assert.deepEqual(
      await menuRows({
        orchestrationMode: 'swarm',
        pendingWorkflowSwitch: true,
        workflow: { id: 'review', name: 'Review' },
      }),
      ['WorkflowReview · From the next response', 'Delegation modeSwarm']
    );
  } finally {
    await mounted.cleanup();
  }
});

test('a restored draft reaches the editor and the send disc: handoff restore, then a saved draft after a tab switch', async () => {
  window.mixdogDesktop = capabilities();
  const handoff = { current: null };
  const steer = { actions: { sendNow() {}, cancel() {}, retry() {} }, draft: handoff };
  const mounted = mountComposer();
  const render = (id) =>
    mounted.render(
      React.createElement(SteerContext.Provider, { value: steer }, React.createElement(Composer, composerProps(id)))
    );
  const restore = async (value, options) => {
    let accepted;
    await act(async () => {
      accepted = handoff.current.restore(value, options);
    });
    return accepted;
  };
  try {
    await render('restore-a');
    assert.ok(handoff.current, 'the composer registers its draft handoff');
    assert.equal(sendButton().disabled, true);

    // A message taken back from the transcript returns to the empty editor.
    assert.equal(await restore({ text: 'taken back' }, { ifEmpty: true }), true);
    assert.equal(field().value, 'taken back');
    assert.equal(sendButton().disabled, false);
    // `ifEmpty` leaves a draft in use alone; plain restore goes before it.
    assert.equal(await restore({ text: 'again' }, { ifEmpty: true }), false);
    assert.equal(field().value, 'taken back');
    assert.equal(await restore({ text: 'first' }), true);
    assert.equal(field().value, 'first\ntaken back');
    // `replace` edits a previous message in place of the whole draft.
    assert.equal(await restore({ text: 'edited' }, { replace: true }), true);
    assert.equal(field().value, 'edited');
    assert.equal(sendButton().disabled, false);

    // A tab switch parks the draft; coming back restores it and the disc.
    await render('restore-b');
    assert.equal(field().value, '');
    assert.equal(sendButton().disabled, true);
    await render('restore-a');
    assert.equal(field().value, 'edited');
    assert.equal(sendButton().disabled, false);

    // Replacing with an empty message empties the disc again.
    assert.equal(await restore({ text: '' }, { replace: true }), true);
    assert.equal(sendButton().disabled, true);
  } finally {
    await mounted.cleanup();
  }
});
