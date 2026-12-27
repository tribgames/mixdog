import assert from 'node:assert/strict';
import test from 'node:test';
import { installTestDom } from '../test-support/test-dom.mjs';

const { restore } = installTestDom(null, {
  jsdom: { pretendToBeVisual: true },
  expose: ['navigator', 'Node', 'Element', 'HTMLElement', 'Event', 'CustomEvent', 'MouseEvent', 'MutationObserver'],
});
test.after(() => restore());
globalThis.getComputedStyle = window.getComputedStyle.bind(window);
globalThis.ResizeObserver = class {
  observe() {}
  unobserve() {}
  disconnect() {}
};
window.matchMedia = () => ({ matches: false, addEventListener() {}, removeEventListener() {} });
// Every line has room: a foot's readout stands in its worded form.
window.HTMLCanvasElement.prototype.getContext = () => ({ measureText: () => ({ width: 1 }) });
Object.defineProperty(window.HTMLElement.prototype, 'clientWidth', { configurable: true, get: () => 600 });

const { default: React, act } = await import('react');
const { createRoot } = await import('react-dom/client');
const { ComposerElementActionsProvider } = await import('../composer-element-actions.ts');
const { ComposerIslandTabs, useIslandTabs } = await import('../composer-island-state.ts');
const { ComposerItemSlots } = await import('../composer-zones.tsx');
const { PaneKeyContext } = await import('../pane-key-context.ts');
const { defaultSessionLaneStore } = await import('../session-lane-store.ts');
const { ContextUsageIndicator } = await import('../transcript-status.tsx');
const { publishUsageDashboard } = await import('../usage-dashboard-store.ts');
const { clearQuotaFocus, peekQuotaFocus } = await import('../usage-surface-mode.ts');
const { ComposerPanelContent, ComposerPanelFrame } = await import('./host.tsx');
const { COMPOSER_PANELS, panelOf } = await import('./registry.ts');
const h = React.createElement;

const HOUR = 3_600_000;
const text = (node) => (node ? node.textContent.replace(/\s+/g, ' ').trim() : null);
let sessions = 0;

/** A conversation with `snapshot` as its lane; `next` publishes another state of it. */
function conversation(snapshot) {
  sessions += 1;
  const sessionId = `figures-${sessions}`;
  const next = (more) =>
    defaultSessionLaneStore.apply({ sessionId, frameSource: 'live', snapshot: { sessionId, busy: false, ...more } });
  next(snapshot);
  return {
    sessionId,
    next: (more) =>
      act(async () => {
        next(more);
        // What a running turn publishes is told once a frame.
        await new Promise((resolve) => requestAnimationFrame(resolve));
      }),
  };
}

/** The panel of `element` open in a composer, `ring` its context element. */
async function open(t, element, { panel: Panel, actions, ring, ...props } = {}) {
  const panel = panelOf(element);
  const { default: Loaded } = await COMPOSER_PANELS[panel].module.load();
  const host = document.createElement('main');
  document.body.append(host);
  const root = createRoot(host);
  t.after(async () => {
    await act(async () => root.unmount());
    host.remove();
  });
  let tabs;
  function Tabs() {
    tabs = useIslandTabs();
    return null;
  }
  const source = { sessionId: '', projectPath: '/repo', projectLabel: 'repo', provider: 'p', model: 'm', ...props };
  const content = Panel
    ? h(Loaded, { element, leafId: '', inUse: { provider: 'p', model: 'm' }, close: () => tabs[1](''), ...source })
    : h(ComposerPanelContent, source);
  const tree = h(
    ComposerIslandTabs,
    { scope: 's' },
    h(Tabs),
    ring && h(ContextUsageIndicator, ring),
    h(ComposerPanelFrame, { panel }),
    content
  );
  await act(async () =>
    root.render(
      h(
        PaneKeyContext.Provider,
        { value: 'pane-1' },
        h(ComposerItemSlots, null, h(ComposerElementActionsProvider, { value: actions ?? null }, tree))
      )
    )
  );
  if (!Panel) await act(async () => tabs[1](`panel:${element}`));
  return {
    host,
    root,
    tab: () => tabs[0],
    all: (selector) => [...host.querySelectorAll(selector)],
    press: (button) => act(async () => button.click()),
    foot: () => host.querySelector('.composer-island-panel-foot'),
  };
}

const usageActions = () => {
  const opened = [];
  return { opened, openUsage: () => opened.push(window.localStorage.getItem('mixdog.desktop.usage-surface-mode.v1')) };
};
const STATS = {
  usageReadout: {
    input: 100_000,
    cacheRead: 4_900_000,
    cacheWrite: 0,
    cacheHitShare: 0.98,
    output: 40_000,
    requestMs: 1000,
    requestOutputTokens: 62,
  },
};
/** What the ledger answers for each conversation. */
const ledger = new Map();
const priced = (sessionId, costUsd) => {
  ledger.set(sessionId, { turns: 1, costUsd, costUnpricedTurns: 0, unmeasuredTurns: 0 });
  return sessionId;
};

