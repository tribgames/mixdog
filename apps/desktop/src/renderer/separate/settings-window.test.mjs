import assert from 'node:assert/strict';
import test from 'node:test';

import { takeComposerText } from '../composer-text-inbox.ts';
import { requestConnectionDialog, takeConnectionDialogRequest } from '../settings/connection-intent.ts';
import { installTestDom } from '../test-support/test-dom.mjs';
import {
  COMPOSE_EVENT,
  followSettingsWindow,
  openSettingsWindow,
  SETTINGS_TOUR_ENDED_EVENT,
  settingsHaveWindow,
} from './settings-window.ts';
import { registerSeparateSurface } from './surfaces.ts';

const settings = { kind: 'settings' };
registerSeparateSurface('settings', async () => ({}));

function setup(separate) {
  const { dom } = installTestDom(null, {
    html: '<!doctype html><html><body></body></html>',
    jsdom: { url: 'about:blank' },
    expose: ['Event', 'CustomEvent'],
    actEnvironment: false,
  });
  const calls = [];
  let tell;
  dom.window.mixdogDesktop = {
    separate: separate ?? {
      open: async (...args) => void calls.push(['open', ...args]),
      close: (key) => calls.push(['close', key]),
      on: (listener) => {
        tell = listener;
        return () => {};
      },
    },
  };
  const heard = [];
  const hear = (name) => dom.window.addEventListener(name, (event) => heard.push([name, event.detail]));
  return {
    calls,
    heard,
    hear,
    message: (message) => tell({ type: 'message', key: 'settings', part: settings, message }),
    tell: (event) => tell(event),
  };
}

test('settings have a window only in the main window of an app that has them', () => {
  setup();
  assert.equal(settingsHaveWindow(), true);
  setup({ self: { part: settings } });
  assert.equal(settingsHaveWindow(), false);
  window.mixdogDesktop = {};
  assert.equal(settingsHaveWindow(), false);
});

test('their window is given the page and the dialog that was asked for with it', () => {
  const { calls } = setup();
  const host = { id: 'h', name: 'server', target: 'me@server' };
  requestConnectionDialog('ssh-host', host);
  openSettingsWindow({ section: 'connection' });
  openSettingsWindow({ section: 'composer' });
  assert.deepEqual(calls[0], ['open', settings, { section: 'connection', dialog: 'ssh-host', sshHost: host }]);
  assert.deepEqual(calls[1][2], { section: 'composer', dialog: undefined, sshHost: undefined });
  assert.equal(takeConnectionDialogRequest(), null);
});

test('what settings say happens in the main window too, nothing else does, and what shows there ends them', () => {
  const { calls, heard, hear, message } = setup();
  followSettingsWindow();
  for (const name of ['mixdog:voice-runtime-changed', 'mixdog:open-task-session', 'mixdog:setup-changed']) hear(name);
  message({ name: 'mixdog:voice-runtime-changed', detail: { ready: true } });
  message({ name: 'mixdog:setup-changed' });
  assert.deepEqual(calls, []);
  message({ name: 'mixdog:open-task-session', detail: { sessionId: 's' }, raise: true });
  message({ name: COMPOSE_EVENT, detail: 'fix this', raise: true });
  assert.deepEqual(heard, [
    ['mixdog:voice-runtime-changed', { ready: true }],
    ['mixdog:open-task-session', { sessionId: 's' }],
  ]);
  assert.deepEqual(takeComposerText(), ['fix this']);
  assert.deepEqual(calls, [
    ['close', 'settings'],
    ['close', 'settings'],
  ]);
});

test('a tour in the window of settings ends with it', () => {
  const { heard, hear, tell } = setup();
  followSettingsWindow();
  hear(SETTINGS_TOUR_ENDED_EVENT);
  tell({ type: 'closed', key: 'studio', part: { kind: 'studio' } });
  tell({ type: 'closed', key: 'settings', part: settings });
  assert.deepEqual(heard, [[SETTINGS_TOUR_ENDED_EVENT, { finished: false, handedOff: false }]]);
});
