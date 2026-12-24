import assert from 'node:assert/strict';
import test from 'node:test';

import { parseModelRef, preferredModelEffort, preferredModelParameters, routeOption } from './model-route-utils.ts';
import { normalizedProviderModels } from '../shared/desktop-transcript-limits.ts';

test('model route refs preserve effort, fast mode, and parameters', () => {
  assert.deepEqual(parseModelRef('openai/gpt-5@high+fast?temperature=1&style=brief'), {
    route: 'openai/gpt-5',
    effort: 'high',
    fast: true,
    effortAuto: undefined,
    modelParameters: { temperature: '1', style: 'brief' },
  });
  assert.equal(parseModelRef('openai/gpt-5@high+fast+noauto?style=brief').effortAuto, false);
  assert.equal(routeOption({ id: 'gpt-5', provider: 'openai', savedEffortAuto: false }).savedEffortAuto, false);
  assert.equal('savedEffortAuto' in routeOption({ id: 'gpt-5', provider: 'openai' }), false);
});

test('a model row keeps audio and video input as yes, no and unstated', () => {
  const media = ({ supportsAudioInput, supportsVideoInput }) => [supportsAudioInput, supportsVideoInput];
  const row = { id: 'm', provider: 'openai', supportsAudioInput: true, supportsVideoInput: false };
  const unstated = { id: 'n', provider: 'openai', supportsAudioInput: null };
  assert.deepEqual([row, unstated].map(routeOption).map(media), [
    [true, false],
    [undefined, undefined],
  ]);
  assert.deepEqual(normalizedProviderModels([row, unstated]).map(media), [
    [true, false],
    [undefined, undefined],
  ]);
});

test('preferred model effort uses saved effort, else high clamped to nearest supported level, ignoring catalog defaultEffort', () => {
  const model = (overrides = {}) => ({
    provider: 'openai',
    model: 'gpt-5',
    display: 'GPT-5',
    effortOptions: [
      { value: 'low', label: 'Low' },
      { value: 'high', label: 'High' },
    ],
    fastCapable: false,
    ...overrides,
  });
  assert.equal(preferredModelEffort(model({ savedEffort: 'low' })), 'low');
  assert.equal(preferredModelEffort(model()), 'high');
  assert.equal(
    preferredModelEffort(
      model({
        effortOptions: [
          { value: 'low', label: 'Low' },
          { value: 'medium', label: 'Medium' },
        ],
      })
    ),
    'medium'
  );
  assert.equal(
    preferredModelEffort(
      model({
        effortOptions: [
          { value: 'xhigh', label: 'Extra High' },
          { value: 'max', label: 'Max' },
        ],
      })
    ),
    'xhigh'
  );
  assert.equal(
    preferredModelEffort(
      model({
        effortOptions: [
          { value: 'medium', label: 'Medium' },
          { value: 'xhigh', label: 'Extra High' },
        ],
      })
    ),
    'medium'
  );
  assert.equal(preferredModelEffort(model({ effortOptions: [] })), undefined);
  assert.equal(preferredModelEffort(undefined), undefined);
});

