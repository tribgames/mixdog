import assert from 'node:assert/strict';
import test from 'node:test';
import React from 'react';
import { bootedGate, brandFade, harness, stubFades } from './initial-surfaces-fixtures.mjs';

test('the boot brand fade leaves the gate once it finishes, so a later watermark starts at its final opacity', async (t) => {
  const { view, boot } = await bootedGate(t);
  const finished = Promise.withResolvers();
  stubFades(t, () => [brandFade(document.querySelector('.welcome-logo'), finished.promise)]);
  const gate = await boot(React.createElement('div', { className: 'welcome-logo' }));
  // The fade is still running: the attribute that drives it stays.
  assert.equal(gate.dataset.brandHandoff, 'desktop', 'the first boot fade still plays');
  await view.settle(() => finished.resolve());
  assert.equal(gate.dataset.brandHandoff, undefined);
});

test('an interrupted or removed boot fade (animationcancel) also settles the gate', async (t) => {
  const { view, boot } = await bootedGate(t);
  const finished = Promise.withResolvers();
  stubFades(t, () => [brandFade(document.querySelector('.welcome-logo'), finished.promise)]);
  const gate = await boot(React.createElement('div', { className: 'welcome-logo' }));
  assert.equal(gate.dataset.brandHandoff, 'desktop');
  await view.settle(() => finished.reject(new DOMException('cancelled', 'AbortError')));
  assert.equal(gate.dataset.brandHandoff, undefined);
});

test('a cold slot keeps its box at once and shows its shapes only after a short beat', async () => {
  const { JSDOM } = await import('jsdom');
  const { readFileSync } = await import('node:fs');
  const css = readFileSync(new URL('./initial-surface.css', import.meta.url), 'utf8');
  const dom = new JSDOM(`<!doctype html><html><head><style>${css}</style></head><body>
    <div class="initial-surface initial-surface--list" id="slot"><span class="initial-surface-shapes" id="shapes"></span></div>
  </body></html>`);
  const style = (id) => dom.window.getComputedStyle(dom.window.document.getElementById(id));
  assert.equal(style('slot').minHeight, '112px', 'the reserved box is not delayed');
  assert.notEqual(style('slot').opacity, '0');
  assert.equal(style('shapes').opacity, '0');
  assert.match(style('shapes').animation || style('shapes').animationDelay, /200ms/);
  dom.window.close();
});

test('the boot-only hide rule keys on a class the gate drops at the hand-off', async (t) => {
  const { JSDOM } = await import('jsdom');
  const { readFileSync } = await import('node:fs');
  const css = readFileSync(new URL('./desktop/19-studio.css', import.meta.url), 'utf8');
  const markup = (className) =>
    // A descendant that sets its own visibility (the reason for the `*`).
    new JSDOM(`<!doctype html><html><head><style>p span { visibility: visible }</style><style>${css}</style></head><body>
      <div class="${className}" data-ready="false"><div class="desktop-boot-gate-content"><p><span id="leaf">x</span></p></div></div>
    </body></html>`);
  const booting = markup('desktop-boot-gate is-booting');
  assert.equal(
    booting.window.getComputedStyle(booting.window.document.getElementById('leaf')).visibility,
    'hidden',
    'every descendant stays hidden under the cover'
  );
  booting.window.close();
  // Without the boot class the rule never applies, whatever data-ready says.
  const settled = markup('desktop-boot-gate');
  assert.equal(settled.window.getComputedStyle(settled.window.document.getElementById('leaf')).visibility, 'visible');
  settled.window.close();

  const view = harness(t);
  const { DesktopBootGate } = await import('./PaneSurfaceGate.tsx');
  await view.render(React.createElement(DesktopBootGate, { ready: false }, React.createElement('div')));
  assert.equal(view.host.querySelector('.desktop-boot-gate').classList.contains('is-booting'), true);
  await view.render(React.createElement(DesktopBootGate, { ready: true }, React.createElement('div')));
  await view.advance(120);
  const gate = view.host.querySelector('.desktop-boot-gate');
  assert.equal(gate.dataset.ready, 'true');
  assert.equal(gate.classList.contains('is-booting'), false);
});

test('a hidden logo or no logo plays no fade, so nothing is left to wait for', async (t) => {
  const { boot } = await bootedGate(t);
  stubFades(t, () => []); // display:none / reduced motion / no watermark: no running animation
  const gate = await boot(React.createElement('div', { className: 'welcome-logo' }));
  assert.equal(gate.dataset.brandHandoff, undefined);
});

