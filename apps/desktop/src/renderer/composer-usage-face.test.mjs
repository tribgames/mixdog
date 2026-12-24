// The composer's usage element is the Usage page's row in one line: the same limits, names, shares, tones and reset
// times, in every face; the context beside it.
import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act, useRef } from 'react';
import {
  ContextFaceView,
  UsageAmountPart,
  UsageFaceView,
  UsageGraphPart,
  UsageNamePart,
} from './composer-usage-face.tsx';
import { SidebarUsage } from './SidebarUsage.tsx';
import { SurfaceActiveContext } from './surface-activity.ts';
import { installTestDom } from './test-support/test-dom.mjs';
import { publishUsageDashboard } from './usage-dashboard-store.ts';
import { useProviderUsage, useProviderUsages } from './use-provider-usage.ts';
import { useUsageRailPin } from './use-usage-rail-pin.ts';

const h = React.createElement;
/** A Wednesday morning, local time. */
const NOW = new Date(2026, 0, 14, 9, 10).getTime();
const MINUTE = 60_000;
const HOUR = 60 * MINUTE;
const DAY = 24 * HOUR;

const FACE = {
  limits: 'all',
  logo: true,
  name: 'letters',
  graph: 'bar',
  amount: 'used',
  reset: 'words',
  order: ['logo', 'name', 'graph', 'amount', 'reset'],
};
const OPUS = { provider: 'anthropic-oauth', model: 'claude-opus-5' };

const oauthRow = (id, windows, extra = {}) => ({ id, group: 'oauth', authenticated: true, windows, ...extra });
const claudeRow = oauthRow('anthropic-oauth', [
  { label: '5H', usedPct: 12, resetAt: NOW + 4 * HOUR + 3 * MINUTE },
  { label: '7D', usedPct: 72, resetAt: NOW + 2 * DAY + 11.5 * HOUR },
  { label: '7D Fable', usedPct: 95, resetAt: NOW + 2 * DAY + 11.5 * HOUR, models: ['fable'] },
  { label: 'EXTRA', usedPct: 100, models: [] },
]);
const cursorRow = oauthRow('cursor-oauth', [
  { label: 'Basic', usedPct: 0, resetAt: NOW + 21 * DAY, models: ['auto', 'composer'] },
  { label: 'API', usedPct: 99, resetAt: NOW + 21 * DAY, except: ['auto', 'composer'] },
]);

const texts = (root, selector) => [...root.querySelectorAll(selector)].map((node) => node.textContent);
const partsOf = (root, part) => texts(root, `.usage-face [data-part="${part}"]`);

/** A DOM whose timers and clock stand still until `tick`; `waits` holds the timers now armed. */
function installDom(t) {
  t.mock.timers.enable({ apis: ['setTimeout', 'Date'], now: NOW });
  const dom = installTestDom(t, { expose: ['HTMLElement', 'Node', 'Element', 'localStorage'], rootId: 'root' });
  const waits = new Set();
  const { setTimeout, clearTimeout } = globalThis;
  dom.window.setTimeout = (run, ms) => {
    const id = setTimeout(() => {
      waits.delete(id);
      run();
    }, ms);
    waits.add(id);
    return id;
  };
  dom.window.clearTimeout = (id) => {
    waits.delete(id);
    clearTimeout(id);
  };
  return {
    ...dom,
    waits,
    async render(element) {
      await act(async () => dom.root.render(element));
      // What the effects asked for is answered in this process: past every answer.
      await act(() => new Promise(setImmediate));
    },
    tick: (ms) => act(async () => t.mock.timers.tick(ms)),
  };
}

function Element({ subscription = null, inUse = OPUS, face = FACE }) {
  const usage = useProviderUsage(subscription, inUse);
  return usage && h(UsageFaceView, { usage, face });
}

