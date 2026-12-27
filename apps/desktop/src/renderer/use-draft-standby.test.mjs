import assert from 'node:assert/strict';
import test from 'node:test';

import React, { act } from 'react';
import { createRoot } from 'react-dom/client';
import { installTestDom } from './test-support/test-dom.mjs';

installTestDom(null, {
  html: '<!doctype html><html><body></body></html>',
  jsdom: {
    url: 'https://mixdog.test/',
  },
  expose: ['navigator', 'Event', 'CustomEvent'],
});

const { useDraftStandbySync } = await import('./use-draft-standby.ts');

const leaf = (id, tabs, activeKey) => ({
  type: 'leaf',
  id,
  tabs,
  activeKey,
});

const prefsOf = (map) => (draftKey) => ({
  modelSelection: map[draftKey] ?? null,
});

function Harness({ leaves, selection, resolvedDraftPrefsFor, connected = true, api, tick = 0 }) {
  useDraftStandbySync({ leaves, selection, resolvedDraftPrefsFor, connected, api });
  return React.createElement('div', { 'data-tick': tick });
}

test('useDraftStandbySync deduplicates re-renders and releases on model switch, navigation, and unmount', async (t) => {
  const calls = [];
  const api = {
    async invokeCapability(request) {
      calls.push(request);
      return { value: { ok: true } };
    },
  };
  const container = document.createElement('div');
  document.body.appendChild(container);
  const root = createRoot(container);
  t.after(async () => {
    await act(async () => {
      root.unmount();
    });
    container.remove();
  });

  const render = async (props) => {
    await act(async () => {
      root.render(React.createElement(Harness, { api, ...props }));
    });
  };

  // 1. Mount on New Task with ACP provider -> notifies once.
  const acpPrefs = prefsOf({ default: { provider: 'acp-antigravity', model: 'gemini-3-flash' } });
  const newLeaf = [leaf('p1', [{ kind: 'new' }], 'new:default')];
  await render({ leaves: newLeaf, selection: { kind: 'new' }, resolvedDraftPrefsFor: acpPrefs, tick: 1 });
  assert.deepEqual(calls, [{ capability: 'noteDraftProviders', args: [['acp-antigravity']] }]);

  // 2. Re-rendering with unchanged draft provider (e.g. typing) sends nothing.
  await render({ leaves: newLeaf, selection: { kind: 'new' }, resolvedDraftPrefsFor: acpPrefs, tick: 2 });
  assert.equal(calls.length, 1);

  // 3. Switching model away from ACP releases immediately.
  const openaiPrefs = prefsOf({ default: { provider: 'openai', model: 'gpt-5' } });
  await render({ leaves: newLeaf, selection: { kind: 'new' }, resolvedDraftPrefsFor: openaiPrefs, tick: 3 });
  assert.deepEqual(calls.at(-1), { capability: 'noteDraftProviders', args: [[]] });

  // 4. Switching back to ACP warms again.
  await render({ leaves: newLeaf, selection: { kind: 'new' }, resolvedDraftPrefsFor: acpPrefs, tick: 4 });
  assert.deepEqual(calls.at(-1), { capability: 'noteDraftProviders', args: [['acp-antigravity']] });

  // 5. Navigating away from New Task to a session releases immediately.
  const sessionLeaf = [leaf('p1', [{ kind: 'session', id: 'sess-1' }], 'session:sess-1')];
  await render({
    leaves: sessionLeaf,
    selection: { kind: 'session', id: 'sess-1' },
    resolvedDraftPrefsFor: acpPrefs,
    tick: 5,
  });
  assert.deepEqual(calls.at(-1), { capability: 'noteDraftProviders', args: [[]] });

  // 6. Returning to ACP New Task, disconnecting, then reconnecting resyncs the provider.
  await render({
    leaves: newLeaf,
    selection: { kind: 'new' },
    resolvedDraftPrefsFor: acpPrefs,
    connected: true,
    tick: 6,
  });
  assert.deepEqual(calls.at(-1), { capability: 'noteDraftProviders', args: [['acp-antigravity']] });
  const countBeforeDisconnect = calls.length;
  await render({
    leaves: newLeaf,
    selection: { kind: 'new' },
    resolvedDraftPrefsFor: acpPrefs,
    connected: false,
    tick: 7,
  });
  assert.equal(calls.length, countBeforeDisconnect);
  await render({
    leaves: newLeaf,
    selection: { kind: 'new' },
    resolvedDraftPrefsFor: acpPrefs,
    connected: true,
    tick: 8,
  });
  assert.deepEqual(calls.at(-1), { capability: 'noteDraftProviders', args: [['acp-antigravity']] });
  assert.equal(calls.length, countBeforeDisconnect + 1);

  // 7. Unmounting while holding an active ACP draft releases standby.
  await act(async () => {
    root.unmount();
  });
  assert.deepEqual(calls.at(-1), { capability: 'noteDraftProviders', args: [[]] });
});
