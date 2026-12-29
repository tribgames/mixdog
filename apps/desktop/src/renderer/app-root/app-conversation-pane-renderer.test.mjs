import test from 'node:test';
import assert from 'node:assert/strict';
import { act } from 'react';
import { createRoot } from 'react-dom/client';
import { installTestDom } from '../test-support/test-dom.mjs';
import { createPaneConversationRenderer } from './app-conversation-pane-renderer.tsx';

function setupPaneRenderer() {
  const { dom } = installTestDom(null, {
    html: '<!doctype html><html><body><div id="root"></div></body></html>',
    jsdom: { url: 'about:blank' },
    expose: ['navigator', 'HTMLElement', 'Element', 'Event', 'CustomEvent', 'MutationObserver'],
    actEnvironment: false,
  });
  globalThis.ResizeObserver = class {
    observe() {}
    unobserve() {}
    disconnect() {}
  };
  globalThis.requestAnimationFrame = (cb) => setTimeout(cb, 0);
  globalThis.cancelAnimationFrame = (id) => clearTimeout(id);
  dom.window.requestAnimationFrame = globalThis.requestAnimationFrame;
  dom.window.cancelAnimationFrame = globalThis.cancelAnimationFrame;
  // The composer island reads the reduced-motion preference.
  dom.window.matchMedia = () => ({ matches: false, addEventListener() {}, removeEventListener() {} });
  globalThis.window.mixdogDesktop = {
    invokeCapability: async () => ({}),
  };
  globalThis.IS_REACT_ACT_ENVIRONMENT = true;

  let paneSubmitCalls = 0;
  let paneDraftSubmitCalls = 0;
  let defaultSubmitCalls = 0;

  const tabCalls = [];
  const dockCalls = [];
  const baseOptions = {
    conversationHandoff: null,
    resolvedDraftPrefsFor: () => ({
      projectPath: '/projects/draft',
      modelSelection: null,
      workflow: null,
      orchestrationMode: 'none',
    }),
    sessions: [{ id: 'session-123', title: 'My Work Session', projectPath: '/projects/active' }],
    registeredProjectPath: (path) => path,
    projectChromeLabel: (path) => path.replace('/projects/', ''),
    selectedSession: undefined,
    headerTitleEditingSessionId: '',
    headerTitleDraft: '',
    headerTitleInvalid: false,
    openHeaderTitleEditor: () => {},
    setHeaderTitleDraft: () => {},
    commitHeaderTitleEditor: () => {},
    closeHeaderTitleEditor: () => {},
    requestedSessionId: '',
    invokeResult: async () => undefined,
    errors: [],
    paneSubmitFor: (sessionId) => {
      paneSubmitCalls += 1;
      return async () => `paneSubmit:${sessionId}`;
    },
    paneDraftSubmitFor: (selection, leafId) => {
      paneDraftSubmitCalls += 1;
      return async () => `paneDraftSubmit:${selection.kind}:${leafId}`;
    },
    submit: async () => {
      defaultSubmitCalls += 1;
      return 'defaultSubmit';
    },
    applySnapshot: () => {},
    composerFocusRequest: 0,
    conversationNewTask: () => {},
    conversationClearToNewTask: () => {},
    conversationClearProject: () => {},
    conversationResumeSession: () => {},
    openSidebar: () => {},
    conversationOpenProjects: () => {},
    openSettings: () => {},
    projects: [],
    stageNewTaskModelSelection: () => {},
    rememberSessionRouteForNextTask: () => {},
    stageNewTaskWorkflow: () => {},
    stageNewTaskOrchestrationMode: () => {},
    conversationSelectProject: () => {},
    openConversationCommandSurface: () => {},
    openFileTab: (...args) => tabCalls.push(args),
    replaceWithInheritedSession: async () => {},
  };
  const renderer = createPaneConversationRenderer({
    ...baseOptions,
    openFileInSideDock: (...args) => dockCalls.push(args),
  });
  const root = createRoot(dom.window.document.getElementById('root'));
  return {
    dom,
    root,
    renderer,
    baseOptions,
    tabCalls,
    dockCalls,
    counts: {
      paneSubmit: () => paneSubmitCalls,
      paneDraftSubmit: () => paneDraftSubmitCalls,
      defaultSubmit: () => defaultSubmitCalls,
    },
  };
}