test('the element shows the very rows of the Usage page, in its order, and follows the store', async (t) => {
  const { render } = installDom(t);
  publishUsageDashboard({ rows: [claudeRow, cursorRow] });
  const hiddenRows = ['claude:5H'];
  window.localStorage.setItem('mixdog.desktop.usage-rail-prefs.v2', JSON.stringify({ hidden: hiddenRows }));
  await render(h('div', null, h(SidebarUsage, { api: {}, hiddenRows }), h(Element)));
  const page = document.querySelector('[data-usage-provider="claude"]');
  const same = () => {
    assert.deepEqual(partsOf(document, 'name'), texts(page, '.sidebar-usage-meter > small'));
    assert.deepEqual(partsOf(document, 'amount'), texts(page, '.sidebar-usage-meter > b'));
    assert.deepEqual(
      partsOf(document, 'reset').map((time) => `Resets in ${time}`),
      texts(page, '.sidebar-usage-meter > em').filter(Boolean)
    );
    const tones = (selector) =>
      [...document.querySelectorAll(selector)].map((node) => /tone-\w+/.exec(node.className)?.[0] ?? '');
    assert.deepEqual(
      tones('.usage-face [data-part="amount"]'),
      tones('[data-usage-provider="claude"] .sidebar-usage-meter')
    );
  };
  same();
  assert.deepEqual(partsOf(document, 'name'), ['7D', '7D FABLE', 'EXTRA']);
  assert.deepEqual(partsOf(document, 'amount'), ['72%', '95%', '100%']);
  assert.deepEqual(partsOf(document, 'reset'), ['2d 12h', '2d 12h'], 'a limit without a reset time leaves it out');
  assert.equal(document.querySelectorAll('.usage-face [data-part="logo"]').length, 1, 'the logo stands once');
  assert.equal(document.querySelectorAll('.usage-face-divider').length, 2);

  await act(async () => {
    publishUsageDashboard({ rows: [oauthRow('anthropic-oauth', [{ label: '7D', usedPct: 3 }])] });
  });
  same();
  assert.deepEqual(partsOf(document, 'amount'), ['3%']);
});

test('hiding a limit on the Usage page takes it off the element at once, and brings it back', async (t) => {
  const { render } = installDom(t);
  publishUsageDashboard({ rows: [claudeRow] });
  let rail;
  function Rail() {
    const refs = { rail: useRef(null), nav: useRef(null), settings: useRef(null) };
    rail = useUsageRailPin({ dashboard: {}, status: 'ready', loading: false, refreshedAt: 1 }, refs, false);
    return null;
  }
  await render(h('div', null, h(Rail), h(Element)));
  assert.deepEqual(partsOf(document, 'name'), ['5H', '7D', '7D FABLE', 'EXTRA']);
  await act(async () => rail.toggleUsageRow('claude:7D FABLE'));
  assert.deepEqual(partsOf(document, 'name'), ['5H', '7D', 'EXTRA']);
  await act(async () => rail.toggleUsageRow('claude:7D FABLE'));
  assert.deepEqual(partsOf(document, 'name'), ['5H', '7D', '7D FABLE', 'EXTRA']);
});

test('the one used the most is a limit the model in use counts against', async (t) => {
  const { render } = installDom(t);
  publishUsageDashboard({
    rows: [
      claudeRow,
      cursorRow,
      oauthRow('antigravity-oauth', [{ label: '7D', group: 'Gemini', usedPct: 88, models: ['gemini'] }]),
      { id: 'acp-antigravity', windows: [{ label: '7D', usedPct: 88 }], sameQuotaAs: 'antigravity-oauth' },
    ],
  });
  let usages;
  function Usages({ inUse }) {
    usages = useProviderUsages(inUse);
    return null;
  }
  const cases = [
    [{ inUse: OPUS }, ['7D'], 'a full meter of another model does not win'],
    [{ inUse: { provider: 'anthropic-oauth', model: 'claude-fable-5' } }, ['7D FABLE'], 'its own does'],
    [{ inUse: { provider: 'cursor-oauth', model: 'composer-2' } }, ['BASIC'], 'only the lane its model uses'],
    [{ inUse: { provider: 'cursor-oauth', model: 'gpt-5' } }, ['API'], 'every model but the named ones'],
    [{ subscription: 'claude', inUse: { provider: 'cursor-oauth', model: 'gpt-5' } }, ['7D'], 'another provider'],
    [{ subscription: 'cursor' }, ['API'], 'no limit over every model: among all of them'],
    [{ inUse: { provider: 'acp-antigravity', model: 'gemini-3' } }, ['7D GEMINI'], 'the row that lists its quota'],
    [{ inUse: { provider: 'openrouter', model: 'gpt-5' } }, [], 'a provider without limits shows nothing'],
  ];
  for (const [props, names, why] of cases) {
    await render(h(Element, { ...props, face: { ...FACE, limits: 'most' } }));
    assert.deepEqual(partsOf(document, 'name'), names, why);
  }
  await render(h(Usages, { inUse: OPUS }));
  assert.deepEqual(
    usages.map((usage) => usage.subscription),
    ['claude', 'cursor', 'antigravity'],
    'one per provider that reports limits, in the order of the page'
  );
  assert.deepEqual(
    usages[0].limits.map((limit) => limit.counts),
    [true, true, false, false]
  );
});

