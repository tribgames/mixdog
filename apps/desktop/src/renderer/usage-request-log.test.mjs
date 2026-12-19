import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import { createRoot } from 'react-dom/client';
import { installTestDom } from './test-support/test-dom.mjs';
import { CommandSurface } from './CommandSurface.tsx';
import { t } from './i18n.ts';

globalThis.IS_REACT_ACT_ENVIRONMENT = true;

function harness(context) {
  const { dom } = installTestDom(null, {
    html: '<!doctype html><html><body><main></main></body></html>',
    jsdom: { url: 'https://mixdog.test/' },
    expose: ['HTMLElement', 'Node', 'history'],
    actEnvironment: false,
  });
  // The list's end: the test scrolls it into view by hand.
  const observers = [];
  globalThis.IntersectionObserver = class {
    constructor(callback) {
      this.callback = callback;
      observers.push(this);
    }
    observe(target) {
      this.target = target;
    }
    disconnect() {
      this.target = null;
    }
  };
  const root = createRoot(document.querySelector('main'));
  context.after(async () => {
    await act(async () => root.unmount());
    delete globalThis.IntersectionObserver;
    dom.window.close();
  });
  return {
    render: async (props) => act(async () => root.render(React.createElement(CommandSurface, props))),
    // `sightings` intersections land back to back, before React commits any of them.
    scrollToEnd: async (sightings = 1) =>
      act(async () => {
        for (let sighting = 0; sighting < sightings; sighting += 1) {
          for (const observer of observers) {
            if (observer.target?.isConnected) observer.callback([{ isIntersecting: true }]);
          }
        }
      }),
  };
}

const SESSIONS = {
  lead: { sessionTitle: 'Dev session' },
  agent: { sessionTitle: 'Dev session', agent: true, agentRole: 'reviewer' },
};

/** The request log as the core answers it: newest first, `limit` rows a page behind an offset cursor, the status and model filters
 *  applied, and the models of the whole period for the filter menu. */
function pagedLog(rows) {
  const generatedAt = Date.now();
  const asked = [];
  const control = { failFirstPage: false, failPage: false };
  const answer = (question) => {
    asked.push(question);
    if (control.failFirstPage && !question.cursor) throw new Error('first page failed');
    if (control.failPage && question.cursor) throw new Error('page failed');
    const matching = rows.filter(
      (row) => (!question.status || row.status === question.status) && (!question.model || row.model === question.model)
    );
    const from = question.cursor ? Number(question.cursor) : 0;
    const page = matching.slice(from, from + question.limit);
    return {
      requests: page,
      generatedAt,
      period: {},
      models: [...new Set(rows.map((row) => row.model))].sort(),
      ...(from + question.limit < matching.length ? { nextCursor: String(from + question.limit) } : {}),
    };
  };
  return {
    asked,
    control,
    api: {
      invokeCapability: async ({ capability, args = [] }) =>
        capability === 'getUsageRequests'
          ? { value: answer(args[0]) }
          : { value: { totals: {}, providers: [], period: {} } },
    },
  };
}

function requestApi(_context, count) {
  const now = Date.now();
  const rows = [];
  for (let index = 0; index < count; index += 1) {
    const status = index === 2 ? 'failed' : index === 3 || index === 4 ? 'substituted' : 'completed';
    rows.push({
      id: `request-${index}`,
      ts: now - (index + 1) * 60_000,
      provider: index === 1 ? 'openai-oauth' : 'openai',
      model: index === 1 ? 'gpt-5.6-luna' : 'gpt-5.6',
      ...(index === 3 ? { requestedModel: 'gpt-6-astra' } : {}),
      // A fallback hop to another provider that serves the same model name.
      ...(index === 4 ? { requestedProvider: 'anthropic', requestedModel: 'gpt-5.6' } : {}),
      ...(index === 0 ? SESSIONS.agent : SESSIONS.lead),
      input: 1000,
      cacheRead: 0,
      cacheWrite: 0,
      output: 500,
      tokens: 1500,
      costUsd: index === 1 ? null : 0.04,
      durationMs: 6000,
      status,
    });
  }
  const { api, asked, control } = pagedLog(rows);
  return { api, asked, control };
}

