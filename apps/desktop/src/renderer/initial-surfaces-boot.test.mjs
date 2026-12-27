import assert from 'node:assert/strict';
import test from 'node:test';
import React from 'react';
import { harness } from './initial-surfaces-fixtures.mjs';

test('native boot keeps the mounted content inert until its ready frame, with bounded recovery', async (t) => {
  const view = harness(t);
  const { DesktopBootGate } = await import('./PaneSurfaceGate.tsx');
  const { _resetBootMetricsForTest } = await import('./boot-metrics.ts');
  _resetBootMetricsForTest();
  // biome-ignore lint/a11y/useButtonType: DOM fixture element, never submitted.
  const content = React.createElement('button', null, 'Restored task');
  await view.render(React.createElement(DesktopBootGate, { ready: false }, content));
  const original = view.host.querySelector('button');
  assert.ok(original.closest('[inert]'), 'a browser must not expose the unfinished task');
  await view.render(React.createElement(DesktopBootGate, { ready: true }, content));
  await view.advance(120);
  assert.equal(view.host.querySelector('button'), original, 'reveal does not remount the task');
  assert.equal(original.closest('[inert]'), null);
  await view.render(null);
  _resetBootMetricsForTest();
  await view.render(React.createElement(DesktopBootGate, { ready: false }, content));
  await view.advance(1_200);
  await view.advance(4_000);
  await view.advance(120);
  assert.equal(
    view.host.querySelector('button').closest('[inert]'),
    null,
    'a failed optional read must not leave an endless splash'
  );
});

test('remote boot cannot bypass connection or hydration and renders no connection card', async (t) => {
  const view = harness(t);
  window.mixdogRemoteServer = 'https://mixdog.test';
  const { DesktopBootGate } = await import('./PaneSurfaceGate.tsx');
  const { _resetBootMetricsForTest } = await import('./boot-metrics.ts');
  const { setRemoteConnectionState } = await import('./remote-connection-state.ts');
  _resetBootMetricsForTest();
  // biome-ignore lint/a11y/useButtonType: DOM fixture element, never submitted.
  const content = React.createElement('button', { id: 'task' }, 'Restored task');
  // Even disabling the native cover cannot bypass the remote connection gate.
  await view.render(React.createElement(DesktopBootGate, { ready: true, enabled: false }, content));
  const original = view.host.querySelector('#task');
  assert.ok(original.closest('[inert]'), 'missing approval is not a ready connection');
  await view.settle(() => setRemoteConnectionState('connecting'));
  await view.advance(1_200);
  await view.advance(30_000);
  assert.ok(original.closest('[inert]'), 'elapsed time cannot reveal an offline workspace');
  assert.equal(view.host.querySelector('.desktop-boot-cover .composer-connection-line'), null);
  assert.equal(view.host.querySelector('.desktop-boot-cover .remote-boot-line'), null);
  await view.settle(() => setRemoteConnectionState('syncing'));
  await view.advance(30_000);
  assert.ok(original.closest('[inert]'), 'an open socket is not completed synchronization');
  await view.render(React.createElement(DesktopBootGate, { ready: false }, content));
  await view.settle(() => setRemoteConnectionState('connected'));
  await view.advance(30_000);
  assert.ok(original.closest('[inert]'), 'connection alone cannot replace initial data');
  await view.render(React.createElement(DesktopBootGate, { ready: true }, content));
  // Losing the connection during the fade must cancel the pending handoff.
  await view.settle(() => setRemoteConnectionState('reconnecting'));
  await view.advance(120);
  assert.ok(original.closest('[inert]'));
  assert.notEqual(view.host.querySelector('.desktop-boot-cover').dataset.leaving, 'true');
  await view.settle(() => setRemoteConnectionState('connected'));
  await view.advance(120);
  assert.equal(view.host.querySelector('#task'), original);
  assert.equal(original.closest('[inert]'), null);
  assert.equal(view.host.querySelector('.desktop-boot-cover'), null);
});

test('failed remote snapshot stays unhydrated and recovers on connection without remounting', async (t) => {
  const view = harness(t);
  window.mixdogRemoteServer = 'https://mixdog.test';
  const { useDesktopState } = await import('./app-desktop-state.ts');
  const { setRemoteConnectionState } = await import('./remote-connection-state.ts');
  let calls = 0;
  const recovered = Promise.withResolvers();
  window.mixdogDesktop.getSnapshot = () => {
    calls++;
    return calls === 1 ? Promise.reject(new Error('Host offline')) : recovered.promise;
  };
  window.mixdogDesktop.subscribeState = () => () => {};
  function Probe() {
    const { hydrated, error } = useDesktopState();
    return React.createElement('output', { 'data-hydrated': String(hydrated) }, error);
  }
  await view.settle(() => setRemoteConnectionState('connecting'));
  await view.render(React.createElement(Probe));
  assert.equal(view.host.querySelector('output').dataset.hydrated, 'false');
  assert.equal(view.host.textContent, 'Host offline');
  await view.settle(() => setRemoteConnectionState('connected'));
  assert.equal(calls, 2);
  assert.equal(view.host.querySelector('output').dataset.hydrated, 'false');
  await view.settle(() => recovered.resolve({ sessionId: '' }));
  assert.equal(view.host.querySelector('output').dataset.hydrated, 'true');
  assert.equal(view.host.textContent, '');
  await view.settle(() => setRemoteConnectionState('reconnecting'));
  await view.settle(() => setRemoteConnectionState('connected'));
  assert.equal(calls, 2, 'a repaired initial read does not need another recovery read');
});