test('only the watermark fade holds the gate: other animations and other targets are ignored', async (t) => {
  const { boot } = await bootedGate(t);
  const never = new Promise(() => {});
  stubFades(t, () => [
    brandFade(document.querySelector('.welcome-logo'), never, 'some-other-animation'),
    brandFade(document.querySelector('.not-the-logo'), never),
  ]);
  const gate = await boot(
    React.createElement(
      React.Fragment,
      null,
      React.createElement('div', { className: 'welcome-logo' }),
      React.createElement('div', { className: 'not-the-logo' })
    )
  );
  // Neither pending animation qualifies, so neither holds the attribute.
  assert.equal(gate.dataset.brandHandoff, undefined);
});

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

test('start screen preference opens a projectless new conversation over both startup restore paths, otherwise the restored one', async (t) => {
  const view = harness(t);
  const { useAppStartupRestore } = await import('./use-app-startup-restore.ts');
  const restoredSession = { kind: 'session', id: 's-restored' };
  async function launch({ startFresh, restoredFromStorage }) {
    window.localStorage.setItem('test-session', 's-last');
    window.localStorage.setItem('test-project', '/work/a');
    const calls = [];
    const props = {
      restoredFromStorage,
      startupFocusedPaneSelection: restoredFromStorage ? restoredSession : null,
      startupNavigationSelection: restoredFromStorage ? restoredSession : null,
      startFresh,
      startProjectlessTask: () => calls.push('projectless'),
      projectCatalogReady: true,
      snapshot: {},
      snapshotReady: true,
      sessions: [{ id: 's-last' }],
      selectionRef: { current: { kind: 'new' } },
      viewedSessionRef: { current: '' },
      unreadViewedSessionRef: { current: '' },
      setSelection: (selection) => calls.push(`select:${selection.id}`),
      setStartupSettled() {},
      activateSelection: (selection) => calls.push(`activate:${selection.kind}`),
      openSessionRef: { current: async (id) => calls.push(`resume:${id}`) },
      lastNewTaskPrefs: { current: null },
      effectiveDraftProjectPath: (path) => path,
      preferredDraftProjectPath: '',
      setNewTaskDeferred() {},
      resetNewTaskDraft: (path) => calls.push(`draft:${path}`),
      lastSessionStorageKey: 'test-session',
      lastProjectStorageKey: 'test-project',
    };
    function Probe() {
      useAppStartupRestore(props);
      return null;
    }
    await view.render(React.createElement(Probe));
    return calls;
  }
  assert.deepEqual(await launch({ startFresh: true, restoredFromStorage: true }), ['projectless']);
  assert.deepEqual(await launch({ startFresh: true, restoredFromStorage: false }), ['projectless']);
  assert.deepEqual(await launch({ startFresh: false, restoredFromStorage: true }), ['select:s-restored']);
  assert.deepEqual(await launch({ startFresh: false, restoredFromStorage: false }), ['resume:s-last']);
});

test('start screen preference defaults to a projectless draft on desktop and to the last conversation elsewhere', async (t) => {
  harness(t);
  const { setStartupView } = await import('./startup-view-preference.ts');
  window.sessionStorage.clear();
  window.localStorage.removeItem('mixdog.desktop.startup-view.v1');
  const { startsOnProjectlessDraft: phoneLaunch } = await import('./startup-view-preference.ts?phone');
  assert.equal(phoneLaunch(), false, 'the phone and web clients keep reopening their last conversation');
  const previousDesktop = window.mixdogDesktop;
  window.mixdogDesktop = { ...previousDesktop, bootContext: { bootId: 'boot-test' } };
  try {
    window.sessionStorage.clear();
    const { startsOnProjectlessDraft: firstLaunch } = await import('./startup-view-preference.ts?default');
    assert.equal(firstLaunch(), true, 'the default start screen opens a projectless new conversation');
    window.sessionStorage.clear();
    assert.ok(setStartupView('last'));
    const { startsOnProjectlessDraft: relaunch } = await import('./startup-view-preference.ts?launch');
    assert.equal(relaunch(), false, 'a launch set to the last working position resumes it');
  } finally {
    window.mixdogDesktop = previousDesktop;
  }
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
