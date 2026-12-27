import assert from 'node:assert/strict';
import test from 'node:test';

import React, { act } from 'react';
import { installTestDom } from '../test-support/test-dom.mjs';

const { dom, restore } = installTestDom(null, {
  html: '<!doctype html><html><body><main></main></body></html>',
  jsdom: { url: 'https://mixdog.test/' },
  expose: [
    'HTMLElement',
    'HTMLInputElement',
    'HTMLTextAreaElement',
    'HTMLButtonElement',
    'Event',
    'MouseEvent',
    'PointerEvent',
    'KeyboardEvent',
    'Node',
    'Element',
  ],
  actEnvironment: false,
});
test.after(restore);
globalThis.React = React;
globalThis.IS_REACT_ACT_ENVIRONMENT = true;
window.matchMedia ??= () => ({ matches: false, addEventListener() {}, removeEventListener() {} });
window.mixdogDesktop = { setTitleBarDimmed() {}, rendererDiagnostic() {} };

const { createRoot } = await import('react-dom/client');
const { HarnessModelPanel } = await import('./harness-model-panel.tsx');

const makeFile = (id, body, extra = {}) => ({
  group: 'model',
  id,
  label: extra.label ?? id,
  body,
  defaultBody: extra.defaultBody ?? '',
  userOverride: extra.userOverride ?? true,
  modified: extra.modified ?? true,
  shipped: extra.shipped ?? false,
  revision: extra.revision ?? `${id}-1`,
  ...extra,
});

function makeContext(overrides = {}) {
  return {
    api: {},
    data: {
      instructionFiles: [],
      models: [],
      harnessMeta: { disabledBlocks: [], order: {}, disabledTools: [] },
      __loadedSections: ['instructionFiles', 'harnessMeta'],
      ...(overrides.data ?? {}),
    },
    snapshot: null,
    pending: '',
    async run() {
      return undefined;
    },
    async refreshExtensions() {},
    async refreshHarness() {},
    async route() {},
    async setFast() {},
    confirm() {},
    notice() {},
    updaterState: { status: 'idle' },
    async checkDesktopUpdate() {},
    async installDesktopUpdate() {},
    ...overrides,
    ...(overrides.data
      ? {
          data: {
            instructionFiles: [],
            models: [],
            harnessMeta: { disabledBlocks: [], order: {}, disabledTools: [] },
            __loadedSections: ['instructionFiles', 'harnessMeta'],
            ...overrides.data,
          },
        }
      : {}),
  };
}

async function mountPanel(ctx, initialContext) {
  const host = document.createElement('div');
  document.body.append(host);
  const root = createRoot(host);
  await act(async () => {
    root.render(React.createElement(HarnessModelPanel, initialContext));
  });
  ctx.after(async () => {
    await act(async () => root.unmount());
    host.remove();
    for (const node of document.querySelectorAll('.mx-dialog-layer, .mx-menu')) node.remove();
  });
  return { host };
}

async function click(node) {
  assert.ok(node, 'expected element to click');
  await act(async () => {
    node.dispatchEvent(new window.MouseEvent('click', { bubbles: true, cancelable: true }));
  });
}

async function openSelect(combobox) {
  assert.ok(combobox, 'expected combobox to open');
  await act(async () => {
    combobox.dispatchEvent(new window.MouseEvent('click', { bubbles: true, cancelable: true, detail: 0 }));
  });
}

async function setControlValue(node, value) {
  assert.ok(node, 'expected input/textarea');
  const proto =
    node.tagName === 'TEXTAREA' ? dom.window.HTMLTextAreaElement.prototype : dom.window.HTMLInputElement.prototype;
  const setter = Object.getOwnPropertyDescriptor(proto, 'value').set;
  await act(async () => {
    setter.call(node, value);
    node.dispatchEvent(new dom.window.Event('input', { bubbles: true }));
    node.dispatchEvent(new dom.window.Event('change', { bubbles: true }));
  });
}

const findButton = (root, text) =>
  [...root.querySelectorAll('button')].find((node) => node.textContent.trim() === text);

const DEFAULT_ROLES = ['lead', 'mixy', 'bot', 'agent'];
const route = (fields) => ({ fallback: false, languageUnknown: false, ...fields });
const PREVIEW_ROUTES = [
  route({ role: 'lead', provider: 'openai', model: 'gpt-6.3-astra' }),
  route({ role: 'agent', agentId: 'reviewer', name: 'Reviewer', provider: 'anthropic', model: 'claude-opus-5-5' }),
  route({ role: 'lead', fallback: true, languageUnknown: true, provider: 'openrouter', model: 'gpt-6.3-astra' }),
  route({ role: 'bot', agentId: 'bot-7', name: 'Discord helper', provider: 'openai', model: 'gpt-6.3-mini' }),
];