test('picked limits stand in the provider’s order; when all of them are gone, the most used one', async (t) => {
  const { render } = installDom(t);
  publishUsageDashboard({ rows: [claudeRow] });
  const pick = (limits) => render(h(Element, { face: { ...FACE, limits } }));
  await pick(['claude:7D FABLE', 'claude:5H']);
  assert.deepEqual(partsOf(document, 'name'), ['5H', '7D FABLE']);
  assert.equal(document.querySelectorAll('.usage-face-limit[data-most]').length, 1);
  await pick(['claude:5H', 'claude:gone']);
  assert.deepEqual(partsOf(document, 'name'), ['5H']);
  await pick(['claude:gone']);
  assert.deepEqual(partsOf(document, 'name'), ['7D']);
});

test('a shown reset time counts down by itself and gives way once it has passed', async (t) => {
  const { render, tick } = installDom(t);
  publishUsageDashboard({
    rows: [
      oauthRow('anthropic-oauth', [
        { label: '5H', usedPct: 40, resetAt: NOW + 63 * MINUTE },
        { label: '7D', usedPct: 10, resetAt: NOW + 25 * HOUR },
      ]),
    ],
  });
  await render(h(Element));
  assert.deepEqual(partsOf(document, 'reset'), ['1h 03m', '1d 01h']);
  await tick(MINUTE);
  assert.deepEqual(partsOf(document, 'reset'), ['1h 02m', '1d 01h']);
  await tick(59 * MINUTE);
  assert.deepEqual(partsOf(document, 'reset'), ['3m', '1d']);
  await tick(MINUTE);
  assert.deepEqual(partsOf(document, 'reset'), ['2m', '23h 59m']);
  await tick(2 * MINUTE + 100);
  assert.deepEqual(partsOf(document, 'reset'), ['—', '23h 57m']);
  assert.deepEqual(partsOf(document, 'amount'), ['0%', '10%'], 'the passed limit reads as the page reads it');
});

test('every form of the reset time', async (t) => {
  const { render, tick } = installDom(t);
  const resets = [4 * HOUR + 3 * MINUTE, 3 * DAY + 4 * HOUR, 21 * DAY];
  publishUsageDashboard({
    rows: [
      oauthRow(
        'anthropic-oauth',
        resets.map((left, index) => ({ label: `${index + 1}H`, usedPct: 1, resetAt: NOW + left }))
      ),
    ],
  });
  const shown = async (reset) => {
    await render(h(Element, { face: { ...FACE, reset } }));
    return partsOf(document, 'reset');
  };
  assert.deepEqual(await shown('words'), ['4h 03m', '3d 04h', '21d']);
  assert.deepEqual(await shown('letters'), ['4H 03M', '3D 04H', '21D']);
  assert.equal(document.querySelectorAll('[data-part="reset"] svg').length, 0);
  assert.deepEqual(await shown('mark'), ['4h 03m', '3d 04h', '21d']);
  assert.equal(document.querySelectorAll('[data-part="reset"] svg').length, 3);
  assert.deepEqual(await shown('mark-letters'), ['4H 03M', '3D 04H', '21D']);
  assert.deepEqual(await shown('clock'), ['13:13', 'Sat 13:10', 'Feb 4']);
  await tick(DAY * 2 - 9 * HOUR);
  assert.deepEqual(partsOf(document, 'reset').slice(1), ['Sat 13:10', 'Feb 4']);
  await tick(DAY);
  assert.deepEqual(partsOf(document, 'reset').slice(1), ['13:10', 'Feb 4'], 'on its own day, the time alone');
});

