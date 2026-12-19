import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import {
  PROVIDER_ACCOUNTS_CHANGED,
  ProviderAccountsList,
  SidebarUsage,
  _runIdleReclaimForTest,
  harness,
  publishUsageDashboard,
  readFileSync,
  useUsageAccountPools,
} from './provider-accounts-fixtures.mjs';

test('an account reserves its remembered usage rows and repaints its last meters while the read is pending', async (t) => {
  const render = harness(t);
  const windows = [
    { label: '5H', usedPct: 10 },
    { label: '7D', usedPct: 20 },
    { label: '7D Opus', usedPct: 30 },
  ];
  let withUsage = true;
  const api = {
    async invokeCapability() {
      return {
        value: {
          selectedId: 'a',
          auto: true,
          accounts: [{ id: 'reserve-a', label: 'a', authenticated: true, usage: withUsage ? { windows } : null }],
        },
      };
    },
  };
  await render(React.createElement(ProviderAccountsList, { api, provider: 'reserve-oauth' }));
  assert.equal(document.querySelectorAll('.provider-account-usage > span').length, 3);
  withUsage = false;
  await render(null);
  await render(React.createElement(ProviderAccountsList, { api, provider: 'reserve-oauth' }));
  const usage = document.querySelector('.provider-account-usage');
  assert.equal(usage.style.getPropertyValue('--usage-rows'), '3');
  assert.equal(usage.querySelectorAll(':scope > span').length, 3);
});

test('a shown roster keeps every account meter past the cap; a roster no longer shown is bounded', async (t) => {
  const render = harness(t);
  let withUsage = true;
  const ids = Array.from({ length: 33 }, (_, index) => `bounded-${index}`);
  const pools = {
    'bounded-oauth': () => ids,
    'other-oauth': () => ['other'],
  };
  const api = {
    async invokeCapability({ capability, args }) {
      if (capability === 'getUsageDashboard') return { value: { rows: [] } };
      const accounts = pools[args[0]]();
      return {
        value: {
          selectedId: accounts[0],
          auto: true,
          accounts: accounts.map((id) => ({
            id,
            label: id,
            authenticated: true,
            usage: withUsage ? { windows: [{ label: '7D', usedPct: 10 }] } : null,
          })),
        },
      };
    },
  };
  const list = (provider) => React.createElement(ProviderAccountsList, { key: provider, api, provider });
  const meters = (id) => document.querySelector(`[data-account-id="${id}"] .provider-account-usage b`);
  await render(list('bounded-oauth'));
  await render(React.createElement(React.Fragment, null, list('bounded-oauth'), list('other-oauth')));
  withUsage = false;
  await act(async () => window.dispatchEvent(new window.Event(PROVIDER_ACCOUNTS_CHANGED)));
  assert.ok(
    ids.every((id) => meters(id)?.textContent === '10%'),
    'every shown account repaints its last meters while its read is pending'
  );
  await render(null);
  withUsage = true;
  await render(list('other-oauth'));
  withUsage = false;
  await render(null);
  await render(list('bounded-oauth'));
  assert.equal(meters(ids[0]), null, 'the account remembered longest ago is forgotten');
  assert.equal(meters(ids.at(-1)).textContent, '10%');
});

test('an idle window forgets remembered meters only while no roster is shown', async (t) => {
  const render = harness(t);
  let withUsage = true;
  const api = {
    async invokeCapability({ capability }) {
      if (capability === 'getUsageDashboard') return { value: { rows: [] } };
      return {
        value: {
          selectedId: 'idle-a',
          auto: true,
          accounts: [
            {
              id: 'idle-a',
              label: 'a',
              authenticated: true,
              usage: withUsage ? { windows: [{ label: '7D', usedPct: 40 }] } : null,
            },
          ],
        },
      };
    },
  };
  const list = () => React.createElement(ProviderAccountsList, { api, provider: 'idle-oauth' });
  await render(list());
  withUsage = false;
  _runIdleReclaimForTest();
  await render(null);
  await render(list());
  assert.equal(document.querySelector('.provider-account-usage b').textContent, '40%', 'kept while shown');
  await render(null);
  _runIdleReclaimForTest();
  await render(list());
  assert.equal(document.querySelector('.provider-account-usage'), null);
  assert.equal(document.querySelector('.provider-account-meta').textContent, 'Usage not checked yet');
});

