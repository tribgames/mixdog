import assert from 'node:assert/strict';
import { readdirSync, readFileSync } from 'node:fs';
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
const { HarnessModelPanel, modelFamilyOf, normalizeModelRuleRoles } = await import('./harness-model-panel.tsx');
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

test('the shipped model rules directory holds the opus-5-5-language rule file', () => {
  const dir = resolve(REPO_ROOT, 'src/rules/models');
  const markdown = readdirSync(dir).filter((name) => name.endsWith('.md'));
  assert.deepEqual(markdown, ['opus-5-5-language.md']);
  assert.match(readFileSync(resolve(dir, 'opus-5-5-language.md'), 'utf8'), /\{language\}/);

  const tailRules = readFileSync(resolve(REPO_ROOT, 'native/core/crates/mixdog-agent/src/tail_rules.rs'), 'utf8');
  assert.equal(tailRules.includes('opus-5-5-language'), false);
});

test('a whole family is the folded id prefix the core matches, routing and Bedrock prefixes dropped', () => {
  assert.equal(modelFamilyOf('openai/gpt-6.3'), 'gpt-6-3');
  assert.equal(modelFamilyOf('anthropic/claude-opus-5.5'), 'claude-opus');
  assert.equal(modelFamilyOf('us.anthropic.claude-opus-5-5-v1:0'), 'claude-opus');
  assert.equal(modelFamilyOf('gpt-6.3-astra'), 'gpt-6-3');
  assert.equal(modelFamilyOf('gemini-3.5-flash'), 'gemini-3-5');
  assert.equal(modelFamilyOf('qwen3:32b'), 'qwen3');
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

const settle = (ms = 320) => act(() => new Promise((done) => setTimeout(done, ms)));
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

const previewCalls = (calls) => calls.filter(([capability]) => capability === 'previewModelRuleMatches');

test('a new rule starts at every provider, model, role and language and shows its live reach', async (ctx) => {
  const calls = [];
  const { host } = await mountPanel(ctx, makeContext({ data: ruleData(), run: previewRun(calls) }));
  await click(host.querySelector('button[aria-label="Add model instruction"]'));
  const dialog = document.querySelector('[role="dialog"]');
  assert.ok(dialog);
  assert.equal(dialog.querySelector('h3')?.textContent, 'Add model instruction');
  assert.equal(dialog.querySelector('input[name="model-rule-id"]'), null, 'no manual ID field');

  const triggers = [...dialog.querySelectorAll('.harness-core-target-grid [role="combobox"]')];
  assert.deepEqual(
    triggers.map((node) => [node.getAttribute('aria-label'), node.textContent.trim(), node.disabled]),
    [
      ['Provider', 'All providers', false],
      ['Model', 'All models', false],
      ['Role', 'All roles', false],
      ['Response language', 'All languages', false],
    ]
  );
  assert.equal(dialog.querySelector('footer .harness-core-model-note')?.textContent, 'Applies from the next request');

  await settle();
  assert.deepEqual(previewCalls(calls).at(-1), ['previewModelRuleMatches', [[], [], DEFAULT_ROLES, []]]);
  const reach = dialog.querySelector('.harness-core-reach');
  assert.equal(reach.querySelector('.harness-core-reach-count')?.textContent, '4 routes');
  assert.deepEqual(
    [...reach.querySelectorAll('li')].map((node) => node.textContent),
    [
      'Lead · openai/gpt-6.3-astra',
      'Reviewer · anthropic/claude-opus-5-5',
      'Lead · Fallback · openrouter/gpt-6.3-astra · Language unknown',
      'Discord helper · openai/gpt-6.3-mini',
    ]
  );

  const roleSelect = combobox(dialog, 'Role');
  for (const role of ['Lead', 'Mixy', 'Bot', 'Agent']) await toggleOption(roleSelect, role);
  assert.equal(roleSelect.textContent.trim(), 'No roles');
  assert.ok(dialog.textContent.includes('Select at least one role.'));
  assert.equal(findButton(dialog, 'Add').disabled, true);
  await toggleOption(roleSelect, 'Lead');
  await toggleOption(roleSelect, 'Agent');
  await closeSelect(roleSelect);
  assert.equal(roleSelect.textContent.trim(), 'Lead · Agent');
  assert.equal(findButton(dialog, 'Add').disabled, false);
});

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
  assert.equal(dialog.querySelector('h3')?.textContent, 'Edit model instruction');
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

test('rows read their reach once per target and warn about stale values and rules that match nothing', async (ctx) => {
  const calls = [];
  const stale = makeFile('stale', 'Patch only.', {
    label: 'Patch format',
    provider: ['openai'],
    model: ['gpt-5.2-codex', 'gpt-6.3-mini'],
    role: ['lead'],
    revision: 's-1',
  });
  const live = makeFile('live', 'Short.', { label: 'Short answers', model: ['gpt-6.3*'], language: ['ko'] });
  const many = makeFile('many', 'Many.', {
    label: 'Many languages',
    model: ['claude-opus*'],
    role: ['bot'],
    language: ['ko', 'ja', 'en'],
  });
  const twin = makeFile('twin', 'Short too.', { label: 'Twin', model: ['gpt-6.3*'], language: ['ko'] });
  const previewFor = ([, model]) =>
    model.includes('gpt-5.2-codex')
      ? { routes: [], count: 0, staleProviders: [], staleModels: ['gpt-5.2-codex'] }
      : { routes: PREVIEW_ROUTES.slice(0, 1), count: 3, staleProviders: [], staleModels: [] };
  const context = makeContext({
    data: ruleData({ instructionFiles: [stale, live, twin, many] }),
    run: previewRun(calls, previewFor),
  });
  const { host } = await mountPanel(ctx, context);
  await settle(0);

  assert.deepEqual(
    previewCalls(calls).map(([, args]) => args),
    [
      [['openai'], ['gpt-5.2-codex', 'gpt-6.3-mini'], ['lead'], []],
      [[], ['gpt-6.3*'], DEFAULT_ROLES, ['ko']],
      [[], ['claude-opus*'], ['bot'], ['ko', 'ja', 'en']],
    ],
    'twin rules share one read'
  );
  await act(async () => {
    window.dispatchEvent(new window.Event('mixdog:setup-changed'));
  });
  await settle(0);
  assert.equal(previewCalls(calls).length, 6, 'a settings change re-reads every row');
  const [staleRow, liveRow, , manyRow] = host.querySelectorAll('.harness-core-model-row');
  assert.equal(
    manyRow.querySelector('.harness-core-rule-scope').textContent,
    'Bot · 한국어 and 2 more · 3 routes',
    'a long language list is summarized'
  );
  assert.equal(
    staleRow.querySelector('.harness-core-rule-target').textContent,
    'OpenAI · gpt-5.2-codex Not configured, gpt-6.3-mini'
  );
  assert.equal(staleRow.querySelector('.harness-core-rule-target s')?.textContent, 'gpt-5.2-codex');
  assert.equal(staleRow.querySelector('.harness-core-rule-scope').textContent, 'Lead · No match');
  assert.equal(
    staleRow.querySelector('.harness-core-rule-scope .harness-core-warning').title,
    'No configured model matches',
    'the full explanation stays on hover'
  );
  assert.equal(staleRow.querySelector('.harness-core-rule-target .harness-core-warning').title, 'Model not configured');
  assert.ok(staleRow.querySelector('.harness-core-rule-scope .harness-core-warning svg'));
  assert.equal(liveRow.querySelector('.harness-core-rule-target').textContent, 'All providers · gpt-6.3*');
  assert.equal(liveRow.querySelector('.harness-core-rule-scope').textContent, 'All roles · 한국어 · 3 routes');

  // The debounce runs on the test's clock: no pause between two edits ends it early.
  ctx.mock.timers.enable({ apis: ['setTimeout'] });
  ctx.mock.method(window, 'setTimeout', (...args) => globalThis.setTimeout(...args));
  ctx.mock.method(window, 'clearTimeout', (id) => globalThis.clearTimeout(id));
  const rest = async () => {
    for (let at = 0; at < 320; at += 10) await act(async () => ctx.mock.timers.tick(10));
  };
  await click(staleRow.querySelector('.harness-row-trigger'));
  const dialog = document.querySelector('[role="dialog"]');
  await rest();
  const modelSelect = combobox(dialog, 'Model');
  assert.ok(modelSelect.querySelector('.harness-core-warn-dot'), 'the model trigger flags a stale model');
  const menu = await toggleOption(modelSelect, 'gpt-6.3-astra');
  assert.equal(menu.querySelector('.usage-menu-group')?.textContent, 'Not configured');
  assert.equal(dialog.querySelector('.harness-core-reach-empty')?.textContent, 'No match');
  await closeSelect(modelSelect);

  const before = previewCalls(calls).length;
  await toggleOption(combobox(dialog, 'Role'), 'Mixy');
  await toggleOption(combobox(dialog, 'Role'), 'Bot');
  await rest();
  assert.equal(previewCalls(calls).length, before + 1, 'quick edits settle into one read');
  assert.deepEqual(previewCalls(calls).at(-1)[1], [
    ['openai'],
    ['gpt-5.2-codex', 'gpt-6.3-mini', 'gpt-6.3-astra'],
    ['lead', 'mixy', 'bot'],
    [],
  ]);
});

test('Korean locale entries match approved mockup labels and user copy decision', () => {
  const ko = JSON.parse(readFileSync(resolve(import.meta.dirname, '../locales/ko.json'), 'utf8'));
  assert.equal(ko['Reset to default'], '기본값');
  assert.equal(ko['Individual instructions'], '개별 지침');
  assert.equal(ko['Add model instruction'], '모델별 지침 추가');
  assert.equal(ko['Edit model instruction'], '모델별 지침 편집');
  assert.equal(ko['No instructions added yet.'], '아직 추가한 지침이 없습니다.');
  assert.equal(ko['Instruction content'], '지침 내용');
  assert.equal(ko['Select at least one role.'], '역할을 하나 이상 선택하세요.');
  assert.equal(ko['e.g. Keep responses short'], '예: 짧은 응답 유지');
  assert.equal(ko['Enter instructions to apply to this model.'], '이 모델에 추가로 적용할 지침을 입력하세요.');
  assert.equal(ko['Enter a title.'], '제목을 입력하세요.');
  assert.equal(ko['Enter instructions.'], '내용을 입력하세요.');
  assert.equal(ko['Enter a title to save.'], '저장하려면 제목을 입력하세요.');
  assert.equal(ko['Enter instructions to save.'], '저장하려면 본문을 입력하세요.');
  assert.equal(ko['Model rule: Provider'], '제공자');
  assert.equal(ko['Model rule: Lead'], '리드');
  assert.equal(ko['Model rule: Response language'], '응답 언어');
  assert.equal(ko['All providers'], '모든 제공자');
  assert.equal(ko['{{first}} and {{rest}} more'], '{{first}} 외 {{rest}}');
  assert.equal(ko['All in family'], '계열 전체');
  assert.equal(ko['Enter a pattern…'], '패턴 입력…');
  assert.equal(ko['{{count}} routes_other'], '{{count}}개 경로');
  assert.equal(ko['Model rule: No match'], '미적용');
  assert.equal(ko['Model rule: Not configured'], '미설정');
  assert.equal(ko['Model rule: Language unknown'], '언어 미확인');
  assert.equal(ko['Model rule: Applies to'], '적용 대상');
  assert.equal(ko['Applies from the next request'], '다음 요청부터 적용');
});