test('createPaneConversationRenderer titles each pane and routes its submit by selection', async () => {
  const { root, renderer, counts } = setupPaneRenderer();

  // 1. Render draft pane
  const draftElement = renderer({ kind: 'new' }, true, () => {}, 'leaf-1');
  await act(async () => {
    root.render(draftElement);
  });
  assert.equal(draftElement.props.title, 'New task');
  assert.equal(await draftElement.props.conversationProps.submit(), 'paneDraftSubmit:new:leaf-1');

  // 2. Render session pane
  const sessionElement = renderer({ kind: 'session', id: 'session-123' }, true, () => {}, 'leaf-1');
  await act(async () => {
    root.render(sessionElement);
  });
  assert.equal(sessionElement.props.title, 'My Work Session');
  assert.equal(sessionElement.props.projectLabel, 'active');
  assert.equal(await sessionElement.props.conversationProps.submit(), 'paneSubmit:session-123');

  // 3. Pinned title takes precedence over catalog title
  const pinnedSessionElement = renderer(
    { kind: 'session', id: 'session-123', title: 'Pinned Title' },
    true,
    () => {},
    'leaf-1'
  );
  assert.equal(pinnedSessionElement.props.title, 'Pinned Title');

  // 4. Missing session falls back to 'Untitled session' and routes to session submit
  const missingSessionElement = renderer({ kind: 'session', id: 'session-missing' }, true, () => {}, 'leaf-1');
  assert.equal(missingSessionElement.props.title, 'Untitled session');
  assert.equal(await missingSessionElement.props.conversationProps.submit(), 'paneSubmit:session-missing');

  // 5. Fallback selection routes to default submit without evaluating paneSubmitFor or paneDraftSubmitFor
  const recordedPaneSubmitCalls = counts.paneSubmit();
  const recordedPaneDraftSubmitCalls = counts.paneDraftSubmit();
  const fallbackElement = renderer({ kind: 'project', path: '/projects/active' }, true, () => {}, 'leaf-1');
  assert.equal(fallbackElement.props.title, 'New task');
  assert.equal(await fallbackElement.props.conversationProps.submit(), 'defaultSubmit');
  assert.equal(counts.paneSubmit(), recordedPaneSubmitCalls);
  assert.equal(counts.paneDraftSubmit(), recordedPaneDraftSubmitCalls);
  assert.equal(counts.defaultSubmit(), 1);

  await act(async () => {
    root.unmount();
  });
});

test("a draft pane's pickers stage its own draft whether or not the pane has focus", () => {
  const { baseOptions } = setupPaneRenderer();
  const calls = [];
  const renderer = createPaneConversationRenderer({
    ...baseOptions,
    conversationSelectProject: (...args) => calls.push(['project', ...args]),
    conversationClearProject: (...args) => calls.push(['clear', ...args]),
    stageNewTaskModelSelection: (...args) => calls.push(['model', ...args]),
    stageNewTaskWorkflow: (...args) => calls.push(['workflow', ...args]),
    stageNewTaskOrchestrationMode: (...args) => calls.push(['mode', ...args]),
  });
  const props = renderer({ kind: 'new', draftId: 'draft-b' }, false, () => {}, 'leaf-2').props.conversationProps;
  props.onSelectProject('C:/p');
  props.onClearProject();
  props.onDraftModelSelection({ provider: 'p', model: 'm' });
  props.onDraftWorkflow({ id: 'w', name: 'W' });
  props.onDraftOrchestrationMode('swarm');
  assert.deepEqual(calls, [
    ['project', 'C:/p', 'draft-b'],
    ['clear', 'draft-b'],
    ['model', { provider: 'p', model: 'm' }, 'draft-b'],
    ['workflow', { id: 'w', name: 'W' }, 'draft-b'],
    ['mode', 'swarm', 'draft-b'],
  ]);
});