const ruleData = (extra = {}) => ({
  providerSetup: {
    api: [
      { id: 'anthropic', name: 'Anthropic' },
      { id: 'openai', name: 'OpenAI' },
    ],
  },
  models: [
    { provider: 'anthropic', id: 'claude-opus-5-5', display: 'Claude Opus 5.5' },
    { provider: 'openai', id: 'gpt-6.3-astra', display: 'GPT-6.3 Astra' },
    { provider: 'openai', id: 'gpt-6.3-mini', display: 'GPT-6.3 Mini' },
  ],
  profile: {
    languages: [
      { id: 'system', label: 'System (locale)' },
      { id: 'ko', label: '한국어' },
      { id: 'ja', label: '日本語' },
    ],
  },
  ...extra,
});

const combobox = (root, name) => root.querySelector(`[role="combobox"][aria-label="${name}"]`);
const menuOf = (trigger) => document.getElementById(trigger.getAttribute('aria-controls'));

async function toggleOption(trigger, text, nth = 0) {
  if (trigger.getAttribute('aria-expanded') !== 'true') await openSelect(trigger);
  const menu = menuOf(trigger);
  assert.ok(menu, 'expected the menu to be open');
  const option = [...menu.querySelectorAll('[role="option"]')].filter((node) => node.textContent.trim() === text)[nth];
  assert.ok(option, `expected option "${text}"`);
  await click(option);
  return menu;
}

async function closeSelect(trigger) {
  if (trigger.getAttribute('aria-expanded') === 'true') await openSelect(trigger);
}

async function pressKey(node, key) {
  await act(async () => {
    node.dispatchEvent(new window.KeyboardEvent('keydown', { key, bubbles: true, cancelable: true }));
  });
}

function previewRun(
  calls,
  previewFor = () => ({ routes: PREVIEW_ROUTES, count: 4, staleProviders: [], staleModels: [] })
) {
  return async (capability, args) => {
    calls.push([capability, args]);
    if (capability === 'previewModelRuleMatches') return previewFor(args);
    if (capability === 'saveModelRule') {
      const draft = args[0];
      return makeFile(draft.id, draft.body, { ...draft, revision: `${draft.id}-2` });
    }
    if (capability === 'deleteModelRule') return { id: args[0], deleted: true };
    return undefined;
  };
}

test('model menu picks models with no provider, whole families and typed patterns, and saves every value', async (ctx) => {
  const calls = [];
  const { host } = await mountPanel(ctx, makeContext({ data: ruleData(), run: previewRun(calls) }));
  await click(host.querySelector('button[aria-label="Add model instruction"]'));
  const dialog = document.querySelector('[role="dialog"]');
  const modelSelect = combobox(dialog, 'Model');

  const menu = await toggleOption(modelSelect, 'gpt-6.3-astra');
  const groups = [...menu.querySelectorAll('.usage-menu-group')].map((node) => node.textContent);
  assert.deepEqual(groups, ['claude-opus', 'gpt-6-3']);
  await toggleOption(modelSelect, 'All in family', 0);
  assert.equal(modelSelect.textContent.trim(), 'gpt-6.3-astra and 1 more');
  assert.deepEqual(
    [...menu.querySelectorAll('[role="option"][aria-selected="true"]')].map((node) => node.textContent.trim()),
    ['All in family', 'gpt-6.3-astra']
  );

  await click(findButton(menu, 'Enter a pattern…'));
  const patternInput = menu.querySelector('input[name="model-rule-pattern"]');
  assert.equal(document.activeElement, patternInput);
  await setControlValue(patternInput, 'gpt*-mini');
  await pressKey(patternInput, 'Enter');
  assert.equal(menu.querySelector('[role="alert"]')?.textContent, 'Use * only at the end.');
  await setControlValue(patternInput, 'gemini-4*');
  await pressKey(patternInput, 'Enter');
  assert.equal(menu.querySelector('input[name="model-rule-pattern"]'), null);
  assert.equal(modelSelect.textContent.trim(), 'gpt-6.3-astra and 2 more');
  const added = [...menu.querySelectorAll('[role="option"]')].find((node) => node.textContent.trim() === 'gemini-4*');
  assert.equal(added?.getAttribute('aria-selected'), 'true');
  await closeSelect(modelSelect);

  const languageSelect = combobox(dialog, 'Response language');
  const languageMenu = await toggleOption(languageSelect, '한국어');
  assert.equal(
    [...languageMenu.querySelectorAll('[role="option"]')].some((node) => node.textContent.trim() === 'System (locale)'),
    false
  );
  await closeSelect(languageSelect);
  assert.equal(languageSelect.textContent.trim(), '한국어');

  await setControlValue(dialog.querySelector('input[name="model-rule-label"]'), '짧은 응답 유지');
  await click(findButton(dialog, 'Add'));
  assert.ok(dialog.textContent.includes('Enter instructions.'));
  await setControlValue(dialog.querySelector('textarea[name="model-rule-body"]'), 'Keep answers short.');
  await click(findButton(dialog, 'Add'));

  const saved = calls.filter(([capability]) => capability === 'saveModelRule').at(-1)[1][0];
  assert.match(saved.id, /^rule-[a-z0-9]+$/, 'a title with no slug gets a distinct id');
  assert.equal(saved.label, '짧은 응답 유지');
  assert.deepEqual(saved.provider, []);
  assert.deepEqual(saved.model, ['gpt-6.3-astra', 'claude-opus*', 'gemini-4*']);
  assert.deepEqual(saved.language, ['ko']);
  assert.deepEqual(saved.role, DEFAULT_ROLES);
  assert.equal(document.querySelector('[role="dialog"]'), null);
  assert.ok(host.textContent.includes('짧은 응답 유지'));
});

