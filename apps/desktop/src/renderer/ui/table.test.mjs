// The shared list with heads: a column's kind stands on its head and cells alike, and a phone keeps one figure.
import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import { installTestDom } from '../test-support/test-dom.mjs';

installTestDom(null, {
  html: '<!doctype html><html><body></body></html>',
  expose: ['navigator', 'HTMLElement', 'Element', 'Node', 'getComputedStyle'],
});
let phone = false;
const bands = new Set();
window.matchMedia = () => ({
  get matches() {
    return phone;
  },
  addEventListener: (_type, listener) => bands.add(listener),
  removeEventListener: (_type, listener) => bands.delete(listener),
});
const { createRoot } = await import('react-dom/client');
const { Table } = await import('./table.tsx');

const h = React.createElement;
const ROWS = [
  { name: 'Git', on: 88, used: 71, state: 'On', tone: 'ok' },
  { name: 'Memory', on: 81, used: 66, state: 'Failed', tone: 'bad' },
];
const COLUMNS = [
  { id: 'rank', kind: 'rank', label: 'Rank', value: (row) => ROWS.indexOf(row) + 1 },
  { id: 'name', kind: 'name', label: 'Extension', icon: () => h('svg'), value: (row) => row.name },
  {
    id: 'on',
    kind: 'share',
    label: 'On',
    sort: true,
    value: (row) => `${row.on}%`,
    parts: (row) => [row.on, row.used],
  },
  { id: 'used', kind: 'figure', label: 'Used', sort: true, value: (row) => `${row.used}%` },
  { id: 'state', kind: 'status', label: 'State', value: (row) => row.state, tone: (row) => row.tone },
  { id: 'do', kind: 'action', label: 'Actions', quiet: true, value: () => h('button', { type: 'button' }, 'Remove') },
];

async function show(t, props, small = false) {
  phone = small;
  const host = document.body.appendChild(document.createElement('div'));
  const root = createRoot(host);
  const render = (next) =>
    act(async () =>
      root.render(h(Table, { label: 'Extensions', columns: COLUMNS, rows: ROWS, rowKey: (row) => row.name, ...next }))
    );
  await render(props);
  t.after(async () => {
    await act(async () => root.unmount());
    host.remove();
  });
  return { host, render };
}
const kinds = (row) => [...row.cells].map((cell) => cell.dataset.kind);

test('every head has its words and stands as the cells below it do; the name heads its row', async (t) => {
  const { host } = await show(t, {});
  const [head, ...rows] = host.querySelectorAll('tr');
  assert.deepEqual(kinds(head), ['rank', 'name', 'share', 'figure', 'status', 'action']);
  for (const row of rows) assert.deepEqual(kinds(row), kinds(head));
  assert.ok([...head.cells].every((cell) => cell.textContent && cell.scope === 'col'));
  assert.equal(head.cells[5].firstElementChild.className, 'sr-only', 'a head over icon buttons is only read out');
  assert.equal(head.cells[1].dataset.lead, '', 'the head stands over the name, not over its icon');
  assert.equal(rows[0].querySelector('[scope="row"]').textContent, 'Git');
});

test('a head press asks for its largest first, then for the other way round; a fixed order only shows its mark', async (t) => {
  const asked = [];
  const { host, render } = await show(t, { sort: { id: 'on' }, onSort: (sort) => asked.push(sort) });
  const press = (label) =>
    act(async () => [...host.querySelectorAll('thead button')].find((head) => head.textContent === label).click());
  await press('Used');
  await press('On');
  assert.deepEqual(asked, [
    { id: 'used', up: false },
    { id: 'on', up: true },
  ]);
  assert.equal(host.querySelector('[aria-sort]').getAttribute('aria-sort'), 'descending');
  await render({ sort: { id: 'on', up: true } });
  assert.equal(host.querySelector('[aria-sort]').getAttribute('aria-sort'), 'ascending');
  assert.equal(host.querySelector('thead button'), null);
});

test('a phone keeps the rank, the name, the sorted figure and the buttons, and says the rest under the name', async (t) => {
  const { host } = await show(t, { sort: { id: 'on' } }, true);
  const [head, row] = host.querySelectorAll('tr');
  assert.deepEqual(
    [...head.cells].map((cell) => cell.textContent),
    ['Rank', 'Extension', 'On', 'Actions']
  );
  assert.deepEqual(kinds(row), kinds(head));
  assert.equal(row.cells[2].textContent, '88%');
  assert.equal(row.querySelector('.mx-table-sub').textContent, 'Used 71% · On');
  assert.equal(row.cells[1].querySelectorAll('.mx-table-bar b').length, 2, 'the bar stands below the name');
});

test('a row that folds others is a button that says so, and one to open is a plain button', async (t) => {
  const pressed = [];
  const press = (row) => ({
    run: () => pressed.push(row.name),
    expanded: row.name === 'Git' ? true : undefined,
  });
  const columns = COLUMNS.map((column) => (column.kind === 'name' ? { ...column, press } : column));
  const { host } = await show(t, { columns });
  const [fold, open] = host.querySelectorAll('tbody th button');
  assert.deepEqual([fold.getAttribute('aria-expanded'), open.getAttribute('aria-expanded')], ['true', null]);
  await act(async () => fold.click());
  await act(async () => open.click());
  assert.deepEqual(pressed, ['Git', 'Memory']);
});

test('with no rows the words stand across the columns, and while the first are awaited nothing says there are none', async (t) => {
  const { host, render } = await show(t, { rows: [], empty: 'None yet.' });
  const cell = host.querySelector('tbody td');
  assert.deepEqual([cell.colSpan, cell.textContent], [6, 'None yet.']);
  await render({ rows: [], empty: 'None yet.', loading: true });
  assert.equal(host.querySelector('.mx-table-card').getAttribute('aria-busy'), 'true');
  assert.equal(host.textContent.includes('None yet.'), false);
});

test('a table under another gives up the widths it held when the window becomes a phone', async (t) => {
  window.HTMLElement.prototype.getBoundingClientRect = () => ({ width: 77 });
  t.after(() => {
    delete window.HTMLElement.prototype.getBoundingClientRect;
  });
  const above = React.createRef();
  const columns = COLUMNS.map((column) => (column.id === 'state' ? { ...column, kind: 'text', width: '30%' } : column));
  const pair = { columns, rows: ROWS, rowKey: (row) => row.name };
  const { host } = await show(t, {});
  const root = createRoot(host.appendChild(document.createElement('div')));
  t.after(() => act(async () => root.unmount()));
  await act(async () =>
    root.render([
      h(Table, { key: 'a', label: 'All', ref: above, ...pair }),
      h(Table, { key: 'b', label: 'Held', above, ...pair }),
    ])
  );
  const heads = () => [...host.querySelector('[aria-label="Held"]').tHead.rows[0].cells];
  assert.ok(heads().every((head) => /77px/.test(head.getAttribute('style'))));
  phone = true;
  await act(async () => {
    for (const listener of bands) listener();
  });
  assert.deepEqual(
    heads().map((head) => head.getAttribute('style') || null),
    [null, null, null, null]
  );
  phone = false;
});
