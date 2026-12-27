import assert from 'node:assert/strict';
import test from 'node:test';

import { parseModelRef, preferredModelEffort, routeOption } from './model-route-utils.ts';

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

test('a fresh route resolves to high over the catalog defaultEffort, or to what the core resolved', () => {
  const levels = (list) => list.map((value) => ({ value, label: value }));
  const gptSub = routeOption({
    provider: 'openai-oauth',
    id: 'gpt-6.2-sol',
    name: 'GPT-6.2 Sol',
    defaultEffort: 'low',
    effortOptions: levels(['low', 'medium', 'high', 'xhigh']),
  });
  assert.equal(preferredModelEffort(gptSub), 'high');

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