// One request per session kind; `kinds` is [sessionId, sourceType, what the core says of it].
function sessionKindsApi(_context, kinds) {
  const now = Date.now();
  return pagedLog(
    kinds.map(([sessionId, , fields], index) => ({
      id: `kind-${index}`,
      ts: now - (index + 1) * 60_000,
      provider: 'openai',
      model: 'gpt-5.6',
      sessionId,
      input: 10,
      output: 10,
      tokens: 20,
      status: 'completed',
      ...fields,
    }))
  ).api;
}
const tab = (label) => [...document.querySelectorAll('[role="tab"]')].find((node) => node.textContent === t(label));
const bodyRows = () => [...document.querySelectorAll('.request-log-table tbody tr:not(.request-log-more)')];
const retry = () =>
  [...document.querySelectorAll('.stats-error button')].find((node) => node.textContent === t('Retry'));
// Under `table-layout: fixed` a row that spans more or fewer columns than the
// header adds a phantom column, or leaves one short: a blank band on the right.
function assertRowsSpanTheHeader() {
  const columns = document.querySelectorAll('.request-log-table thead th').length;
  assert.equal(document.querySelectorAll('.request-log-table col').length, columns, 'one <col> per header cell');
  const rows = [...document.querySelectorAll('.request-log-table tbody tr')];
  assert.ok(rows.length > 0);
  for (const row of rows) {
    assert.equal(
      [...row.children].reduce((sum, cell) => sum + cell.colSpan, 0),
      columns,
      row.className || row.textContent
    );
  }
}
const option = (label) =>
  [...document.querySelectorAll('.mx-menu [role="option"]')].find((node) => node.textContent === label);
const openFilter = (index) =>
  act(async () => {
    const trigger = document.querySelectorAll('.request-log-filter .mx-select-trigger')[index];
    trigger.dispatchEvent(new window.PointerEvent('pointerdown', { bubbles: true, button: 0 }));
  });

async function openRequestLog(context) {
  const { render, scrollToEnd } = harness(context);
  window.localStorage.clear();
  const { api, asked } = requestApi(context, 60);
  await render({ surface: 'stats', open: true, onClose() {}, api });
  await act(async () => tab('Request log').click());
  return { asked, scrollToEnd };
}

test('the request log tab lists requests with every column', async (context) => {
  const { asked } = await openRequestLog(context);
  assert.equal(tab('Request log').getAttribute('aria-selected'), 'true');
  assert.deepEqual(asked[0], { view: 'hour', limit: 50 });
  assert.deepEqual(
    [...document.querySelectorAll('.request-log-table thead th')].map((node) => node.textContent),
    ['Time', 'Session', 'Model', 'Tokens', 'Cost', 'Time taken', 'Status'].map((label) => t(label))
  );
  assert.equal(
    document.querySelector(`.stats-ranges [role="combobox"][aria-label="${t('Period')}"]`).textContent,
    t('Last 24 hours'),
    'the shared period dropdown, on the same default'
  );
  assert.equal(bodyRows().length, 50);
  assertRowsSpanTheHeader();
  assert.ok(document.querySelector('.request-log-more'), 'the paging sentinel row is part of that check');
  const cells = (row) => [...bodyRows()[row].children];
  assert.equal(cells(0)[1].textContent, 'Dev session · Reviewer', 'an agent names the session it ran for and its role');
  assert.equal(cells(1)[1].textContent, 'Dev session');
  assert.equal(cells(0)[3].textContent, '1.5K');
  assert.equal(cells(0)[4].textContent, '$0.04');
  // An OAuth route shows its list-price (API) value like any API row; this
  // fixture model has no catalog price, so its value is unknown, not "Subscription".
  assert.equal(cells(1)[4].textContent, '—', 'an OAuth route shows its list-price (API) value');
  assert.match(cells(1)[4].title, new RegExp(`^${t('Est. value')}`), 'and says it is a value, not a bill');
  assert.match(cells(0)[0].textContent, /\d{2}:\d{2}:\d{2}/, 'the time reads to the second');
  const pair = (selector) => [...cells(3)[2].querySelectorAll(selector)].map((node) => node.textContent);
  assert.match(pair('b').join(' '), /astra → .*5\.6/i, 'a substituted row pairs the asked-for model with the answer');
  assert.equal(pair('small').length, 3, 'and each model sits over its provider');
  assert.equal(pair('small')[1], '→');
  assert.equal(cells(2)[6].dataset.status, 'failed');
  assert.equal(cells(2)[6].textContent, t('Failed'));
  assert.equal(cells(3)[6].textContent, t('Substituted'));
  assert.equal(cells(3)[2].title, 'gpt-6-astra → gpt-5.6', 'a substituted row names the requested model');
  assert.equal(cells(0)[2].title, 'gpt-5.6');
  const hop = [...cells(4)[2].querySelectorAll('small')].map((node) => node.textContent);
  assert.equal(hop.length, 3, 'the same model on another provider is still a pair');
  assert.notEqual(hop[0], hop[2], 'the asked-for provider differs from the answering one');
  assert.match(hop[0], /anthropic/i);
});

