import assert from 'node:assert/strict';
import { existsSync, readdirSync, readFileSync } from 'node:fs';
import { resolve } from 'node:path';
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
const { HarnessModelPanel, normalizeModelRuleRoles } = await import('./harness-model-panel.tsx');
const { HARNESS_MODEL_RULE_ROLES } = await import('./harness-types.ts');

const REPO_ROOT = resolve(import.meta.dirname, '../../../../..');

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
    for (const node of document.querySelectorAll('.settings-confirm-layer, .mx-menu')) node.remove();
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

async function pickOption(combobox, text) {
  await openSelect(combobox);
  const option = [...document.querySelectorAll('[role="option"]')].find((node) => node.textContent.trim() === text);
  assert.ok(option, `expected option "${text}"`);
  await click(option);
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

const findButton = (root, text) => [...root.querySelectorAll('button')].find((node) => node.textContent.trim() === text);

test('shipped model rules directory starts empty with no opus-5-5-language rule', () => {
  const dir = resolve(REPO_ROOT, 'src/rules/models');
  if (existsSync(dir)) {
    const markdown = readdirSync(dir).filter((name) => name.endsWith('.md'));
    assert.deepEqual(markdown, []);
  }
  assert.equal(existsSync(resolve(dir, 'opus-5-5-language.md')), false);

  const tailRules = readFileSync(resolve(REPO_ROOT, 'native/core/crates/mixdog-agent/src/tail_rules.rs'), 'utf8');
  assert.equal(tailRules.includes('opus-5-5-language'), false);
});

test('role list is Lead, Mixy, Bot, Agent and legacy worker maps to agent', () => {
  assert.deepEqual(HARNESS_MODEL_RULE_ROLES, ['lead', 'mixy', 'bot', 'agent']);
  assert.equal(typeof normalizeModelRuleRoles, 'function');
  assert.deepEqual(normalizeModelRuleRoles(['worker']), ['agent']);
  assert.deepEqual(normalizeModelRuleRoles(['lead', 'worker', 'agent']), ['lead', 'agent']);
  assert.deepEqual(normalizeModelRuleRoles([]), ['lead', 'mixy', 'bot', 'agent']);
  assert.deepEqual(normalizeModelRuleRoles(undefined), ['lead', 'mixy', 'bot', 'agent']);
  assert.deepEqual(normalizeModelRuleRoles(['bot', 'mixy']), ['mixy', 'bot']);
});

test('empty panel shows mockup group title, empty state, no reorder button, and disabled reset', async (ctx) => {
  const { host } = await mountPanel(ctx, makeContext());
  const heading = host.querySelector('.settings-group h3');
  assert.equal(heading?.textContent, 'Individual instructions');
  assert.ok(host.textContent.includes('No instructions added yet.'));
  assert.equal(findButton(host, 'Reorder'), undefined);
  assert.equal(findButton(host, 'Reset')?.disabled, true);
  assert.ok(host.querySelector('button[aria-label="Add model instruction"]'));
});

test('add modal matches mockup layout, validates roles/title/body, and generates valid slugs for non-ASCII titles', async (ctx) => {
  const calls = [];
  const context = makeContext({
    data: {
      providerSetup: {
        api: [
          { id: 'anthropic', name: 'Anthropic' },
          { id: 'openai', name: 'OpenAI' },
        ],
      },
      models: [
        { provider: 'anthropic', id: 'claude-opus-5-5', display: 'Claude Opus 5.5' },
        { provider: 'openai', id: 'gpt-6.3', display: 'GPT-6.3' },
      ],
    },
    async run(capability, args) {
      calls.push([capability, args]);
      if (capability === 'saveModelRule') {
        const draft = args[0];
        return makeFile(draft.id, draft.body, { ...draft, revision: `${draft.id}-1` });
      }
      return undefined;
    },
  });

  const { host } = await mountPanel(ctx, context);
  await click(host.querySelector('button[aria-label="Add model instruction"]'));
  const dialog = document.querySelector('[role="dialog"]');
  assert.ok(dialog);
  assert.equal(dialog.querySelector('h3')?.textContent, 'Add model instruction');
  assert.equal(dialog.querySelector('input[name="model-rule-id"]'), null, 'no manual ID field');
  assert.equal(dialog.querySelector('input[name="model-rule-language"]'), null, 'no language CSV field');

  const roleLabels = [...dialog.querySelectorAll('.harness-core-role-option')].map((node) => node.textContent.trim());
  assert.deepEqual(roleLabels, ['Lead', 'Mixy', 'Bot', 'Agent']);
  const roleInputs = [...dialog.querySelectorAll('.harness-core-role-option input[type="checkbox"]')];
  assert.deepEqual(
    roleInputs.map((input) => input.checked),
    [true, true, true, true],
    'all 4 roles checked by default'
  );

  // Provider defaults to first provider; switching to Any provider disables Model select.
  const providerSelect = dialog.querySelector('[role="combobox"][aria-label="Provider"]');
  const modelSelect = dialog.querySelector('[role="combobox"][aria-label="Model"]');
  assert.equal(providerSelect.textContent.trim(), 'Anthropic');
  assert.equal(modelSelect.textContent.trim(), 'Claude Opus 5.5');
  await pickOption(providerSelect, 'Any provider');
  assert.equal(modelSelect.disabled, true);
  assert.equal(modelSelect.textContent.trim(), 'Any model');
  await pickOption(providerSelect, 'OpenAI');
  assert.equal(modelSelect.disabled, false);
  assert.equal(modelSelect.textContent.trim(), 'GPT-6.3');

  // Unchecking all roles shows role error and disables Add.
  for (const input of roleInputs) await click(input);
  assert.ok(dialog.textContent.includes('Select at least one role.'));
  assert.equal(findButton(dialog, 'Add').disabled, true);
  await click(dialog.querySelector('input[name="model-rule-role-lead"]'));
  await click(dialog.querySelector('input[name="model-rule-role-agent"]'));
  assert.equal(findButton(dialog, 'Add').disabled, false);

  // Submitting blank title shows error; submitting blank body shows error.
  await click(findButton(dialog, 'Add'));
  assert.ok(dialog.textContent.includes('Enter a title.'));
  await setControlValue(dialog.querySelector('input[name="model-rule-label"]'), '짧은 응답 유지');
  await click(findButton(dialog, 'Add'));
  assert.ok(dialog.textContent.includes('Enter instructions.'));
  await setControlValue(dialog.querySelector('textarea[name="model-rule-body"]'), 'Keep answers short.');
  await click(findButton(dialog, 'Add'));

  assert.equal(calls.at(-1)[0], 'saveModelRule');
  const saved = calls.at(-1)[1][0];
  assert.match(saved.id, /^[a-z0-9][a-z0-9.-]*$/);
  assert.equal(saved.label, '짧은 응답 유지');
  assert.deepEqual(saved.provider, ['openai']);
  assert.deepEqual(saved.model, ['gpt-6.3']);
  assert.deepEqual(saved.role, ['lead', 'agent']);
  assert.deepEqual(saved.language, []);
  assert.equal(saved.body, 'Keep answers short.');
  assert.equal(document.querySelector('[role="dialog"]'), null);
  assert.ok(host.textContent.includes('짧은 응답 유지'));
  assert.ok(host.textContent.includes('GPT-6.3'));
});

test('editing a legacy worker rule maps worker to agent, preserves hidden language/multi-model, and deleting shows empty state', async (ctx) => {
  const calls = [];
  const legacy = makeFile('legacy-worker', 'Stay brief.', {
    label: 'Legacy Rule',
    provider: [],
    model: ['gpt-5', 'o3'],
    language: ['ko'],
    role: ['worker'],
    revision: 'lw-1',
  });
  const context = makeContext({
    data: { instructionFiles: [legacy] },
    async run(capability, args) {
      calls.push([capability, args]);
      if (capability === 'saveModelRule') return makeFile(args[0].id, args[0].body, { ...args[0], revision: 'lw-2' });
      if (capability === 'deleteModelRule') return { id: args[0], deleted: true };
      return undefined;
    },
  });

  const { host } = await mountPanel(ctx, context);
  assert.ok(host.textContent.includes('gpt-5, o3'));
  await click(host.querySelector('.harness-row-trigger'));
  const block = host.querySelector('.harness-block');
  assert.equal(block.querySelector('input[name="model-rule-language"]'), null);
  assert.equal(block.querySelector('input[name="model-rule-role-agent"]').checked, true);
  assert.equal(block.querySelector('input[name="model-rule-role-lead"]').checked, false);
  assert.equal(block.querySelector('input[name="model-rule-role-worker"]'), null);
  assert.equal(findButton(block, 'Save').disabled, true, 'not dirty on initial open');

  await setControlValue(block.querySelector('textarea'), 'Stay even briefer.');
  await click(findButton(block, 'Save'));
  assert.deepEqual(calls.at(-1), [
    'saveModelRule',
    [
      {
        id: 'legacy-worker',
        label: 'Legacy Rule',
        provider: [],
        model: ['gpt-5', 'o3'],
        language: ['ko'],
        role: ['agent'],
        body: 'Stay even briefer.',
        expectedRevision: 'lw-1',
      },
    ],
  ]);

  await click(findButton(block, 'Delete'));
  await click(findButton(document.querySelector('[role="alertdialog"]'), 'Delete'));
  assert.deepEqual(calls.at(-1), ['deleteModelRule', ['legacy-worker', 'lw-2']]);
  assert.ok(host.textContent.includes('No instructions added yet.'));
});

test('Korean locale entries match approved mockup labels and user copy decision', () => {
  const ko = JSON.parse(readFileSync(resolve(import.meta.dirname, '../locales/ko.json'), 'utf8'));
  assert.equal(ko['Reset to default'], '기본값');
  assert.equal(ko['Individual instructions'], '개별 지침');
  assert.equal(ko['Add model instruction'], '모델별 지침 추가');
  assert.equal(ko['No instructions added yet.'], '아직 추가한 지침이 없습니다.');
  assert.equal(ko['Instruction content'], '지침 내용');
  assert.equal(ko['Select at least one role.'], '역할을 하나 이상 선택하세요.');
  assert.equal(ko['e.g. Keep responses short'], '예: 짧은 응답 유지');
  assert.equal(ko['Enter instructions to apply to this model.'], '이 모델에 추가로 적용할 지침을 입력하세요.');
  assert.equal(ko['Enter a title.'], '제목을 입력하세요.');
  assert.equal(ko['Enter instructions.'], '내용을 입력하세요.');
  assert.equal(ko['Enter a title to save.'], '저장하려면 제목을 입력하세요.');
  assert.equal(ko['Enter instructions to save.'], '저장하려면 본문을 입력하세요.');
});