test("a provider's account shows none of another provider's meters remembered under the same account id", async (t) => {
  const render = harness(t);
  const signedIn = (usage) => ({
    selectedId: 'default',
    auto: true,
    accounts: [{ id: 'default', label: 'Account 1', authenticated: true, usage }],
  });
  const pools = {
    'openai-oauth': signedIn({ windows: [{ label: '7D', usedPct: 100 }] }),
    'grok-oauth': signedIn(null),
  };
  const api = {
    async invokeCapability({ capability, args }) {
      if (capability === 'getUsageDashboard') return { value: { rows: [] } };
      return { value: structuredClone(pools[args[0]]) };
    },
  };
  const list = (provider) => React.createElement(ProviderAccountsList, { key: provider, api, provider });
  await render(list('openai-oauth'));
  await render(React.createElement(React.Fragment, null, list('openai-oauth'), list('grok-oauth')));
  const [openai, grok] = document.querySelectorAll('.provider-accounts-list');
  assert.equal(openai.querySelector('.provider-account-usage b').textContent, '100%');
  assert.equal(grok.querySelector('.provider-account-usage'), null);
  assert.equal(grok.querySelector('.provider-account-meta').textContent, 'Usage not checked yet');
});

test('a disconnected account leaves no meters for the next sign-in under its id', async (t) => {
  const render = harness(t);
  let accounts = [{ id: 'a', label: 'a', authenticated: true, usage: { windows: [{ label: '7D', usedPct: 100 }] } }];
  const api = {
    async invokeCapability({ capability }) {
      if (capability === 'getUsageDashboard') return { value: { rows: [] } };
      return { value: { selectedId: accounts[0]?.id ?? null, auto: true, accounts: structuredClone(accounts) } };
    },
  };
  const remount = async () => {
    await render(null);
    await render(React.createElement(ProviderAccountsList, { api, provider: 'departed-oauth' }));
  };
  await remount();
  assert.equal(document.querySelector('.provider-account-usage b').textContent, '100%');
  accounts = [];
  await remount();
  accounts = [{ id: 'a', label: 'a', authenticated: true, usage: null }];
  await remount();
  assert.equal(document.querySelector('.provider-account-usage'), null);
  assert.equal(document.querySelector('.provider-account-meta').textContent, 'Usage not checked yet');
});

for (const listOnly of [true, false]) {
  test(`usage updates synchronize automatic account selection in ${listOnly ? 'popup' : 'settings'}`, async (t) => {
    const render = harness(t);
    let selectedId = 'a';
    const api = {
      async invokeCapability({ capability }) {
        assert.equal(capability, 'getProviderAccounts');
        return {
          value: {
            selectedId,
            auto: true,
            accounts: ['a', 'b'].map((id) => ({ id, label: id, authenticated: true })),
          },
        };
      },
    };
    await render(React.createElement(ProviderAccountsList, { api, provider: 'anthropic-oauth', listOnly }));
    assert.equal(document.querySelector('.provider-accounts-list .is-selected').dataset.accountId, 'a');
    selectedId = 'b';
    await act(async () => {
      publishUsageDashboard({
        rows: [{ id: 'anthropic-oauth', authenticated: true, windows: [{ label: '7D Fable', usedPct: 8 }] }],
      });
    });
    assert.equal(document.querySelector('.provider-accounts-list .is-selected').dataset.accountId, 'b');
  });
}

