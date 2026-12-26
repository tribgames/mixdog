import assert from 'node:assert/strict';
import { act } from 'react';
import { installTestDom, toolModulesSource } from './test-support/test-dom.mjs';
const { dom } = installTestDom(null, {
  html: '<!doctype html><html><body></body></html>',
  jsdom: { url: 'https://mixdog.test/', pretendToBeVisual: true },
  expose: ['HTMLElement', 'HTMLInputElement', 'HTMLTextAreaElement', 'Event', 'CustomEvent'],
});
// jsdom has no layout: the model catalog scrolls its pick into view.
dom.window.HTMLElement.prototype.scrollIntoView = () => {};
const { createRoot } = await import('react-dom/client');
const { AgentProfilePane, AgentProfileForm } = await import('./AgentProfilePane.tsx');
const { AgentPanel } = await import('./RoutinesPane.tsx');
const { useDockPanelActions } = await import('./dock-panel-actions.ts');
const { BOT_DELETED_EVENT, agentContactMenuItems, resetConversation } = await import('./agent-profile-actions.ts');
const { publishAgentModeSessions } = await import('./agent-chat-mode.ts');
const { agentPanelTab, openAgentProfile, setAgentPanelTab, OPEN_AGENT_PANEL_EVENT } = await import(
  './agent-panel-tab.ts'
);
const models = [
  { provider: 'openai', model: 'test-model', display: 'Test model', effortOptions: [] },
  { provider: 'anthropic', model: 'second-model', display: 'Second model', effortOptions: [] },
];
function harness(t) {
  const host = document.createElement('main');
  document.body.append(host);
  const root = createRoot(host);
  t.after(async () => {
    await act(async () => root.unmount());
    host.remove();
  });
  return async (element) => act(async () => root.render(element));
}
const settle = () => act(async () => new Promise((resolve) => setTimeout(resolve, 0)));
// 외형 (the face editor) is folded until its row is opened.
const lookToggle = () => document.querySelector('.agent-profile .agent-create-section button[aria-expanded]');
const openLook = () => act(async () => lookToggle().click());
async function type(input, value) {
  const proto =
    input instanceof dom.window.HTMLTextAreaElement ? dom.window.HTMLTextAreaElement : dom.window.HTMLInputElement;
  Object.getOwnPropertyDescriptor(proto.prototype, 'value').set.call(input, value);
  await act(async () => input.dispatchEvent(new dom.window.Event('input', { bubbles: true })));
}
// The catalog drills into the sheet in a narrow panel and flies out beside it where there is room.
const openCatalog = () =>
  document.querySelector('.route-sheet[data-drilled], .route-sheet-flyout--model:not([hidden])');
/** The model fields of the profile's route chain, first to last. */
const chainFields = () => [...document.querySelectorAll('.route-chain-row [aria-haspopup="menu"]')];
async function pickModel(display) {
  await act(async () => chainFields()[0].click());
  await act(async () => new Promise((resolve) => dom.window.requestAnimationFrame(resolve)));
  await act(async () => document.querySelector('.route-sheet .route-sheet-row').click());
  const option = [...openCatalog().querySelectorAll('button')].find((button) => button.textContent.includes(display));
  assert.ok(option, `the catalog lists ${display}`);
  await act(async () => option.click());
}
const button = (label) =>
  [...document.querySelectorAll('.agent-profile button')].find((node) => node.textContent.trim() === label);
/** An api over one agent definition; every call is recorded. */
function fakeApi(definition) {
  const calls = [];
  return {
    calls,
    api: {
      invokeCapability: async ({ capability, args }) => {
        calls.push([capability, ...args]);
        if (capability === 'getAgentDefinition') return { value: definition };
        if (capability === 'getLeadPersona') return { value: '반말로 답합니다.' };
        if (capability === 'getLeadAgentBody') return { value: '일정을 먼저 챙깁니다.' };
        if (capability === 'getInstructionFile' && args[0] === 'role' && args[1] === 'mixy') {
          return {
            value: {
              group: 'role',
              id: 'mixy',
              body: '일정을 먼저 챙깁니다.',
              defaultBody: '일정을 먼저 챙깁니다.',
              userOverride: false,
              revision: 'mixy-rev-1',
            },
          };
        }
        if (capability === 'getLeadStatus') return { value: { created: true, name: '', avatar: null } };
        if (capability === 'saveLeadIdentity') return { value: { created: true, avatar: null, ...args[0] } };
        if (capability === 'getChannelSetup') return { value: { schedules: [], webhooks: [] } };
        return { value: true };
      },
      setModelRoute: async (...args) => {
        calls.push(['setModelRoute', ...args]);
        return null;
      },
    },
  };
}
const WATCHER = {
  id: 'github-watcher',
  name: 'GitHub 감시',
  description: '새 이슈를 요약합니다',
  body: 'Work.',
  avatar: { kind: 'mascot', species: 'shepherd', accessory: 'collar', expression: 'calm', color: '#5b9bff' },
  route: { provider: 'openai', model: 'test-model' },
  persona: '',
  disabled: false,
};
const contextModel = {
  provider: 'cursor-oauth',
  model: 'claude-opus-5-5',
  display: 'Claude Opus 5.5',
  effortOptions: [{ value: 'high', label: 'High' }],
  fastCapable: true,
  fastEfforts: ['high'],
  contextWindow: 300_000,
  maxContextWindow: 1_000_000,
  defaultModelParameters: { context: '300k' },
  modelParameterOptions: [
    {
      id: 'context',
      label: 'Context',
      options: [
        { value: '300k', label: '300K' },
        { value: '1m', label: '1M' },
      ],
    },
  ],
};
const contextRoute = {
  provider: contextModel.provider,
  model: contextModel.model,
  effort: 'high',
  fast: false,
  // Keep all other stored options stable so they cannot mask a context-only edit.
  modelParameters: { context: '300k' },
  contextPercent: 30,
};
async function openProfileContext(fallback) {
  const trigger = chainFields()[fallback ? 1 : 0];
  await act(async () => trigger.click());
  const context = [...document.querySelectorAll('.route-sheet-row[role="menuitem"]')].find((row) =>
    row.textContent.startsWith('Context')
  );
  assert.ok(context);
  await act(async () => context.click());
}
async function commitProfileContext(slider, percent) {
  await type(slider, String(percent));
  await act(async () =>
    slider.dispatchEvent(new dom.window.KeyboardEvent('keyup', { key: 'ArrowRight', bubbles: true }))
  );
}

export {
  AgentPanel,
  AgentProfileForm,
  AgentProfilePane,
  BOT_DELETED_EVENT,
  OPEN_AGENT_PANEL_EVENT,
  WATCHER,
  agentContactMenuItems,
  agentPanelTab,
  button,
  chainFields,
  commitProfileContext,
  contextModel,
  contextRoute,
  dom,
  fakeApi,
  harness,
  lookToggle,
  models,
  openAgentProfile,
  openCatalog,
  openLook,
  openProfileContext,
  pickModel,
  publishAgentModeSessions,
  resetConversation,
  setAgentPanelTab,
  settle,
  toolModulesSource,
  type,
  useDockPanelActions,
};