test('the request log loads the next page on scroll', async (context) => {
  const { asked, scrollToEnd } = await openRequestLog(context);
  await scrollToEnd();
  assert.equal(asked.length, 2);
  assert.ok(asked[1].cursor, 'the next page continues after the last row');
  assert.equal(bodyRows().length, 60);
  assert.equal(document.querySelector('.request-log-more'), null, 'nothing more to load');
});

test('the request log filters by status and by model', async (context) => {
  const { asked } = await openRequestLog(context);
  await openFilter(0);
  await act(async () => option(t('Failed')).click());
  assert.equal(asked.at(-1).status, 'failed');
  assert.equal(bodyRows().length, 1);

  await openFilter(1);
  assert.deepEqual(
    [...document.querySelectorAll('.mx-menu [role="option"]')].map((node) => node.textContent),
    [t('All'), 'gpt-5.6', 'gpt-5.6-luna']
  );
  await act(async () => option('gpt-5.6-luna').click());
  assert.equal(asked.at(-1).model, 'gpt-5.6-luna');
  assert.equal(bodyRows()[0].textContent, t('No requests recorded in this period.'));
});

test('request token details distinguish unmeasured Cursor usage from measured zero', async (context) => {
  const { render } = harness(context);
  window.localStorage.clear();
  const ts = 1_793_900_000_000;
  const cursor = {
    provider: 'cursor-api',
    model: 'cursor-model',
    input: null,
    cacheRead: null,
    cacheWrite: null,
    tokens: null,
  };
  const requests = [
    { ...cursor, id: 'no-usage', ts, status: 'completed', output: null },
    { ...cursor, id: 'output-only', ts, output: 0 },
    {
      id: 'measured',
      ts,
      provider: 'openai',
      model: 'gpt-5.6',
      input: 60,
      cacheRead: 40,
      cacheWrite: 0,
      output: 100,
      tokens: 200,
    },
  ];
  const api = {
    invokeCapability: async ({ capability }) => ({
      value:
        capability === 'getUsageRequests' ? { requests, generatedAt: ts } : { totals: {}, providers: [], period: {} },
    }),
  };
  await render({ surface: 'stats', open: true, onClose() {}, api });
  await act(async () => tab('Request log').click());
  const cells = bodyRows().map((row) => row.cells[3]);
  assert.deepEqual(
    cells.map((cell) => cell.textContent),
    ['—', `${t('Output')}: 0`, '200']
  );
  assert.ok(cells[0].title.includes(`${t('Output')}: —`));
  assert.ok(cells[1].title.includes(`${t('Input')}: —`));
  assert.ok(cells[1].title.includes(`${t('Cache hit rate')}: —`));
  assert.ok(cells[2].title.includes(`${t('Cache write')}: 0`));
  assert.ok(cells[2].title.includes(`${t('Cache hit rate')}: 40%`));
});

test('a failed first page of a new filter clears the old rows and pages nothing on scroll', async (context) => {
  const { render, scrollToEnd } = harness(context);
  window.localStorage.clear();
  const { api, asked, control } = requestApi(context, 120);
  await render({ surface: 'stats', open: true, onClose() {}, api });
  await act(async () => tab('Request log').click());
  assert.equal(bodyRows().length, 50);
  await scrollToEnd();
  assert.ok(asked.at(-1).asOf > 0, "later pages carry the first page's time");
  assert.equal(bodyRows().length, 100);

  control.failFirstPage = true;
  await openFilter(0);
  await act(async () => option(t('Failed')).click());
  const count = asked.length;
  assert.equal(bodyRows().filter((row) => !row.querySelector('.usage-empty')).length, 0, 'the old rows are gone');
  await scrollToEnd();
  assert.equal(asked.length, count, 'no page is read with the old cursor');
});

test('a failed first page of a filter offers Retry, which reads that first page again', async (context) => {
  const { render } = harness(context);
  window.localStorage.clear();
  const { api, asked, control } = requestApi(context, 60);
  await render({ surface: 'stats', open: true, onClose() {}, api });
  await act(async () => tab('Request log').click());
  assert.equal(bodyRows().length, 50);

  control.failFirstPage = true;
  await openFilter(0);
  await act(async () => option(t('Failed')).click());
  assert.ok(retry(), 'the failed first page can be read again');
  const count = asked.length;
  control.failFirstPage = false;
  await act(async () => retry().click());
  assert.equal(asked.length, count + 1);
  assert.deepEqual(asked.at(-1), { view: 'hour', status: 'failed', limit: 50 }, 'the same question, from its start');
  assert.equal(bodyRows().length, 1);
  assert.equal(document.querySelector('.stats-error'), null);
});