test('account rows show every usage window, the limit holding them and the switching policy', async (t) => {
  const render = harness(t);
  const now = Date.now();
  const at = (hours, minutes = 0) => now + hours * 3_600_000 + minutes * 60_000 - 1_000;
  const pool = {
    selectedId: 'codex',
    auto: true,
    accounts: [
      {
        id: 'codex',
        label: 'Work',
        authenticated: true,
        usage: { checkedAt: now - 120_000, windows: [{ label: '7D', usedPct: 61, resetAt: at(74) }] },
      },
      {
        id: 'claude',
        label: 'Personal',
        authenticated: true,
        limit: { scope: 'model', families: ['Fable'] },
        usage: {
          checkedAt: now,
          windows: [
            { label: '5H', usedPct: 92, resetAt: at(1, 12) },
            { label: '7D', usedPct: 75, resetAt: at(50) },
            { label: '7D Fable', usedPct: 100, resetAt: at(50) },
          ],
        },
      },
      { id: 'fresh', label: 'Spare', authenticated: true },
      { id: 'expired', label: 'Old', authenticated: true, reauthRequired: true },
      {
        id: 'spent',
        label: 'Spent',
        authenticated: true,
        limit: { scope: 'account' },
        usage: { checkedAt: now, windows: [{ label: '5H', usedPct: 100, resetAt: at(2) }] },
      },
    ],
  };
  const api = {
    async invokeCapability({ capability }) {
      if (capability === 'getUsageDashboard') return { value: { rows: [] } };
      return { value: structuredClone(pool) };
    },
  };
  await render(React.createElement(ProviderAccountsList, { api, provider: 'anthropic-oauth', title: 'Anthropic' }));
  const row = (id) => document.querySelector(`[data-account-id="${id}"]`);
  const meters = (id) =>
    [...row(id).querySelectorAll('.provider-account-usage > span')].map((line) => [
      line.className,
      line.querySelector('small').textContent,
      line.querySelector('em').textContent,
      line.querySelector('b').textContent,
    ]);
  assert.deepEqual(meters('codex'), [['', '7D', 'Resets in 3d 02h', '61%']]);
  assert.deepEqual(meters('claude'), [
    ['tone-danger', '5H', 'Resets in 1h 12m', '92%'],
    ['tone-warning', '7D', 'Resets in 2d 02h', '75%'],
    ['tone-danger', '7D FABLE', 'Resets in 2d 02h', '100%'],
  ]);
  assert.equal(row('claude').querySelector('.provider-account-usage i > i').style.width, '92%');
  assert.deepEqual(meters('fresh'), []);
  // The empty note is secondary text under the account name, not a usage block.
  assert.equal(row('fresh').querySelector('.provider-account-usage'), null);
  assert.equal(row('fresh').querySelector('.provider-account-meta').textContent, 'Usage not checked yet');
  assert.equal(row('expired').querySelector('.provider-account-meta').textContent, 'Shown after signing in again');
  assert.equal(row('expired').classList.contains('is-dim'), true);
  assert.equal(row('codex').classList.contains('is-dim'), false);
  const pills = (id) => [...row(id).querySelectorAll('.settings-status')].map((pill) => pill.textContent);
  assert.deepEqual(pills('codex'), ['In use']);
  assert.deepEqual(pills('claude'), ['Fable limit']);
  assert.deepEqual(pills('spent'), ['Limit reached']);
  assert.deepEqual(pills('expired'), ['Reauth required']);
  assert.ok(row('spent').querySelector('.provider-account-use'), 'a spent account can still be picked');
  // The usage block sits between the identity and the actions.
  assert.deepEqual(
    [...row('codex').querySelector('.provider-account-row').children].map((cell) => cell.className),
    ['provider-account-identity', 'provider-account-usage', 'settings-resource-actions']
  );
});

