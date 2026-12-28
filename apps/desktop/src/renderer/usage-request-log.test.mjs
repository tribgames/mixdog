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

const tab = (label) => [...document.querySelectorAll('[role="tab"]')].find((node) => node.textContent === t(label));
const bodyRows = () => [...document.querySelectorAll('.request-log-table tbody tr:not(.request-log-more)')];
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
    ['Time', 'Session', 'Model', 'Tokens', 'API value', 'Time taken', 'Status'].map((label) => t(label))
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
  assert.match(cells(1)[4].title, new RegExp(`^${t('API value')}`), 'and says it is a value, not a bill');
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
  assert.ok(cells[2].title.includes(`${t('Cache hit rate')}: 40.0%`));
});
