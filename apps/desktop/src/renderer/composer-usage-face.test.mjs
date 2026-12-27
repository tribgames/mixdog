// The composer's usage element is the Usage page's row in one line: the same limits, names, shares, tones and reset
// times, in every face; the context beside it.
import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import { UsageFaceView } from './composer-usage-face.tsx';
import { installTestDom } from './test-support/test-dom.mjs';
import { publishUsageDashboard } from './usage-dashboard-store.ts';
import { useProviderUsage } from './use-provider-usage.ts';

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