test.describe('usage', () => {
  const now = Date.now();
  test.before(() =>
    publishUsageDashboard({
      rows: [
        {
          id: 'anthropic-oauth',
          group: 'oauth',
          authenticated: true,
          windows: [
            { label: '5H', usedPct: 24, resetAt: now + 3.2 * HOUR },
            { label: '7D', usedPct: 93 },
            { label: 'FABLE', resetAt: now + 48 * HOUR },
          ],
        },
        { id: 'openai-oauth', group: 'oauth', authenticated: true, windows: [{ label: '5H', usedPct: 72 }] },
      ],
    })
  );
  test.before(() => {
    window.mixdogDesktop = { invokeCapability: async ({ sessionId }) => ({ value: ledger.get(sessionId) ?? null }) };
  });
  test.after(() => delete window.mixdogDesktop);
  test.afterEach(() => clearQuotaFocus());

  test('each provider’s limits with their share and reset, and what is not known left out', async (t) => {
    const { all } = await open(t, 'usage', { actions: usageActions() });
    const rows = Object.fromEntries(
      all('.composer-usage-limit').map((row) => [
        row.getAttribute('aria-label'),
        [
          text(row.querySelector('.agent-activity-status')),
          row.querySelector('.composer-usage-limit-meter').hidden ? null : row.querySelector('i').style.width,
          row.querySelector('.composer-usage-limit-meter').className.split(' ')[1] ?? '',
        ],
      ])
    );
    assert.deepEqual(rows, {
      'Codex 5H, 72%': ['72%', '72%', 'tone-warning'],
      'Claude 5H, 24%, Resets in 3h 12m': ['Resets in 3h 12m·24%', '24%', ''],
      'Claude 7D, 93%': ['93%', '93%', 'tone-danger'],
      'Claude FABLE, Resets in 2d': ['Resets in 2d', null, ''],
    });
    assert.deepEqual(all('.composer-usage-provider').map(text), ['Codex', 'Claude']);
  });

  test('a limit opens its own quota and the foot the token usage, each closing the panel', async (t) => {
    const actions = usageActions();
    const { sessionId } = conversation({ stats: { ...STATS, costUsd: 0 } });
    priced(sessionId, 3.4);
    const { all, press, foot, tab } = await open(t, 'usage', {
      actions,
      sessionId,
      provider: 'anthropic-oauth',
      model: 'claude-opus-5',
    });
    await press(all('.composer-usage-limit')[1]);
    assert.deepEqual(peekQuotaFocus(), { provider: 'anthropic-oauth', window: '5H', account: '' });
    assert.deepEqual([tab(), actions.opened], ['', ['quota']]);

    clearQuotaFocus();
    const again = await open(t, 'usage', { actions, sessionId });
    assert.equal(text(again.foot()), '5.0M tokens·62 tok/s·Cache hit 98.0%·$3.40');
    await again.press(again.foot().querySelector('button'));
    assert.deepEqual([again.tab(), actions.opened], ['', ['quota', 'tokens']]);
    assert.equal(foot(), null, 'a closed panel draws nothing');
  });

  test('a new task has no foot, a session without a cost or a cache hit no word of them', async (t) => {
    assert.equal((await open(t, 'usage')).foot(), null);
    const stats = { usageReadout: { ...STATS.usageReadout, cacheRead: 0, cacheHitShare: undefined }, costUsd: 0 };
    const { foot } = await open(t, 'usage', { sessionId: priced(conversation({ stats }).sessionId, 0) });
    assert.equal(text(foot()), '140.0k tokens·62 tok/s');
  });

  test('with nowhere to open the usage page nothing is a button', async (t) => {
    const { all } = await open(t, 'usage', { sessionId: conversation({ stats: STATS }).sessionId });
    assert.deepEqual(
      all('button').map((button) => button.className),
      ['composer-island-close']
    );
    assert.equal(all('.composer-usage-limit').length, 4);
  });

  test('a provider’s own element brings its limits to the top of the list', async (t) => {
    const place = Object.getOwnPropertyDescriptor(window.HTMLElement.prototype, 'offsetTop');
    Object.defineProperty(window.HTMLElement.prototype, 'offsetTop', {
      configurable: true,
      get() {
        return 8 + [...this.parentElement.children].indexOf(this) * 32;
      },
    });
    t.after(() => Object.defineProperty(window.HTMLElement.prototype, 'offsetTop', place));
    const { all } = await open(t, 'usage:claude');
    assert.equal(all('.composer-usage-limits')[0].scrollTop, 64);
    assert.equal((await open(t, 'usage')).all('.composer-usage-limits')[0].scrollTop, 0);
  });
});