test('two sightings of the list end read the next page once, and a failed page offers Retry', async (context) => {
  const { render, scrollToEnd } = harness(context);
  window.localStorage.clear();
  const { api, asked, control } = requestApi(context, 150);
  await render({ surface: 'stats', open: true, onClose() {}, api });
  await act(async () => tab('Request log').click());
  assert.equal(bodyRows().length, 50);
  await scrollToEnd(2);
  assert.equal(asked.length, 2, 'one read for the next page');
  assert.equal(bodyRows().length, 100, 'the page is shown once');

  control.failPage = true;
  await scrollToEnd();
  assert.equal(asked.length, 3);
  assert.ok(retry(), 'the failed page can be read again');
  control.failPage = false;
  await act(async () => retry().click());
  assert.equal(asked.length, 4);
  assert.deepEqual(asked[3].cursor, asked[2].cursor, 'Retry reads the page that failed');
  assert.equal(bodyRows().length, 150);
  assert.equal(document.querySelector('.stats-error'), null);
});

test('a host that does not advertise the request log shows no tab, and a stored choice opens token usage', async (context) => {
  const { render } = harness(context);
  window.localStorage.setItem('mixdog.desktop.usage-surface-mode.v1', 'requests');
  const { api, asked } = requestApi(context, 3);
  await render({ surface: 'stats', open: true, onClose() {}, api: { ...api, remoteUsageRequests: false } });
  assert.equal(tab('Request log'), undefined);
  assert.equal(tab('Token usage').getAttribute('aria-selected'), 'true');
  assert.equal(document.querySelector('.request-log-table'), null);
  assert.equal(asked.length, 0, 'the older host is never asked');
});

test('an empty period shows one line', async (context) => {
  const { render } = harness(context);
  window.localStorage.setItem('mixdog.desktop.usage-surface-mode.v1', 'requests');
  const { api } = requestApi(context, 0);
  await render({ surface: 'stats', open: true, onClose() {}, api });
  assert.equal(bodyRows().length, 1);
  assert.equal(bodyRows()[0].querySelector('.usage-empty').textContent, t('No requests recorded in this period.'));
  assertRowsSpanTheHeader();
});

test('a request of an internal session shows its kind and an Internal tag, a session the user can open does not', async (context) => {
  const { render } = harness(context);
  window.localStorage.setItem('mixdog.desktop.usage-surface-mode.v1', 'requests');
  const api = sessionKindsApi(context, [
    // The summarising dispatch's title is the first line of its prompt: the core names the kind, not the title.
    ['memory', 'memory-cycle', { internalKind: 'memory-cycle' }],
    ['web', 'native-web-search', { internalKind: 'native-web-search' }],
    ['warm', 'cache-warm', { internalKind: 'cache-warm' }],
    ['run', 'exec', { internalKind: 'exec' }],
    ['plugin-run', 'some-new-runner', {}],
    ['gone-schedule', 'schedule', {}],
    ['dev', 'lead', { sessionTitle: 'Dev session' }],
    ['dev', 'cache-warm', { sessionTitle: 'Dev session', backgroundKind: 'cache-warm' }],
  ]);
  await render({ surface: 'stats', open: true, onClose() {}, api });
  const session = (row) => bodyRows()[row].children[1];
  const tag = (row) => session(row).querySelector('.request-log-internal');
  const kinds = ['Memory cycle', 'Web search', 'Cache warm-up', 'Heartbeat or exec run'];
  kinds.forEach((kind, row) => {
    assert.equal(tag(row).textContent, t('Internal'), kind);
    assert.equal(session(row).textContent, `${t('Internal')}${t(kind)}`, 'the kind, never the prompt-derived title');
    assert.ok(
      session(row).title.includes(
        t('Internal session: a background run the app started itself. You cannot open it as a conversation.')
      )
    );
  });
  assert.equal(tag(4), null, 'an unknown source type counts as conversation, as in the usage totals');
  assert.equal(session(4).textContent, t('Untitled session'));
  assert.equal(tag(5), null, 'a schedule the user can open stays labeled as before');
  assert.equal(session(5).textContent, t('Untitled session'));
  assert.equal(tag(6), null);
  assert.equal(session(6).textContent, 'Dev session');
  assert.equal(tag(7), null, 'a warm-up on a session the user can open is not internal');
  assert.equal(session(7).textContent, `Dev session · ${t('Cache warm-up')}`);
  assertRowsSpanTheHeader();
});
