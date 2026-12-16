import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';

import { desktopSettingsFromConfig } from '../../shared/desktop-settings.ts';
import { installTestDom } from '../test-support/test-dom.mjs';
import { SessionRetentionSettings } from './session-retention-settings.tsx';

const DOM = { rootId: 'root', expose: ['HTMLElement', 'Node', 'KeyboardEvent', 'Event', 'CustomEvent'] };
const settle = () => act(async () => new Promise((done) => setTimeout(done, 0)));
const combo = (document, label) => document.querySelector(`button[role="combobox"][aria-label="${label}"]`);

async function mount(t, api) {
  const dom = installTestDom(t, DOM);
  dom.window.mixdogDesktop = api;
  await act(async () => dom.root.render(React.createElement(SessionRetentionSettings, { pending: '' })));
  await settle();
  return dom.window.document;
}

const cleanupSwitch = (document) =>
  document.querySelector('input[aria-label="Clean up checkpoints when sessions are auto-deleted"]');

test('Sessions defaults to archive after 7 days and delete after 30 with checkpoint cleanup on', async (t) => {
  const settings = desktopSettingsFromConfig({});
  const writes = [];
  const document = await mount(t, {
    readSettings: async () => settings,
    setSessionRetention: async () => ({}),
    updateSetting: async (key, value) => {
      writes.push([key, value]);
      return { ...settings, [key]: value };
    },
  });
  assert.equal(document.querySelector('.settings-group h3').textContent, 'Sessions');
  assert.match(combo(document, 'Auto-archive inactive sessions').textContent, /7 days/);
  assert.match(combo(document, 'Delete archived sessions after').textContent, /30 days/);
  assert.equal(
    document.querySelector('.session-retention-warning').textContent,
    'Deleted sessions cannot be restored.'
  );
  assert.match(document.querySelector('.session-retention-note').textContent, /aren’t archived/);
  assert.equal(cleanupSwitch(document).checked, true);
  await act(async () => cleanupSwitch(document).click());
  assert.deepEqual(writes, [['sessionAutoDeleteCheckpoints', false]]);
  assert.equal(cleanupSwitch(document).checked, false);
});

test('checkpoint cleanup follows auto-delete, not auto-archive, and keeps the confirmed value on failure', async (t) => {
  const document = await mount(t, {
    readSettings: async () => ({
      sessionAutoArchiveDays: 0,
      sessionAutoDeleteDays: 90,
      sessionAutoDeleteCheckpoints: false,
    }),
    setSessionRetention: async () => ({}),
    updateSetting: async () => {
      throw new Error('save failed');
    },
  });
  assert.match(combo(document, 'Delete archived sessions after').textContent, /90 days/);
  assert.equal(cleanupSwitch(document).disabled, false);
  await act(async () => cleanupSwitch(document).click());
  assert.equal(cleanupSwitch(document).checked, false);
  assert.ok(document.querySelector('[role="alert"]'));
});

test('disabling automatic session deletion also disables the checkpoint switch', async (t) => {
  let changed;
  let settings = { sessionAutoArchiveDays: 7, sessionAutoDeleteDays: 30, sessionAutoDeleteCheckpoints: false };
  const document = await mount(t, {
    readSettings: async () => settings,
    subscribeSettingsChanged: (listener) => {
      changed = listener;
      return () => {};
    },
    setSessionRetention: async () => ({}),
    updateSetting: async () => assert.fail('disabled control must not write'),
  });
  assert.equal(cleanupSwitch(document).disabled, false);
  settings = { ...settings, sessionAutoDeleteDays: 0, sessionAutoDeleteCheckpoints: true };
  await act(async () => changed?.());
  assert.equal(cleanupSwitch(document).disabled, true);
  assert.equal(cleanupSwitch(document).checked, true);
});

test('the Sessions group is absent where the host cannot save it', async (t) => {
  const document = await mount(t, {
    readSettings: async () => ({ sessionAutoArchiveDays: 7, sessionAutoDeleteDays: 90 }),
  });
  assert.equal(document.querySelector('.settings-group'), null);
});
