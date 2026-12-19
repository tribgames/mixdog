import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import { harness, inheritedModeHarness } from './initial-surfaces-fixtures.mjs';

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

test('the inherited orchestration mode is read once, shown in the first frame of every mount, and shared on change', async (t) => {
  const view = harness(t);
  const calls = [];
  window.mixdogDesktop.invokeCapability = async (request) => {
    calls.push(request.capability);
    return {
      value: request.capability === 'getConfiguredOrchestrationMode' ? 'focused' : request.args[0],
      snapshot: null,
    };
  };
  const { _resetInheritedOrchestrationModeForTest } = await import('./orchestration-mode-store.ts');
  _resetInheritedOrchestrationModeForTest();
  const { OrchestrationModeSelect } = await import('./model-controls.tsx');
  const props = { disabled: false, invokeResult: (work) => work(), applySnapshot() {} };
  const pair = React.createElement(
    React.Fragment,
    null,
    React.createElement('section', { id: 'a' }, React.createElement(OrchestrationModeSelect, props)),
    React.createElement('section', { id: 'b' }, React.createElement(OrchestrationModeSelect, props))
  );
  await view.render(pair);
  assert.match(view.host.querySelector('#a').textContent, /Assisted/);
  // A later mount (a New Task tab switch) paints the value with no skeleton and no refetch.
  await view.render(null);
  await act(async () => {
    view.root.render(pair);
  });
  assert.match(view.host.querySelector('#a').textContent, /Assisted/);
  assert.equal(view.host.querySelector('[aria-busy="true"]'), null);
  assert.deepEqual(calls, ['getConfiguredOrchestrationMode']);
  // A change made in one composer reaches the other open one.
  await view.settle(() => view.host.querySelector('#a [role="combobox"]').click());
  const option = [...document.querySelectorAll('[role="option"]')].find((item) => item.textContent === 'Swarm');
  await view.settle(() => option.click());
  assert.match(view.host.querySelector('#b').textContent, /Swarm/);
});

test('a New Task composer shows the configured default, never the active session mode', async (t) => {
  const { state, open, text } = await inheritedModeHarness(t, { configured: 'focused', activeSession: 'swarm' });
  await open('a');
  assert.match(text('a'), /Assisted/);
  assert.doesNotMatch(text('a'), /Swarm/);
  assert.ok(!state.calls.includes('getOrchestrationMode'), 'the active session answers getOrchestrationMode');
  assert.equal(state.settingsListeners, 0, 'the store follows its own event, not settings-changed');
});

test('a change of the configured default reaches open and later composers', async (t) => {
  const { view, state, open, text } = await inheritedModeHarness(t);
  await open('a', 'b');
  assert.match(text('b'), /Assisted/);
  await view.settle(() => state.emit('balanced')); // the setup tool, another window or the settings UI
  assert.match(text('a'), /Collaborative/);
  assert.match(text('b'), /Collaborative/);
  // A change while no composer is open is kept, so a later mount is never stale.
  await open();
  await view.settle(() => state.emit('swarm'));
  await open('a');
  assert.match(text('a'), /Swarm/);
  assert.equal(view.host.querySelector('[aria-busy="true"]'), null);
  assert.equal(state.calls.filter((name) => name === 'getConfiguredOrchestrationMode').length, 1, 'loaded once');
});

test('a read answered after a newer change is read again, not published', async (t) => {
  const { view, state, open, text } = await inheritedModeHarness(t);
  const release = Promise.withResolvers();
  const answer = window.mixdogDesktop.invokeCapability;
  let first = true;
  window.mixdogDesktop.invokeCapability = async (request) => {
    if (first && request.capability === 'getConfiguredOrchestrationMode') {
      first = false;
      await release.promise; // the stale answer: 'focused', read before the change
      return { value: 'focused', snapshot: null };
    }
    return answer(request);
  };
  await open('a');
  await view.settle(() => state.emit('balanced'));
  await view.settle(() => release.resolve());
  assert.match(text('a'), /Collaborative/);
});

test('a failed first load stays unknown and recovers on the next event', async (t) => {
  const { view, state, open, text } = await inheritedModeHarness(t, { failFirstRead: true });
  await open('a');
  assert.ok(view.host.querySelector('[aria-busy="true"]'), 'unconfirmed mode stays a pending control');
  assert.doesNotMatch(text('a'), /Assisted/);
  await view.settle(() => state.emit('focused'));
  assert.match(text('a'), /Assisted/);
});

test('a failed first load is read again by the next mount', async (t) => {
  const { view, open, text } = await inheritedModeHarness(t, { failFirstRead: true });
  await open('a');
  await view.settle(() => {});
  assert.doesNotMatch(text('a'), /Assisted/);
  await open();
  await open('a');
  await view.settle(() => {});
  assert.match(text('a'), /Assisted/);
});

test('a failed refresh keeps the cached mode on screen and is read again on the next mount', async (t) => {
  const { view, state, open, text } = await inheritedModeHarness(t);
  const { REMOTE_CONNECTION_READY_EVENT } = await import('./remote-connection-state.ts');
  await open('a');
  assert.match(text('a'), /Assisted/);
  // The link came back and the refresh fails: the last good value stays shown.
  state.failNext = true;
  state.configured = 'balanced';
  await view.settle(() => window.dispatchEvent(new window.Event(REMOTE_CONNECTION_READY_EVENT)));
  assert.match(text('a'), /Assisted/);
  assert.equal(view.host.querySelector('[aria-busy="true"]'), null);
  await open();
  await open('a');
  await view.settle(() => {});
  assert.match(text('a'), /Collaborative/, 'the dirty cache is refreshed on mount');
  const reads = state.calls.filter((name) => name === 'getConfiguredOrchestrationMode').length;
  await open();
  await open('a');
  await view.settle(() => {});
  assert.equal(
    state.calls.filter((name) => name === 'getConfiguredOrchestrationMode').length,
    reads,
    'a clean cache is not read again'
  );
});

test('an older host that rejects the capability falls back to the per-mount read, without retry loops', async (t) => {
  const { view, state, open, text } = await inheritedModeHarness(t, { olderHost: true, activeSession: 'swarm' });
  await open('a');
  await view.settle(() => {});
  assert.match(text('a'), /Swarm/, 'the pre-change path answers');
  await open();
  await open('a', 'b');
  await view.settle(() => {});
  assert.match(text('b'), /Swarm/);
  await view.advance(10_000);
  const count = (name) => state.calls.filter((call) => call === name).length;
  assert.equal(count('getConfiguredOrchestrationMode'), 1, 'the unsupported capability is asked once');
  assert.equal(count('getOrchestrationMode'), 3, 'one read per composer mount (a, then a and b), as before the store');
});