test('each way a part can show', async (t) => {
  const { render } = installDom(t);
  const text = async (element) => {
    await render(element);
    return document.querySelector('.usage-part').textContent;
  };
  for (const [name, words] of [
    ['7D', 'weekly'],
    ['W', 'weekly'],
    ['M', 'monthly'],
    ['7D FABLE', 'weekly FABLE'],
    ['5H GEMINI', '5-hour GEMINI'],
    ['7D CLAUDE/GPT', 'weekly CLAUDE/GPT'],
    ['BASIC', 'BASIC'],
  ]) {
    assert.equal(await text(h(UsageNamePart, { name, form: 'letters' })), name);
    assert.equal(await text(h(UsageNamePart, { name, form: 'words' })), words);
  }
  for (const [percent, used, left] of [
    [40.4, '40%', '60% left'],
    [0.3, '0.3%', '99.7% left'],
    [100, '100%', '0% left'],
    [null, '—', '—'],
  ]) {
    assert.equal(await text(h(UsageAmountPart, { percent, form: 'used' })), used);
    assert.equal(await text(h(UsageAmountPart, { percent, form: 'left' })), left);
  }
  const lit = async (graph, percent) => {
    await render(h(UsageGraphPart, { graph, percent }));
    return document.querySelectorAll('[data-lit]').length;
  };
  for (const [percent, blocks, five] of [
    [0, 0, 0],
    [0.3, 1, 1],
    [40, 4, 2],
    [99, 7, 4],
    [100, 8, 5],
  ]) {
    assert.equal(await lit('blocks', percent), blocks, `blocks at ${percent}%`);
    assert.equal(await lit('dots', percent), five, `dots at ${percent}%`);
    assert.equal(await lit('steps', percent), five, `steps at ${percent}%`);
  }
  for (const graph of ['bar', 'thick', 'blocks', 'dots', 'steps', 'column', 'ring', 'pie', 'half']) {
    await render(h(UsageGraphPart, { graph, percent: 92 }));
    const figure = document.querySelector('.usage-part');
    assert.equal(figure.getAttribute('role'), 'img');
    assert.equal(figure.getAttribute('aria-label'), '92% used', graph);
    assert.match(figure.className, /tone-danger/);
  }
});

test('a face draws its parts in its own order and reads whole to a screen reader', async (t) => {
  const { render } = installDom(t);
  publishUsageDashboard({ rows: [oauthRow('anthropic-oauth', [claudeRow.windows[1]])] });
  const parts = () => [...document.querySelectorAll('[data-part]')].map((node) => node.dataset.part);
  const spoken = () => texts(document, '.sr-only').join(' ');
  await render(h(Element, { face: { ...FACE, order: ['amount', 'reset', 'graph', 'name', 'logo'] } }));
  assert.deepEqual(parts(), ['amount', 'reset', 'graph', 'name', 'logo']);
  assert.equal(spoken(), 'Claude weekly 72% used (resets in 2d 12h)');
  await render(h(Element, { face: { ...FACE, logo: false, name: null, amount: null, reset: null } }));
  assert.deepEqual(parts(), ['graph']);
  assert.equal(spoken(), 'Claude weekly 72% used');
  assert.equal(document.querySelector('.usage-face-parts').getAttribute('aria-hidden'), 'true');

  const context = { percent: 42, used: 84_000, limit: 200_000 };
  const contextFace = { graph: 'ring', amount: null, tokens: null, order: ['graph', 'amount', 'tokens'] };
  await render(h(ContextFaceView, { ...context, face: contextFace }));
  assert.deepEqual(parts(), ['graph']);
  assert.equal(spoken(), 'Context 42% used · 84K / 200K');
  const all = { ...contextFace, amount: 'left', tokens: 'of', order: ['tokens', 'graph', 'amount'] };
  await render(h(ContextFaceView, { ...context, face: all }));
  assert.deepEqual(parts(), ['tokens', 'graph', 'amount']);
  assert.deepEqual([partsOf(document, 'tokens'), partsOf(document, 'amount')], [['84K / 200K'], ['58% left']]);
  await render(h(ContextFaceView, { ...context, face: { ...all, tokens: 'used' } }));
  assert.deepEqual(partsOf(document, 'tokens'), ['84K']);
  await render(h(ContextFaceView, { percent: null, used: null, limit: 0, face: all }));
  assert.deepEqual(parts(), [], 'nothing to tell yet: nothing drawn');
});

