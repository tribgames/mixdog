import assert from 'node:assert/strict';
import test from 'node:test';
import { setHistoryPositions } from '../../../../../packages/protocol-client/src/rows.ts';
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
const { waitingTranscriptJump } = await import('../transcript-jump.ts');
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

test.describe('context', () => {
  const READING = { currentContextTokens: 84_000, currentContextSource: 'last_api_request' };
  const LANE = { provider: 'p', model: 'm', contextWindow: 200_000, displayContextWindow: 200_000, stats: READING };
  const row = (key, tokens) => ({ key, tokens, countedTokens: tokens });
  const status = {
    measurement: { source: 'last_api_request', tokens: 84_000 },
    composition: [row('system', 12_000), row('messages', 72_000)],
  };
  let calls = [];
  let answer = status;
  test.beforeEach(() => {
    calls = [];
    answer = status;
    window.mixdogDesktop = {
      invokeCapability: async (request) => {
        calls.push(request.capability);
        return { value: request.capability === 'contextStatus' ? answer : null };
      },
    };
  });
  test.afterEach(() => {
    window.mixdogDesktop = {};
  });
  const actionsOf = (all) => all('.composer-island-button').map((button) => [text(button), button.disabled]);

  test('the ring opens the panel, which alone reads what the window holds', async (t) => {
    const { sessionId } = conversation(LANE);
    const details = [];
    const ring = { snapshot: { sessionId, ...LANE }, onViewDetails: () => details.push(sessionId) };
    const { host, all, press, tab } = await open(t, 'context', { sessionId, ring });
    const button = host.querySelector('.session-context-indicator > button');
    await press(button);
    assert.deepEqual([tab(), button.getAttribute('aria-expanded'), button.title], ['', 'false', 'Context 42% used']);
    assert.equal(host.querySelector('.session-context-popover'), null, 'no card besides the panel');
    assert.equal(text(document.getElementById(button.getAttribute('aria-describedby'))), '84K / 200K');
    calls = [];
    await act(async () => {});
    assert.deepEqual(calls, []);

    await press(button);
    assert.equal(tab(), 'panel:context');
    assert.equal(text(host.querySelector('.composer-island-phead-meta')), '84k / 200k · 42.0%');
    assert.equal(host.querySelector('.composer-island-panel [draggable]'), null, 'nor the side panel’s own head');
    assert.deepEqual(all('.session-rail-part').map(text), ['Messages72k36.0%', 'System prompt12k6.0%']);
    assert.deepEqual(actionsOf(all), [
      ['Compact', false],
      ['View context details', false],
    ]);
    await press(all('.composer-island-button')[0]);
    assert.ok(calls.includes('compact'));
    await press(all('.composer-island-button')[1]);
    assert.deepEqual([tab(), details], ['', [sessionId]]);
  });

  test('without an island the ring keeps its card', async (t) => {
    const host = document.createElement('main');
    document.body.append(host);
    const root = createRoot(host);
    t.after(async () => {
      await act(async () => root.unmount());
      host.remove();
    });
    await act(async () => root.render(h(ContextUsageIndicator, { snapshot: { sessionId: 'alone', ...LANE } })));
    await act(async () => host.querySelector('button').click());
    assert.equal(host.querySelector('.session-context-indicator').dataset.open, 'true');
    assert.ok(host.querySelector('.session-context-popover'));
  });

  test('a running turn and a link that is down refuse Compact, and neither the details', async (t) => {
    const { sessionId, next } = conversation({ ...LANE, busy: true });
    const { all, press } = await open(t, 'context', { sessionId });
    const refused = [
      ['Compact', true],
      ['View context details', false],
    ];
    assert.deepEqual(actionsOf(all), refused);
    await next(LANE);
    assert.equal(actionsOf(all)[0][1], false);

    const down = await open(t, 'context', { panel: true, sessionId, readOnly: true });
    assert.deepEqual(actionsOf(down.all), refused);
    await press(down.all('.composer-island-button')[0]);
    assert.equal(calls.includes('compact'), false);
  });

  test('after a compaction the head tells what its rows are estimated to hold', async (t) => {
    answer = {
      usedTokens: 20_000,
      usedSource: 'post_compact',
      composition: [
        { key: 'system', tokens: 12_000 },
        { key: 'messages', tokens: 8_000 },
      ],
    };
    const stats = { currentContextTokens: null, currentContextSource: 'pending' };
    const { sessionId } = conversation({ ...LANE, stats });
    const { host, all } = await open(t, 'context', { sessionId });
    assert.equal(text(host.querySelector('.composer-island-phead-meta')), '20k / 200k · 10.0%');
    assert.deepEqual(all('.session-rail-part').map(text), ['System prompt12k6.0%', 'Messages8.0k4.0%']);
  });

  test('a window of unknown size tells what it holds and no share of it', async (t) => {
    const { sessionId } = conversation({ provider: 'p', model: 'm', stats: READING });
    const { host, all } = await open(t, 'context', { sessionId });
    assert.equal(text(host.querySelector('.composer-island-phead-meta')), '84K');
    assert.equal(host.querySelector('.session-rail-meter'), null);
    assert.equal(all('.composer-island-button').length, 2);

    const none = await open(t, 'context');
    assert.equal(none.all('button').length, 1, 'a new task has nothing to compact or to tell in detail');
    assert.equal(text(none.host.querySelector('.composer-island-pbody')), 'No usage recorded yet.');
  });
});

