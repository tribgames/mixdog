import assert from 'node:assert/strict';
import test from 'node:test';
import React from 'react';
import { harness } from './initial-surfaces-fixtures.mjs';

test('orchestration selector inherits its mode and stages all four choices without changing workflow', async (t) => {
  const view = harness(t);
  const calls = [];
  window.mixdogDesktop.invokeCapability = async (request) => {
    calls.push(request);
    return { value: 'none', snapshot: null };
  };
  const { _resetInheritedOrchestrationModeForTest } = await import('./orchestration-mode-store.ts');
  _resetInheritedOrchestrationModeForTest();
  const { OrchestrationModeSelect } = await import('./model-controls.tsx');
  const staged = [];
  const props = {
    disabled: false,
    invokeResult: (work) => work(),
    applySnapshot() {},
    onDraftChange: (value) => staged.push(value),
  };
  await view.render(React.createElement(OrchestrationModeSelect, props));
  assert.match(view.host.textContent, /Solo/);
  assert.deepEqual(calls, [{ capability: 'getConfiguredOrchestrationMode', args: [] }]);
  for (const [mode, label] of [
    ['focused', 'Assisted'],
    ['balanced', 'Collaborative'],
    ['swarm', 'Swarm'],
    ['none', 'Solo'],
  ]) {
    await view.render(
      React.createElement(OrchestrationModeSelect, { ...props, mode: mode === 'none' ? 'swarm' : 'none' })
    );
    await view.settle(() => view.host.querySelector('[role="combobox"]').click());
    const option = [...document.querySelectorAll('[role="option"]')].find((item) => item.textContent === label);
    assert.ok(option, `${label} is selectable`);
    await view.settle(() => option.click());
    assert.equal(staged.at(-1), mode);
  }
  assert.equal(calls.length, 1, 'draft choices remain local until submit');
});