test('a clock time says to a screen reader the moment it shows, however long it stands', async (t) => {
  const { render, tick } = installDom(t);
  publishUsageDashboard({
    rows: [
      oauthRow('anthropic-oauth', [
        { label: '5H', usedPct: 40, resetAt: NOW + 3 * HOUR },
        { label: '7D', usedPct: 10, resetAt: NOW + 3 * DAY },
      ]),
    ],
  });
  await render(h(Element, { face: { ...FACE, reset: 'clock' } }));
  const spoken = () => texts(document, '.usage-face-limit > .sr-only');
  assert.deepEqual(spoken(), ['5-hour 40% used (resets 12:10)', 'weekly 10% used (resets Sat 09:10)']);
  await tick(2 * HOUR);
  assert.deepEqual(partsOf(document, 'reset'), ['12:10', 'Sat 09:10']);
  assert.deepEqual(spoken(), ['5-hour 40% used (resets 12:10)', 'weekly 10% used (resets Sat 09:10)']);
  await tick(HOUR + 100);
  assert.deepEqual(spoken(), ['5-hour 0% used', 'weekly 10% used (resets Sat 09:10)']);
});

test('on a kept but hidden tab the element follows nothing, and shown again it is current at once', async (t) => {
  const { render, waits, window } = installDom(t);
  const sessions = new Set();
  const asked = [];
  window.mixdogDesktop = {
    async invokeCapability({ capability, args }) {
      asked.push(capability);
      if (capability !== 'getProviderAccounts') return { value: null };
      return { value: { selectedId: 'a', accounts: [account('a', []), account('h', pinnedWindows(args[0]))] } };
    },
    subscribeState: () => () => {},
    subscribeSessionState(listener) {
      sessions.add(listener);
      return () => sessions.delete(listener);
    },
  };
  const pinnedWindows = () => [{ label: '7D', usedPct: 61, resetAt: NOW + 5 * HOUR }];
  for (const [inUse, before, after] of [
    [OPUS, '12%', '34%'],
    [{ ...OPUS, account: 'h' }, '61%', '61%'],
  ]) {
    publishUsageDashboard({ rows: [oauthRow('anthropic-oauth', [{ label: '5H', usedPct: 12, resetAt: NOW + HOUR }])] });
    const drawn = [];
    const Probe = () => {
      const usage = useProviderUsage(null, inUse);
      drawn.push(usage?.limits.map((limit) => limit.share).join() ?? 'nothing');
      return usage && h(UsageFaceView, { usage, face: FACE });
    };
    const show = (shown) => render(h(SurfaceActiveContext.Provider, { value: shown }, h(Probe)));
    await show(true);
    assert.equal(partsOf(document, 'amount').join(), before);
    assert.equal(sessions.size, 1, 'on screen it keeps the store live');
    assert.ok(waits.size > 0, 'and a timer waits for the reset');

    await show(false);
    assert.equal(partsOf(document, 'amount').join(), before, 'hidden, what it shows stays');
    assert.equal(sessions.size, 0, 'the store is let go');
    assert.equal(waits.size, 0, 'no timer waits');
    drawn.length = 0;
    asked.length = 0;
    await act(async () => {
      publishUsageDashboard({
        rows: [oauthRow('anthropic-oauth', [{ label: '5H', usedPct: 34, resetAt: NOW + HOUR }])],
      });
      window.localStorage.setItem('mixdog.desktop.usage-rail-prefs.v2', JSON.stringify({ hidden: [] }));
      window.dispatchEvent(new window.Event('mixdog:usage-rail-prefs-changed'));
    });
    assert.deepEqual([drawn, asked], [[], []], 'nothing is drawn or asked for');

    await show(true);
    assert.deepEqual([...new Set(drawn)], [after], 'current in its first render, and never empty');
    assert.equal(sessions.size, 1);
    await render(null);
  }
});