test('fresh routes across provider families resolve to high regardless of catalog defaultEffort', () => {
  const levels = (list) => list.map((value) => ({ value, label: value }));
  const gptSub = routeOption({
    provider: 'openai-oauth',
    id: 'gpt-6.2-sol',
    name: 'GPT-6.2 Sol',
    defaultEffort: 'low',
    effortOptions: levels(['low', 'medium', 'high', 'xhigh']),
  });
  assert.equal(preferredModelEffort(gptSub), 'high');

  const gptApi = routeOption({
    provider: 'openai',
    id: 'gpt-5.4',
    name: 'GPT-5.4',
    effortOptions: levels(['none', 'low', 'medium', 'high', 'xhigh']),
  });
  assert.equal(preferredModelEffort(gptApi), 'high');

  const claude = routeOption({
    provider: 'anthropic-oauth',
    id: 'claude-sonnet-4-6',
    name: 'Claude Sonnet 4.6',
    effortOptions: levels(['low', 'medium', 'high']),
  });
  assert.equal(preferredModelEffort(claude), 'high');

  const gemini = routeOption({
    provider: 'google',
    id: 'gemini-3.8-flash',
    name: 'Gemini 3.8 Flash',
    effortOptions: levels(['minimal', 'low', 'medium', 'high']),
  });
  assert.equal(preferredModelEffort(gemini), 'high');

  // Gemini 2.5 budget-only model: core sends resolvedEffort: null (nothing sent by default),
  // so preferredModelEffort returns undefined (not high), while an explicit savedEffort still applies.
  const gemini25 = routeOption({
    provider: 'gemini',
    id: 'gemini-2.5-pro',
    name: 'Gemini 2.5 Pro',
    effortOptions: levels(['minimal', 'low', 'medium', 'high']),
    resolvedEffort: null,
  });
  assert.equal(gemini25.resolvedEffort, null);
  assert.equal(preferredModelEffort(gemini25), undefined);
  assert.equal(preferredModelEffort({ ...gemini25, savedEffort: 'medium' }), 'medium');
  assert.equal(
    preferredModelEffort({ ...gemini25, savedEffort: 'medium' }, { includeSaved: false }),
    undefined,
    'ignoring Main savedEffort falls back to resolvedEffort null'
  );
  const xaiLow = routeOption({
    provider: 'xai',
    id: 'grok-4',
    name: 'Grok 4',
    effortOptions: levels(['low', 'high']),
    savedEffort: 'medium',
    resolvedEffort: 'low',
  });
  assert.equal(preferredModelEffort(xaiLow, { includeSaved: false }), 'low');
});

test('model parameters keep valid current values and fill catalog defaults', () => {
  const model = {
    provider: 'openai',
    model: 'gpt-5',
    display: 'GPT-5',
    effortOptions: [],
    fastCapable: false,
    defaultModelParameters: { style: 'brief' },
    modelParameterOptions: [
      {
        id: 'style',
        label: 'Style',
        options: [
          { value: 'brief', label: 'Brief' },
          { value: 'detailed', label: 'Detailed' },
        ],
      },
      { id: 'temperature', label: 'Temperature', options: [{ value: '1', label: '1' }] },
    ],
  };
  assert.deepEqual(preferredModelParameters(model, { style: 'detailed' }), {
    style: 'detailed',
    temperature: '1',
  });
});

test('route options normalize capability records', () => {
  assert.deepEqual(
    routeOption({
      provider: 'openai',
      id: 'gpt-5',
      name: 'GPT-5',
      effortOptions: [{ value: 'high', label: 'High' }],
      fastCapable: true,
      savedFast: true,
    }),
    {
      provider: 'openai',
      model: 'gpt-5',
      display: 'GPT-5',
      effortOptions: [{ value: 'high', label: 'High' }],
      fastCapable: true,
      fastPreferred: true,
      savedFast: true,
      modelParameterOptions: [],
      parameterVariants: [],
      defaultModelParameters: {},
      savedModelParameters: {},
    }
  );
});

test('routeOption preserves ACP runner, agent, and notApplicable fields for web-search rows', () => {
  const acp = routeOption({
    provider: 'acp-antigravity',
    id: 'gemini-3.8-flash',
    name: 'Antigravity · Gemini 3.8 Flash',
    display: 'Antigravity · Gemini 3.8 Flash',
    runner: 'acp',
    agent: 'antigravity',
    notApplicable: ['autoEffort', 'fast', 'fallbacks'],
    effortOptions: [{ value: 'high', label: 'High' }],
    supportsWebSearch: true,
    webSearchCapable: true,
  });
  assert.equal(acp.runner, 'acp');
  assert.equal(acp.agent, 'antigravity');
  assert.deepEqual(acp.notApplicable, ['autoEffort', 'fast', 'fallbacks']);
  assert.equal(acp.provider, 'acp-antigravity');
  assert.equal(acp.model, 'gemini-3.8-flash');

  const hosted = routeOption({ provider: 'openai', id: 'gpt-5', name: 'GPT-5' });
  assert.equal('runner' in hosted, false);
  assert.equal('agent' in hosted, false);
  assert.equal('notApplicable' in hosted, false);
});