test('the switching policy menu shows the current policy, survives a programmatic scroll, persists a choice and refreshes usage', async (t) => {
  const render = harness(t);
  let pool = {
    selectedId: 'a',
    auto: true,
    accounts: ['a', 'b'].map((id) => ({ id, label: id, authenticated: true })),
  };
  const writes = [];
  const api = {
    async invokeCapability({ capability, args }) {
      if (capability === 'getUsageDashboard') return { value: { rows: [] } };
      if (capability === 'updateProviderAccounts') {
        writes.push(args[1]);
        if (args[1].policy) pool = { ...pool, policy: args[1].policy, auto: args[1].policy !== 'manual' };
      }
      return { value: structuredClone(pool) };
    },
  };
  await render(React.createElement(ProviderAccountsList, { api, provider: 'anthropic-oauth', title: 'Anthropic' }));
  const policy = () => document.querySelector('.provider-accounts-policy');
  assert.equal(policy().textContent, 'SwitchSwitch at limit');
  assert.equal(document.querySelector('[role="menu"]'), null);
  await act(async () => policy().click());
  const menu = document.querySelector('[role="menu"]');
  assert.deepEqual(
    [...menu.querySelectorAll('[role="menuitemradio"]')].map((item) => [
      item.dataset.accountPolicy,
      item.getAttribute('aria-checked'),
    ]),
    [
      ['manual', 'false'],
      ['limit', 'true'],
      ['headroom', 'false'],
    ]
  );
  assert.equal(menu.querySelector('[role="menuitem"]'), null, 'the menu chooses a policy and nothing else');
  // A streaming turn pins the transcript on every token: a programmatic scroll
  // elsewhere must not close the open menu.
  await act(async () => document.body.dispatchEvent(new window.Event('scroll')));
  assert.ok(document.querySelector('[role="menu"]'), 'a programmatic scroll closed the policy menu');
  await act(async () => menu.querySelector('[data-account-policy="headroom"]').click());
  assert.deepEqual(writes.at(-1), { policy: 'headroom' });
  assert.equal(document.querySelector('[role="menu"]'), null);
  assert.equal(policy().textContent, 'SwitchMost headroom first');

  await act(async () => document.querySelector('.provider-accounts-refresh').click());
  assert.deepEqual(writes.at(-1), { refreshUsage: true });
  assert.equal(writes.length, 2);
  assert.equal(document.querySelector('[role="alert"]'), null);
});

test('refreshing usage re-measures through the dashboard; a single account keeps a standalone refresh', async (t) => {
  const render = harness(t);
  const dashboardArgs = [];
  const pool = { selectedId: 'a', auto: true, accounts: [{ id: 'a', label: 'a', authenticated: true }] };
  const api = {
    async invokeCapability({ capability, args }) {
      if (capability === 'getUsageDashboard') {
        dashboardArgs.push(args[0]);
        return { value: { rows: [] } };
      }
      return { value: structuredClone(pool) };
    },
  };
  await render(React.createElement(ProviderAccountsList, { api, provider: 'openai-oauth', title: 'OpenAI' }));
  const button = document.querySelector('.provider-accounts-refresh');
  assert.ok(button, 'one account has a refresh action');
  dashboardArgs.length = 0;
  await act(async () => button.click());
  assert.deepEqual(dashboardArgs, [{ refresh: true, refreshSetup: false, refreshProviders: ['openai-oauth'] }]);
});

test('refreshing usage also refreshes the rosters the sidebar and rail show under Expand all accounts', async (t) => {
  const render = harness(t);
  let measured = false;
  const pool = () => ({
    selectedId: 'a',
    auto: true,
    accounts: [
      { id: 'a', label: 'a', authenticated: true },
      { id: 'b', label: 'b', authenticated: true, usage: { windows: [{ label: '7D', usedPct: measured ? 70 : 10 }] } },
    ],
  });
  const api = {
    async invokeCapability({ capability, args }) {
      if (capability === 'getUsageDashboard') return { value: { rows: [] } };
      if (capability === 'updateProviderAccounts' && args[1].refreshUsage) measured = true;
      return { value: pool() };
    },
  };
  function Sidebar() {
    const accounts = useUsageAccountPools(api, ['openai-oauth'], true).get('openai-oauth')?.accounts ?? [];
    return React.createElement('output', { 'data-sidebar': '' }, accounts[1]?.windows[0]?.usedPct ?? '');
  }
  await render(
    React.createElement(
      React.Fragment,
      null,
      React.createElement(Sidebar),
      React.createElement(ProviderAccountsList, { api, provider: 'openai-oauth', title: 'OpenAI' })
    )
  );
  await act(async () => new Promise((resolve) => setTimeout(resolve, 20)));
  assert.equal(document.querySelector('[data-sidebar]').textContent, '10');
  await act(async () => document.querySelector('.provider-accounts-refresh').click());
  await act(async () => new Promise((resolve) => setTimeout(resolve, 20)));
  assert.equal(document.querySelector('[data-sidebar]').textContent, '70');
});

