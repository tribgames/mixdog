import assert from 'node:assert/strict';
import test from 'node:test';
import { JSDOM } from 'jsdom';

// react-dom decides at import time whether a DOM exists, so the globals come first.
const dom = new JSDOM('<!doctype html><div id="root"></div>', { url: 'https://mixdog.test/' });
for (const key of [
  'window',
  'document',
  'HTMLElement',
  'HTMLInputElement',
  'HTMLButtonElement',
  'Element',
  'Node',
  'navigator',
  'localStorage',
]) {
  Object.defineProperty(globalThis, key, {
    configurable: true,
    value: key === 'window' ? dom.window : key === 'document' ? dom.window.document : dom.window[key],
  });
}
globalThis.IS_REACT_ACT_ENVIRONMENT = true;
const { default: React, act } = await import('react');
const { createRoot } = await import('react-dom/client');
const { RoutinesPane } = await import('./RoutinesPane.tsx');

const SCHEDULES = [
  {
    name: 'new-issues',
    whenCron: '0 10 * * 1-5',
    cwd: 'C:\\Project\\sample',
    enabled: true,
    owner: 'lead',
    nextFireAt: '2030-01-07T10:00:00.000Z',
    lastSuccessAt: '2030-01-03T10:00:00.000Z',
    lastFailedAt: '2030-01-02T10:00:00.000Z',
  },
  // Ownerless (from before ownership): Mixy's.
  {
    name: 'legacy',
    whenCron: '0 9 * * *',
    enabled: false,
    nextFireAt: '2030-01-07T09:00:00.000Z',
    lastFailedAt: '2030-01-04T09:00:00.000Z',
  },
  { name: 'reviews', whenCron: '0 * * * *', enabled: true, owner: 'reviewer' },
];

// A row's ⋯ menu is a portal on document.body.
const openMenu = (row) => act(async () => row.querySelector('.row-overflow-trigger').click());
const menuItem = (id) => document.querySelector(`.row-overflow-menu [data-action-id="${id}"]`);

const WEBHOOKS = [
  {
    name: 'issues',
    parser: 'github',
    enabled: true,
    owner: 'lead',
    hasLastPayload: true,
    lastEventAt: '2030-01-05T08:00:00.000Z',
    lastFailedAt: '2030-01-05T08:01:00.000Z',
  },
  // Never received anything yet: nothing to re-run.
  { name: 'alerts', parser: 'sentry', enabled: false },
  { name: 'prs', parser: 'github', enabled: true, owner: 'reviewer', hasLastPayload: true },
];

test('deleting a webhook asks for a second press, then calls the webhook capability', async (t) => {
  const tile = await mountTile(t, { schedules: SCHEDULES, webhooks: WEBHOOKS });
  const issues = document.querySelectorAll('.mx-group')[1].querySelectorAll('.routines-row')[0];
  await openMenu(issues);
  await act(async () => menuItem('delete').click());
  assert.equal(tile.callOf('deleteWebhook'), undefined);
  assert.equal(menuItem('delete').textContent, 'Confirm delete');
  await act(async () => menuItem('delete').click());
  assert.deepEqual(tile.callOf('deleteWebhook'), ['deleteWebhook', ['issues']]);
});

const mountTile = async (t, setup) => {
  const calls = [];
  const api = {
    invokeCapability: async ({ capability, args }) => {
      calls.push([capability, args]);
      return { value: capability === 'getChannelSetup' ? setup : { ok: true } };
    },
  };
  const root = createRoot(document.getElementById('root'));
  t.after(() => act(async () => root.unmount()));
  await act(async () =>
    root.render(React.createElement(RoutinesPane, { sessionId: 'sess_home_lead', active: true, api }))
  );
  await act(async () => new Promise((resolve) => setTimeout(resolve, 0)));
  return { callOf: (name) => calls.find(([called]) => called === name), calls };
};

test('a schedule row menu offers to resume a paused schedule and runs it now', async (t) => {
  const tile = await mountTile(t, { schedules: SCHEDULES });
  await openMenu(document.querySelectorAll('.routines-row')[1]);
  assert.equal(menuItem('toggle').textContent, 'Resume routine');
  await act(async () => menuItem('run').click());
  assert.deepEqual(tile.callOf('runScheduleNow'), ['runScheduleNow', ['legacy']]);
});
