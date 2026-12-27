import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';

import { installTestDom } from '../test-support/test-dom.mjs';

const DOM = { rootId: 'root', expose: ['HTMLElement', 'Node', 'KeyboardEvent', 'Event', 'CustomEvent'] };
// React asks the page what its inputs can do as it loads: the panels, which bring it, load while there is one.
const { restore } = installTestDom(null, DOM);
const { NotificationsPanel } = await import('./notification-panel.tsx');
restore();
const realSetTimeout = setTimeout;
const settle = () => act(async () => new Promise((done) => realSetTimeout(done, 0)));

const prefs = (over = {}) => ({
  scope: 'all',
  events: { finished: true, question: true, approval: true, error: false },
  automaticRuns: true,
  quietHours: { enabled: false, start: '23:00', end: '08:00', days: 'every', allowWaiting: false },
  holdWhileDesktopActive: false,
  taskbarFlash: true,
  ...over,
});

function makeState(currentDeviceId = 'pc') {
  return {
    currentDeviceId,
    devices: [
      { id: 'pc', name: 'This PC', kind: 'pc', online: true, canNotify: true },
      { id: 'c1', name: 'Galaxy S24', kind: 'phone-app', online: true, canNotify: true },
      { id: 'c2', name: 'Office laptop', kind: 'browser', online: false, canNotify: true },
      { id: 'c3', name: 'iPad', kind: 'phone-app', online: false, canNotify: false },
    ],
    preferences: {
      pc: prefs(),
      c1: prefs({
        scope: 'bots',
        quietHours: { enabled: true, start: '23:00', end: '08:00', days: 'every', allowWaiting: false },
      }),
      c2: prefs(),
      c3: prefs(),
    },
  };
}

function makeApi(state = makeState(), { failWrites = false } = {}) {
  const calls = [];
  const api = {
    getNotificationPreferences: () => Promise.resolve(structuredClone(state)),
    setNotificationPreferences: (id, patch) => {
      calls.push([id, patch]);
      if (failWrites) return Promise.reject(new Error('no'));
      const old = state.preferences[id];
      state.preferences[id] = {
        ...old,
        ...patch,
        events: { ...old.events, ...patch.events },
        quietHours: { ...old.quietHours, ...patch.quietHours },
      };
      return Promise.resolve(structuredClone(state));
    },
    sendTestNotification: (id) => {
      calls.push(['test', id]);
      return Promise.resolve({ ok: true, message: 'Sent to Galaxy S24.' });
    },
  };
  return { api, calls, state };
}

async function mountPanel(t, made, props = {}, { globals, prepare } = {}) {
  const dom = installTestDom(t, { ...DOM, globals });
  prepare?.(dom.window);
  await act(async () => dom.root.render(React.createElement(NotificationsPanel, { api: made.api, ...props })));
  await settle();
  return dom;
}

const checkbox = (document, label) => document.querySelector(`input[aria-label="${label}"]`);
const combo = (document, label) => document.querySelector(`button[role="combobox"][aria-label="${label}"]`);
const clickEl = (element) => act(async () => element.click());
async function choose(document, label, option) {
  await clickEl(combo(document, label));
  await clickEl(
    [...document.querySelectorAll('[role="listbox"] [role="option"]')].find((o) => o.textContent.trim() === option)
  );
  await settle();
}

test('every control writes its patch for the selected device', async (t) => {
  const made = makeApi();
  const { document } = await mountPanel(t, made);
  await choose(document, 'Notification scope', 'Off');
  await clickEl(checkbox(document, 'When a reply finishes'));
  await clickEl(checkbox(document, 'When a question arrives'));
  await clickEl(checkbox(document, 'When an approval is requested'));
  await clickEl(checkbox(document, 'When a turn stops on an error'));
  await clickEl(checkbox(document, 'Schedule and webhook results'));
  await clickEl(checkbox(document, 'Taskbar flash'));
  assert.deepEqual(made.calls, [
    ['pc', { scope: 'off' }],
    ['pc', { events: { finished: false } }],
    ['pc', { events: { question: false } }],
    ['pc', { events: { approval: false } }],
    ['pc', { events: { error: true } }],
    ['pc', { automaticRuns: false }],
    ['pc', { taskbarFlash: false }],
  ]);
  await settle();
  assert.equal(checkbox(document, 'When a reply finishes').checked, false, 'the re-read state shows the change');
});

/** An API whose writes and reads wait for the test to answer them. */
function deferredApi(state) {
  const made = makeApi(state);
  const writes = [];
  made.api.setNotificationPreferences = (id, patch) => {
    made.calls.push([id, patch]);
    const gate = Promise.withResolvers();
    writes.push({ id, patch, ...gate });
    return gate.promise;
  };
  const reads = [];
  made.api.getNotificationPreferences = () => {
    const snapshot = structuredClone(made.state);
    const gate = Promise.withResolvers();
    reads.push({ snapshot, ...gate });
    return gate.promise;
  };
  return { ...made, writes, reads };
}
const answerRead = async (read) => {
  read.resolve(read.snapshot);
  await settle();
};

test('overlapping writes: a failed one drops only its own change, in order', async (t) => {
  const made = deferredApi(makeState());
  const { document } = await mountPanel(t, made);
  await answerRead(made.reads[0]);
  await clickEl(checkbox(document, 'Taskbar flash'));
  await clickEl(checkbox(document, 'When a reply finishes'));
  assert.equal(made.writes.length, 1, 'the second write waits for the first');
  assert.equal(checkbox(document, 'Taskbar flash').checked, false);
  assert.equal(checkbox(document, 'When a reply finishes').checked, false);
  await act(async () => made.writes[0].reject(new Error('no')));
  await settle();
  assert.equal(made.writes.length, 2);
  assert.equal(checkbox(document, 'Taskbar flash').checked, true, 'the failed change is undone');
  assert.equal(checkbox(document, 'When a reply finishes').checked, false, 'the other change stays');
  made.state.preferences.pc.events.finished = false;
  await act(async () => made.writes[1].resolve(structuredClone(made.state)));
  await settle();
  assert.equal(checkbox(document, 'Taskbar flash').checked, true);
  assert.equal(checkbox(document, 'When a reply finishes').checked, false);
});