test('a roster saved before switching policies shows auto off as Manual', async (t) => {
  const render = harness(t);
  const api = {
    async invokeCapability() {
      return {
        value: {
          selectedId: 'a',
          auto: false,
          accounts: ['a', 'b'].map((id) => ({ id, label: id, authenticated: true })),
        },
      };
    },
  };
  await render(React.createElement(ProviderAccountsList, { api, provider: 'openai-oauth', title: 'OpenAI' }));
  assert.equal(document.querySelector('.provider-accounts-policy').textContent, 'SwitchManual');
});

test('an account has one usage cap: every window’s handle moves together, the far right clears it, and the cap shows where reached', async (t) => {
  const render = harness(t);
  const changes = [];
  const pool = {
    selectedId: 'a',
    auto: true,
    accounts: [
      {
        id: 'a',
        label: 'Work',
        authenticated: true,
        usage: {
          windows: [
            { label: '5H', usedPct: 47 },
            { label: '7D', usedPct: 61 },
          ],
        },
      },
      {
        id: 'b',
        label: 'Personal',
        authenticated: true,
        usageCap: 80,
        capReached: true,
        limit: { scope: 'account' },
        usage: { windows: [{ label: '5H', usedPct: 82 }] },
      },
    ],
  };
  const api = {
    async invokeCapability({ capability, args }) {
      if (capability === 'getUsageDashboard') return { value: { rows: [] } };
      if (capability === 'updateProviderAccounts') {
        changes.push(args[1]);
        pool.accounts[0].usageCap = args[1].usageCap.percent;
      }
      return { value: structuredClone(pool) };
    },
  };
  await render(React.createElement(ProviderAccountsList, { api, provider: 'openai-oauth', title: 'OpenAI' }));
  const row = (id) => document.querySelector(`[data-account-id="${id}"]`);
  const handles = (id) => [...row(id).querySelectorAll('.provider-account-cap input[type="range"]')];
  assert.deepEqual(
    handles('a').map((handle) => handle.value),
    ['100', '100'],
    'no cap: every handle at the far right'
  );
  assert.equal(document.querySelector('.provider-accounts-cap-note').textContent.length > 0, true);
  // The capped account: a warning in place of the provider's limit, its window marked at the cap.
  assert.deepEqual(
    [...row('b').querySelectorAll('.settings-status')].map((pill) => pill.textContent),
    ['Usage cap reached']
  );
  assert.ok(row('b').querySelector('.provider-account-usage > span[data-at-cap]'));

  const drag = async (handle, value) => {
    await act(async () => {
      Object.getOwnPropertyDescriptor(window.HTMLInputElement.prototype, 'value').set.call(handle, String(value));
      handle.dispatchEvent(new window.Event('input', { bubbles: true }));
      handle.dispatchEvent(new window.Event('change', { bubbles: true }));
    });
  };
  await drag(handles('a')[0], 70);
  assert.deepEqual(
    handles('a').map((handle) => handle.value),
    ['70', '70'],
    'one cap per account'
  );
  assert.deepEqual(changes, [], 'nothing is saved while dragging');
  await act(async () => handles('a')[0].dispatchEvent(new window.Event('pointerup', { bubbles: true })));
  assert.deepEqual(changes, [{ usageCap: { id: 'a', percent: 70 } }]);

  await drag(handles('a')[1], 100);
  await act(async () => handles('a')[1].dispatchEvent(new window.KeyboardEvent('keyup', { bubbles: true })));
  assert.deepEqual(changes.at(-1), { usageCap: { id: 'a', percent: null } }, 'the far right is no cap');
});

