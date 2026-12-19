import React, { act } from 'react';
import { createRoot } from 'react-dom/client';
import { installTestDom } from './test-support/test-dom.mjs';
import { createRendererClock } from '../../scripts/test-renderer-clock.mjs';
function harness(t, { globalTimers = false } = {}) {
  const clock = createRendererClock();
  const { dom, restore } = installTestDom(null, {
    html: '<!doctype html><body><main></main></body>',
    jsdom: { pretendToBeVisual: true },
    expose: ['navigator', 'HTMLElement', 'Node', 'Event', 'CustomEvent'],
    globals: {
      ResizeObserver: class {
        observe() {}
        disconnect() {}
      },
      ...(globalTimers
        ? {
            setTimeout: clock.win.setTimeout,
            clearTimeout: clock.win.clearTimeout,
          }
        : {}),
    },
  });
  Object.assign(window, {
    setTimeout: clock.win.setTimeout,
    clearTimeout: clock.win.clearTimeout,
    setInterval: clock.win.setInterval,
    clearInterval: clock.win.clearInterval,
    requestAnimationFrame: (callback) => clock.win.setTimeout(() => callback(clock.now), 16),
    cancelAnimationFrame: clock.win.clearTimeout,
    matchMedia: () => ({ matches: false, addEventListener() {}, removeEventListener() {} }),
    mixdogDesktop: {
      rendererDiagnostic() {},
      invokeCapability: () => new Promise(() => {}),
      listAgentPool: () => new Promise(() => {}),
    },
  });
  const host = document.querySelector('main');
  const root = createRoot(host);
  const originalNow = Date.now;
  if (globalTimers) Date.now = () => clock.now;
  t.after(async () => {
    await act(async () => root.unmount());
    if (globalTimers) Date.now = originalNow;
    clock.timers.clear();
    restore();
  });
  return {
    host,
    root,
    dom,
    render: (node) => act(async () => root.render(node)),
    advance: (ms) => act(async () => clock.advance(ms)),
    settle: (work) =>
      act(async () => {
        work();
        await clock.settle();
      }),
  };
}
// A host whose `sections` source the test drives: `snapshot` is held until `loaded` resolves with the entries, and
// `push` delivers a later change the way the core pushes one.
function pushedSections() {
  const loaded = Promise.withResolvers();
  let listener = () => {};
  let revision = 0;
  const entry = (section, value) => ({ section, key: null, revision: ++revision, value });
  return {
    source: {
      core: async () => false,
      snapshot: async () => ({ status: 'ready', entries: await loaded.promise }),
      subscribe: (next) => {
        listener = next;
        return () => {};
      },
    },
    entry,
    load: (entries) => loaded.resolve(entries),
    push: (section, value) =>
      listener({ kind: 'sections', changes: [{ section, key: null, entry: entry(section, value) }] }),
  };
}
async function inheritedModeHarness(
  t,
  { configured = 'focused', activeSession = 'swarm', failFirstRead = false, olderHost = false } = {}
) {
  const view = harness(t);
  const state = { configured, calls: [], failNext: failFirstRead, changeListener: null, settingsListeners: 0 };
  // The ONLY host event the store may follow; a settings-changed subscription is a defect.
  window.mixdogDesktop.subscribeOrchestrationModeChanged = (listener) => {
    state.changeListener = listener;
    return () => {
      state.changeListener = null;
    };
  };
  window.mixdogDesktop.subscribeSettingsChanged = () => {
    state.settingsListeners += 1;
    return () => {};
  };
  state.emit = (mode) => {
    state.configured = mode;
    state.changeListener({ mode });
  };
  window.mixdogDesktop.invokeCapability = async (request) => {
    state.calls.push(request.capability);
    if (request.capability === 'getOrchestrationMode') return { value: activeSession, snapshot: null };
    if (request.capability === 'getConfiguredOrchestrationMode') {
      if (olderHost) throw new TypeError('capability is unavailable.');
      if (state.failNext) {
        state.failNext = false;
        throw new Error('host unavailable');
      }
      return { value: state.configured, snapshot: null };
    }
    return { value: request.args[0], snapshot: null };
  };
  const { _resetInheritedOrchestrationModeForTest } = await import('./orchestration-mode-store.ts');
  _resetInheritedOrchestrationModeForTest();
  const { OrchestrationModeSelect } = await import('./model-controls.tsx');
  const props = { disabled: false, invokeResult: (work) => work(), applySnapshot() {} };
  const composer = (id) =>
    React.createElement('section', { id, key: id }, React.createElement(OrchestrationModeSelect, props));
  const open = (...ids) => view.render(React.createElement(React.Fragment, null, ...ids.map(composer)));
  return { view, state, open, text: (id) => view.host.querySelector(`#${id}`)?.textContent ?? '' };
}
function stubFades(t, fades) {
  const proto = window.HTMLElement.prototype;
  proto.getAnimations = () => fades();
  t.after(() => {
    delete proto.getAnimations;
  });
}
const brandFade = (target, finished, animationName = 'desktop-boot-brand-in') => ({
  animationName,
  effect: { target },
  finished,
});
async function bootedGate(t) {
  const view = harness(t);
  const { DesktopBootGate } = await import('./PaneSurfaceGate.tsx');
  const { _resetBootMetricsForTest } = await import('./boot-metrics.ts');
  _resetBootMetricsForTest();
  const boot = async (children) => {
    await view.render(React.createElement(DesktopBootGate, { ready: true }, children));
    await view.advance(120);
    return view.host.querySelector('.desktop-boot-gate');
  };
  return { view, boot };
}

export { bootedGate, brandFade, harness, inheritedModeHarness, pushedSections, stubFades };
