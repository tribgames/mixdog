import assert from 'node:assert/strict';
import test from 'node:test';
import { installTestDom } from './test-support/test-dom.mjs';

const { restore } = installTestDom(null, {
  jsdom: { pretendToBeVisual: true },
  expose: ['navigator', 'Node', 'Element', 'HTMLElement', 'Event', 'CustomEvent', 'MouseEvent', 'MutationObserver'],
});
test.after(() => restore());
window.matchMedia = () => ({ matches: false, addEventListener() {}, removeEventListener() {} });
globalThis.getComputedStyle = window.getComputedStyle.bind(window);
window.mixdogDesktop = {
  invokeCapability: async () => ({ value: null }),
  visualizeCommand: async () => ({}),
};

const { default: React, act } = await import('react');
const { createRoot } = await import('react-dom/client');
const { COMPOSER_EXTRA_ELEMENTS } = await import('./composer-extra-elements.tsx');
const { ComposerElementActionsProvider } = await import('./composer-element-actions.ts');
const { ComposerIslandTabs, useIslandTabs } = await import('./composer-island-state.ts');
const { PaneKeyContext } = await import('./pane-key-context.ts');
const { defaultSessionLaneStore } = await import('./session-lane-store.ts');
const { DEFAULT_WORKBENCH_SIDE_VIEW_LAYOUT } = await import('./side-view-groups.ts');
const { SurfaceActiveContext } = await import('./surface-activity.ts');
const { focusQuotaUsage, peekQuotaFocus } = await import('./usage-surface-mode.ts');

const h = React.createElement;

const descriptors = new Map(
  ['terminal', 'browser', 'files', 'visualize'].map((id) => [id, { id, label: `View ${id}`, icon: () => h('svg') }])
);

/** The element `id` in a pane of the app's shell, with what its clicks asked for and the panel they opened. */
async function mount(t, id, props = {}, { views = DEFAULT_WORKBENCH_SIDE_VIEW_LAYOUT.right } = {}) {
  const asked = [];
  const actions = {
    openView: (...args) => asked.push(['view', ...args]),
    openSessions: () => asked.push(['sessions']),
    openUsage: () => asked.push(['usage']),
    views,
    descriptors,
  };
  const host = document.createElement('main');
  document.body.append(host);
  const root = createRoot(host);
  const unmount = () => act(async () => root.unmount());
  t.after(async () => {
    await unmount();
    host.remove();
    defaultSessionLaneStore.clear();
  });
  const painted = [];
  let opened = '';
  function Opened() {
    [opened] = useIslandTabs();
    return null;
  }
  const Element = COMPOSER_EXTRA_ELEMENTS[id];
  function Beside() {
    return h('i');
  }
  const render = ({ active = true, ...more } = {}) =>
    act(async () =>
      root.render(
        h(
          ComposerElementActionsProvider,
          { value: actions },
          h(
            PaneKeyContext.Provider,
            { value: 'pane-1' },
            h(
              SurfaceActiveContext.Provider,
              { value: active },
              h(
                ComposerIslandTabs,
                { scope: 's1' },
                h(
                  React.Profiler,
                  { id, onRender: () => painted.push(host.textContent) },
                  h(Element, { compact: false, sessionId: 's1', projectPath: '', projectLabel: '', ...props, ...more })
                ),
                h(Opened)
              )
            ),
            h(Beside)
          )
        )
      )
    );
  await render();
  return {
    asked,
    opened: () => opened,
    render,
    unmount,
    /** What each commit of the element left on screen. */
    painted,
    node: () => host.querySelector('.composer-element'),
    text: () => host.querySelector('.composer-element')?.textContent ?? null,
    click: () => act(async () => host.querySelector('button.composer-element').click()),
  };
}

const lane = (sessionId, fields) =>
  act(async () =>
    defaultSessionLaneStore.apply({ sessionId, frameSource: 'live', snapshot: { sessionId, ...fields } })
  );

test('cost: the usage ledger’s, whatever the live stats count', async (t) => {
  const asked = [];
  const { invokeCapability } = window.mixdogDesktop;
  t.after(() => Object.assign(window.mixdogDesktop, { invokeCapability }));
  window.mixdogDesktop.invokeCapability = async (request) => {
    asked.push(request);
    const costUsd = request.sessionId === 'ledger-cost' ? 3.4 : 0;
    return { value: { turns: 2, costUsd, costUnpricedTurns: 0, unmeasuredTurns: 0 } };
  };
  await lane('s1', { stats: { costUsd: 9 } });
  const free = await mount(t, 'cost');
  assert.equal(free.node(), null);
  const view = await mount(t, 'cost', { sessionId: 'ledger-cost' });
  assert.deepEqual(
    asked.map(({ capability, sessionId }) => [capability, sessionId]),
    [
      ['getSessionUsage', 's1'],
      ['getSessionUsage', 'ledger-cost'],
    ]
  );
  assert.equal(view.text(), '$3.40');
  assert.equal(view.node().title, '$3.40 API value');
  // A limit pressed whose window closed before it had loaded.
  focusQuotaUsage({ provider: 'openai-oauth' });
  await view.click();
  assert.deepEqual([view.opened(), view.asked], ['', [['usage']]]);
  assert.equal(window.localStorage.getItem('mixdog.desktop.usage-surface-mode.v1'), 'tokens');
  assert.equal(peekQuotaFocus(), null, 'the window opens on the token usage');
});
