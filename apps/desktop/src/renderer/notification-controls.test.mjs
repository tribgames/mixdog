// Per-conversation notification controls (issue #221): menu wording and writes,
// the list-row mark, expiry and refresh on a settings change.
import assert from 'node:assert/strict';
import { test } from 'node:test';
import { act } from 'react';
import { installTestDom } from './test-support/test-dom.mjs';

const NOW = new Date(2026, 9, 25, 0, 44, 10).getTime();
const HOUR = 3_600_000;
const HOME = 'sess_home_marketer';
const ROOM_ID = 'abc123';

function mockApi(window, { overrides = [], scope = 'all' } = {}) {
  const state = { overrides, scope, writes: [], lists: 0 };
  window.mixdogDesktop = {
    listConversationNotifications: async () => {
      state.lists += 1;
      return state.overrides;
    },
    getNotificationPreferences: async () => ({
      devices: [],
      currentDeviceId: 'pc',
      preferences: { pc: { scope: state.scope } },
    }),
    setConversationNotification: async (target, setting) => {
      state.writes.push([target, setting]);
      state.overrides = state.overrides.filter((o) => o.target.kind !== target.kind || o.target.id !== target.id);
      if (setting.mode !== 'inherit') state.overrides = [...state.overrides, { target, setting }];
      return state.overrides;
    },
  };
  return state;
}

const muted = (kind, id, until) => ({ target: { kind, id }, setting: { mode: 'muted', until } });

async function setup(t, options) {
  const dom = installTestDom(t, { rootId: 'root', expose: ['HTMLElement', 'CustomEvent'] });
  const api = mockApi(dom.window, options);
  const clock = { now: NOW };
  t.mock.method(Date, 'now', () => clock.now);
  const controls = await import('./notification-controls.tsx');
  const store = await import('./notification-overrides.ts');
  await store.refreshConversationNotifications();
  return { ...dom, api, clock, controls, store };
}

test('each item writes the right target and setting', async (t) => {
  const { api, controls, store } = await setup(t, { scope: 'bots' });
  const run = async (target, id, child, before = []) => {
    api.overrides = before;
    await store.refreshConversationNotifications();
    const item = controls.notificationMenuItems(target).find((entry) => entry.id === id);
    (child ? item.children.find((entry) => entry.id === child) : item).onSelect();
    await act(async () => {});
  };
  const agent = { kind: 'agent', id: 'marketer' };
  const room = { kind: 'room', id: ROOM_ID };
  const session = { kind: 'session', id: 'sess_code' };
  await run(agent, 'notify-mute', 'notify-mute-1h');
  await run(room, 'notify-mute', 'notify-mute-8h');
  await run({ kind: 'session', id: HOME }, 'notify-mute', 'notify-mute-tomorrow');
  await run(session, 'notify-get');
  await run(agent, 'notify-unmute', undefined, [muted('agent', 'marketer', null)]);
  await run(session, 'notify-use-settings', undefined, [{ target: session, setting: { mode: 'always' } }]);
  await run(room, 'notify-unmute', undefined, [muted('room', ROOM_ID, null)]);
  await run(room, 'notify-mute', 'notify-mute-forever');
  assert.deepEqual(api.writes, [
    [agent, { mode: 'muted', until: NOW + HOUR }],
    [room, { mode: 'muted', until: NOW + 8 * HOUR }],
    [
      { kind: 'session', id: HOME },
      { mode: 'muted', until: new Date(2026, 9, 26, 8, 0, 0, 0).getTime() },
    ],
    [session, { mode: 'always' }],
    [agent, { mode: 'inherit' }],
    [session, { mode: 'inherit' }],
    [room, { mode: 'inherit' }],
    [room, { mode: 'muted', until: null }],
  ]);
  // The store took the returned list.
  assert.equal(store.resolveNotificationState(store.notificationSnapshot(), room).kind, 'muted');
});