test('either preset of the Antigravity agent shows the agent’s limits', async (t) => {
  const { render } = installDom(t);
  const windows = [
    { label: '7D', group: 'Gemini', usedPct: 88, models: ['gemini'] },
    { label: '7D Claude/GPT', usedPct: 20, models: ['claude', 'gpt'] },
  ];
  const most = { ...FACE, limits: 'most' };
  for (const id of ['acp-antigravity-cli', 'acp-antigravity']) {
    await act(async () => void publishUsageDashboard({ rows: [{ id, windows }] }));
    for (const provider of ['acp-antigravity-cli', 'acp-antigravity']) {
      const inUse = { provider, model: 'claude-opus-4-6' };
      for (const subscription of [null, 'antigravity-acp']) {
        await render(h(Element, { subscription, inUse, face: most }));
        assert.deepEqual(partsOf(document, 'name'), ['7D CLAUDE/GPT'], `${provider} on the row ${id}, ${subscription}`);
      }
    }
  }
  const shared = { id: 'acp-antigravity-cli', windows, sameQuotaAs: 'antigravity-oauth' };
  await act(async () => void publishUsageDashboard({ rows: [shared, oauthRow('antigravity-oauth', windows)] }));
  await render(h(Element, { inUse: { provider: 'acp-antigravity-cli', model: 'gemini-3' }, face: most }));
  assert.deepEqual(partsOf(document, 'name'), ['7D GEMINI'], 'where another row lists its quota, that row');
});

const account = (id, windows) => ({ id, label: id, usage: { windows } });

test('a route pinned to an account shows that account’s limits, other providers their selected one', async (t) => {
  const { render, window } = installDom(t);
  const asked = [];
  let answer;
  window.mixdogDesktop = {
    async invokeCapability({ capability, args }) {
      if (capability !== 'getProviderAccounts') return { value: null };
      asked.push(args[0]);
      if (args[0] === 'cursor-oauth') await new Promise((resolve) => (answer = resolve));
      const rosters = {
        'anthropic-oauth': [
          account('work', []),
          account('home', [
            { label: '7D', usedPct: 31, resetAt: NOW + DAY },
            { label: '7D Opus', usedPct: 55, models: ['opus'] },
            { label: '7D Fable', usedPct: 95, models: ['fable'] },
          ]),
          account('unread', []),
        ],
        'cursor-oauth': [account('work', []), account('home', [{ label: 'API', usedPct: 7 }])],
        'acp-antigravity': [account('work', []), account('home', [{ label: '7D', usedPct: 44 }])],
      };
      return { value: { selectedId: 'work', accounts: rosters[args[0]] } };
    },
  };
  publishUsageDashboard({
    rows: [
      claudeRow,
      cursorRow,
      { id: 'acp-antigravity', windows: [{ label: '7D', usedPct: 88 }], sameQuotaAs: 'antigravity-oauth' },
      oauthRow('antigravity-oauth', [{ label: '7D', usedPct: 88 }]),
    ],
  });
  const shares = async (props) => {
    await render(h(Element, props));
    return partsOf(document, 'amount');
  };
  const pinned = (id, route = OPUS) => ({ ...route, account: id });

  assert.deepEqual(await shares({ subscription: 'cursor', inUse: pinned('home') }), ['0%', '99%']);
  assert.deepEqual(asked, [], 'another provider’s element asks for no roster');
  assert.deepEqual(await shares({ inUse: pinned('home') }), ['31%', '55%', '95%']);
  assert.deepEqual(asked, ['anthropic-oauth']);
  assert.deepEqual(await shares({ subscription: 'claude', inUse: pinned('home') }), ['31%', '55%', '95%']);
  const most = { ...FACE, limits: 'most' };
  assert.deepEqual(await shares({ inUse: pinned('home'), face: most }), ['55%'], 'by the model in use');
  assert.deepEqual(await shares({ inUse: pinned('work') }), ['12%', '72%', '95%', '100%'], 'the selected one: its row');
  assert.deepEqual(await shares({ inUse: pinned(null) }), ['12%', '72%', '95%', '100%'], 'no pin');
  assert.deepEqual(await shares({ inUse: pinned('unread') }), [], 'never another account’s limits for its own');

  const cursor = { provider: 'cursor-oauth', model: 'gpt-5' };
  assert.deepEqual(await shares({ inUse: pinned('home', cursor) }), [], 'nor while the roster is on its way');
  await act(() => {
    answer();
    return new Promise(setImmediate);
  });
  assert.deepEqual(partsOf(document, 'amount'), ['7%']);

  const agent = { provider: 'acp-antigravity', model: 'gemini-3' };
  assert.deepEqual(await shares({ inUse: agent }), ['88%']);
  assert.deepEqual(
    await shares({ inUse: pinned('home', agent) }),
    ['44%'],
    'its own account, not the one listed for it'
  );
  assert.deepEqual(await shares({ subscription: 'antigravity', inUse: pinned('home', agent) }), ['88%']);
});