test('editing keeps every stored provider, model and language and changing the provider leaves the models', async (ctx) => {
  const calls = [];
  const legacy = makeFile('legacy-worker', 'Stay brief.', {
    label: 'Legacy Rule',
    provider: ['openai', 'gone-provider'],
    model: ['gpt-5', 'o3'],
    language: ['ko', 'zh-Hans'],
    role: ['worker'],
    revision: 'lw-1',
  });
  const context = makeContext({ data: ruleData({ instructionFiles: [legacy] }), run: previewRun(calls) });
  const { host } = await mountPanel(ctx, context);
  await click(host.querySelector('.harness-row-trigger'));
  const dialog = document.querySelector('[role="dialog"]');
  assert.equal(dialog.querySelector('h2')?.textContent, 'Edit model instruction');
  assert.equal(combobox(dialog, 'Provider').textContent.trim(), 'OpenAI and 1 more');
  assert.equal(combobox(dialog, 'Model').textContent.trim(), 'gpt-5 and 1 more');
  assert.equal(combobox(dialog, 'Role').textContent.trim(), 'Agent');
  assert.equal(combobox(dialog, 'Response language').textContent.trim(), '한국어 and 1 more');
  assert.equal(findButton(dialog, 'Save').disabled, true, 'not dirty on open');

  const providerSelect = combobox(dialog, 'Provider');
  const providerMenu = await toggleOption(providerSelect, 'Anthropic');
  assert.deepEqual(
    [...providerMenu.querySelectorAll('[role="option"][aria-selected="true"]')].map((node) => node.textContent.trim()),
    ['Anthropic', 'OpenAI', 'gone-provider']
  );
  await closeSelect(providerSelect);
  assert.equal(
    combobox(dialog, 'Model').textContent.trim(),
    'gpt-5 and 1 more',
    'models stay when the provider changes'
  );

  await click(findButton(dialog, 'Save'));
  assert.deepEqual(calls.filter(([capability]) => capability === 'saveModelRule').at(-1), [
    'saveModelRule',
    [
      {
        id: 'legacy-worker',
        label: 'Legacy Rule',
        provider: ['openai', 'gone-provider', 'anthropic'],
        model: ['gpt-5', 'o3'],
        language: ['ko', 'zh-Hans'],
        role: ['agent'],
        body: 'Stay brief.',
        expectedRevision: 'lw-1',
      },
    ],
  ]);
  assert.equal(document.querySelector('[role="dialog"]'), null);

  await click(host.querySelector('.harness-row-trigger'));
  const reopened = document.querySelector('[role="dialog"]');
  await click(findButton(reopened, 'Delete'));
  await click(findButton(document.querySelector('[role="alertdialog"]'), 'Delete'));
  assert.deepEqual(calls.at(-1), ['deleteModelRule', ['legacy-worker', 'legacy-worker-2']]);
  assert.ok(host.textContent.includes('No instructions added yet.'));
});