test.describe('time', () => {
  const at = Date.now();
  const ask = (id, words, position) => {
    const item = { kind: 'user', id, text: words };
    return position ? setHistoryPositions(item, position, position) : item;
  };
  const end = (id, elapsedMs, more = {}) => ({
    kind: 'turndone',
    id,
    elapsedMs,
    status: 'completed',
    at: at - HOUR,
    ...more,
  });
  const rowsOf = (all) =>
    all('.agent-pool-row').map((row) => [
      text(row.querySelector('.agent-pool-name')),
      text(row.querySelector('time')),
      row.querySelector('.step-ring').dataset.state,
    ]);

  test('the turns, newest first, with the running one’s clock in its row and in the sum', async (t) => {
    t.mock.timers.enable({ apis: ['Date'], now: at });
    const { sessionId } = conversation({
      busy: true,
      items: [
        ask('u1', 'Fix the\nsign-in'),
        end('d1', 1_034_000),
        ask('u2', 'Run the checks'),
        end('d2', 116_000, { status: 'cancelled' }),
        // The report of a task it started woke it: still the same request.
        end('d3', 4_000),
        ask('u3', 'Commit it'),
        { ...ask('steer', 'and push'), steered: true },
      ],
      spinner: { active: true, startedAt: at - 200_000, pausedMs: 20_000 },
    });
    const { all, foot, host } = await open(t, 'time', { sessionId });
    assert.deepEqual(rowsOf(all), [
      ['Commit it', '3:00', 'active'],
      ['Run the checks', '2:00', 'complete'],
      ['Fix the sign-in', '17:14', 'complete'],
    ]);
    assert.equal(text(host.querySelector('.composer-island-tab')), 'Working time3');
    assert.ok(host.querySelector('.composer-island-tab .composer-island-pulse'));
    assert.equal(text(foot()), '3 turns·22m 14s in all');
  });

  test('a running turn keeps its clock between two phases, and its end takes the clock’s place', async (t) => {
    t.mock.timers.enable({ apis: ['Date'], now: at });
    const items = [ask('u1', 'Commit it')];
    const running = { busy: true, items, spinner: { active: true, startedAt: at - 200_000 } };
    const { sessionId, next } = conversation(running);
    const { all, foot, host } = await open(t, 'time', { sessionId });
    await next({ ...running, spinner: null });
    assert.deepEqual(rowsOf(all), [['Commit it', '3:20', 'active']]);
    await next({ ...running, items: [...items, end('d1', 201_000, { at: at + 1 })] });
    assert.deepEqual(rowsOf(all), [['Commit it', '3:21', 'complete']]);
    assert.equal(host.querySelector('.composer-island-pulse'), null);
    assert.equal(text(foot()), '1 turn·3m 21s in all');
  });

  test('a turn with no time told shows none, and a conversation held in part says so', async (t) => {
    const { sessionId } = conversation({
      transcriptHistory: 'older',
      items: [
        end('d0', 60_000),
        ask('u1', ''),
        end('d1', undefined),
        ask('u2', 'Stopped'),
        end('d2', 5_000, { status: 'failed' }),
      ],
    });
    const { all, foot } = await open(t, 'time', { sessionId });
    assert.deepEqual(rowsOf(all), [
      ['Stopped', '0:05', 'dropped'],
      ['Message', null, 'complete'],
      ['Previous messages', '1:00', 'complete'],
    ]);
    assert.equal(text(foot()), '3 recent turns·1m 5s in all');

    const untold = await open(t, 'time', {
      sessionId: conversation({ items: [ask('u1', 'Hi'), end('d1')] }).sessionId,
    });
    assert.equal(text(untold.foot()), '1 turn');
    const draft = await open(t, 'time');
    assert.deepEqual([draft.foot(), draft.all('.agent-pool-row').length], [null, 0]);
  });

  test('a turn’s row goes to its message and closes the panel', async (t) => {
    const { sessionId } = conversation({ items: [ask('u1', 'First', 'p1'), end('d1', 9_000), ask('u2', 'Unsent')] });
    const { all, press, tab } = await open(t, 'time', { sessionId });
    const [unsent, first] = all('.agent-pool-row');
    assert.deepEqual(
      [unsent.disabled, first.disabled],
      [true, false],
      'a message not stored yet has no place to go to'
    );
    await press(first);
    assert.deepEqual([tab(), waitingTranscriptJump(sessionId)], ['', 'p1']);
  });
});