test('the usage-cap handle, its hatch and its label sit at the stored cap of the meter, in RTL too', async (t) => {
  const render = harness(t);
  const style = document.createElement('style');
  style.textContent = readFileSync(new URL('./provider-accounts.css', import.meta.url), 'utf8');
  document.head.append(style);
  document.documentElement.dir = 'rtl';
  const pool = {
    selectedId: 'a',
    auto: true,
    accounts: [
      { id: 'a', label: 'Work', authenticated: true, usageCap: 50, usage: { windows: [{ label: '7D', usedPct: 20 }] } },
    ],
  };
  const api = {
    async invokeCapability({ capability }) {
      if (capability === 'getUsageDashboard') return { value: { rows: [] } };
      return { value: structuredClone(pool) };
    },
  };
  await render(React.createElement(ProviderAccountsList, { api, provider: 'openai-oauth', title: 'OpenAI' }));
  const handle = document.querySelector('.provider-account-cap input[type="range"]');
  // A native range puts its thumb at (value - min) / (max - min) of the track, which spans the meter.
  const thumbAt = () => ((Number(handle.value) - Number(handle.min)) / (Number(handle.max) - Number(handle.min))) * 100;
  assert.equal(thumbAt(), 50, 'the thumb at 50% of the meter');
  const cap = document.querySelector('.provider-account-cap');
  assert.equal(cap.style.getPropertyValue('--cap'), '50', 'the hatch and the label are placed at --cap% of the meter');
  assert.equal(window.getComputedStyle(handle).direction, 'ltr', 'the handle runs left to right like the meter in RTL');
  await act(async () => {
    Object.getOwnPropertyDescriptor(window.HTMLInputElement.prototype, 'value').set.call(handle, '0');
    handle.dispatchEvent(new window.Event('input', { bubbles: true }));
    handle.dispatchEvent(new window.Event('change', { bubbles: true }));
  });
  assert.equal(handle.value, '10', 'the least cap is 10%');
  assert.equal(thumbAt(), 10);
});

test('credit line renders only with credits, formats Codex count vs Claude USD, and the switch persists', async (t) => {
  const render = harness(t);
  const soon = Date.now() + 2 * 24 * 3_600_000;
  publishUsageDashboard({
    rows: [
      {
        id: 'openai-oauth',
        group: 'oauth',
        authenticated: true,
        windows: [{ label: '5H', usedPct: 100 }],
        credits: { unit: 'credits', balance: 62500 },
        useCredits: false,
        resetCredits: {
          availableCount: 1,
          offerRevision: 'o',
          availableCredits: [{ id: 'c1', expiresAt: soon }],
        },
      },
      {
        id: 'anthropic-oauth',
        group: 'oauth',
        authenticated: true,
        windows: [{ label: '7D', usedPct: 3 }],
      },
    ],
  });
  const calls = [];
  const api = {
    async invokeCapability({ capability, args }) {
      calls.push([capability, args]);
      return { value: {} };
    },
  };
  await render(React.createElement(SidebarUsage, { api }));
  const codex = () => document.querySelector('[data-usage-provider="codex"]');
  assert.equal(codex().querySelector('.sidebar-usage-credit .sidebar-usage-credit-value > b').textContent, '62,500');
  assert.equal(document.querySelector('[data-usage-provider="claude"] .sidebar-usage-credit'), null);
  const toggle = codex().querySelector('.sidebar-usage-credit-switch input[role="switch"]');
  assert.equal(toggle.checked, false);
  await act(async () => toggle.click());
  assert.ok(
    calls.some(([c, a]) => c === 'updateProviderAccounts' && a[0] === 'openai-oauth' && a[1].useCredits === true)
  );
  await act(async () => document.querySelector('.sidebar-usage-reset-info').click());
  const items = [...document.querySelectorAll('.sidebar-usage-reset-popover li')];
  assert.equal(items.length, 1);
  assert.match(items[0].textContent, /^Expires in /);
  assert.ok(items[0].querySelector('small.is-soon'));
  await act(async () => document.dispatchEvent(new window.KeyboardEvent('keydown', { key: 'Escape' })));
  assert.equal(document.querySelector('.sidebar-usage-reset-popover'), null);

  publishUsageDashboard({
    rows: [
      {
        id: 'anthropic-oauth',
        group: 'oauth',
        authenticated: true,
        windows: [{ label: '7D', usedPct: 3 }],
        credits: { unit: 'usd', balance: 25, monthlyLimit: 10 },
        useCredits: true,
      },
    ],
  });
  await act(async () => {});
  const line = document.querySelector('[data-usage-provider="claude"] .sidebar-usage-credit');
  assert.equal(line.querySelector('b').textContent, '$25.00');
  assert.match(line.textContent, /Monthly limit \$10/);
  assert.equal(line.querySelector('.sidebar-usage-credit-switch input[role="switch"]').checked, true);
});