test('a snapshot read cut off by a dropped connection is read again once connected', async (t) => {
  const view = harness(t);
  window.mixdogRemoteServer = 'https://mixdog.test';
  const { useDesktopState } = await import('./app-desktop-state.ts');
  const { remoteConnectionInterruptedError, setRemoteConnectionState } = await import('./remote-connection-state.ts');
  let calls = 0;
  window.mixdogDesktop.getSnapshot = () => {
    calls++;
    return calls === 1 ? Promise.reject(remoteConnectionInterruptedError()) : Promise.resolve({ sessionId: '' });
  };
  window.mixdogDesktop.subscribeState = () => () => {};
  function Probe() {
    const { hydrated } = useDesktopState();
    return React.createElement('output', { 'data-hydrated': String(hydrated) });
  }
  await view.settle(() => setRemoteConnectionState('connecting'));
  await view.render(React.createElement(Probe));
  assert.equal(view.host.querySelector('output').dataset.hydrated, 'false');
  await view.settle(() => setRemoteConnectionState('connected'));
  assert.equal(calls, 2);
  assert.equal(view.host.querySelector('output').dataset.hydrated, 'true');
});

test('startup restore waits for the first session listing before dropping the stored session (phone has no catalog cache)', async (t) => {
  const view = harness(t);
  const { useAppStartupRestore } = await import('./use-app-startup-restore.ts');
  window.localStorage.setItem('test-session', 's-last');
  window.localStorage.removeItem('test-project');
  const calls = [];
  const base = {
    restoredFromStorage: false,
    startupFocusedPaneSelection: null,
    startupNavigationSelection: null,
    projectCatalogReady: true,
    snapshot: {},
    snapshotReady: true,
    selectionRef: { current: { kind: 'new' } },
    viewedSessionRef: { current: '' },
    unreadViewedSessionRef: { current: '' },
    setSelection() {},
    setStartupSettled() {},
    activateSelection: (selection) => calls.push(`activate:${selection.kind}`),
    openSessionRef: { current: async (id) => calls.push(`resume:${id}`) },
    lastNewTaskPrefs: { current: null },
    effectiveDraftProjectPath: (path) => path,
    preferredDraftProjectPath: '',
    setNewTaskDeferred() {},
    resetNewTaskDraft() {},
    lastSessionStorageKey: 'test-session',
    lastProjectStorageKey: 'test-project',
  };
  function Probe({ sessions, sessionCatalogReady }) {
    useAppStartupRestore({ ...base, sessions, sessionCatalogReady });
    return null;
  }
  await view.render(React.createElement(Probe, { sessions: [], sessionCatalogReady: false }));
  assert.deepEqual(calls, [], 'no blank task while the relay has not listed sessions');
  assert.equal(window.localStorage.getItem('test-session'), 's-last', 'the stored session survives the wait');
  await view.render(React.createElement(Probe, { sessions: [{ id: 's-last' }], sessionCatalogReady: true }));
  assert.deepEqual(calls, ['resume:s-last']);
});

test('a conversation the phone stored opens before the PC has listed its projects; one only listed waits', async (t) => {
  const view = harness(t);
  const { useAppStartupRestore } = await import('./use-app-startup-restore.ts');
  const { clearRemoteConnectionState, markStoredViewShown } = await import('./remote-connection-state.ts');
  t.after(clearRemoteConnectionState);
  window.localStorage.setItem('test-session', 's-last');
  window.localStorage.setItem('test-project', '/work/a');
  const calls = [];
  const props = {
    restoredFromStorage: false,
    startupFocusedPaneSelection: null,
    startupNavigationSelection: null,
    projectCatalogReady: false,
    snapshot: {},
    snapshotReady: true,
    sessionCatalogReady: false,
    selectionRef: { current: { kind: 'new' } },
    viewedSessionRef: { current: '' },
    unreadViewedSessionRef: { current: '' },
    setSelection() {},
    setStartupSettled() {},
    activateSelection: (selection) => calls.push(`activate:${selection.kind}`),
    openSessionRef: { current: async (id) => calls.push(`resume:${id}`) },
    lastNewTaskPrefs: { current: null },
    effectiveDraftProjectPath: (path) => path,
    preferredDraftProjectPath: '',
    setNewTaskDeferred() {},
    resetNewTaskDraft() {},
    lastSessionStorageKey: 'test-session',
    lastProjectStorageKey: 'test-project',
  };
  function Probe({ sessions }) {
    useAppStartupRestore({ ...props, sessions });
    return null;
  }
  await view.render(React.createElement(Probe, { sessions: [{ id: 's-last' }] }));
  assert.deepEqual(calls, []);
  markStoredViewShown();
  await view.render(React.createElement(Probe, { sessions: [{ id: 's-last' }, { id: 's-two' }] }));
  assert.deepEqual(calls, ['resume:s-last']);
});
