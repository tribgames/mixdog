import assert from 'node:assert/strict';
import { test } from 'node:test';

import { DesktopSettingsStore, desktopSettingsFromConfig } from './settings-store.ts';
import { requiredDesktopSettingKey } from './ipc-validation.ts';
import { requiredDesktopCapabilityRequest } from './ipc-capability-request.ts';
import { defaultBrowserPermissionPolicy } from '../shared/browser-permission-policy.ts';

test('session retention defaults and checkpoint auto-delete respect explicit values and fail closed on invalid config', () => {
  for (const absent of [{}, { desktop: undefined }, { desktop: {} }]) {
    const defaults = desktopSettingsFromConfig(absent);
    assert.equal(defaults.sessionAutoArchiveDays, 7);
    assert.equal(defaults.sessionAutoDeleteDays, 30);
    assert.equal(defaults.sessionAutoDeleteCheckpoints, true);
  }

  const explicit = desktopSettingsFromConfig({
    desktop: { sessionAutoArchiveDays: 30, sessionAutoDeleteDays: 90, sessionAutoDeleteCheckpoints: false },
  });
  assert.equal(explicit.sessionAutoArchiveDays, 30);
  assert.equal(explicit.sessionAutoDeleteDays, 90);
  assert.equal(explicit.sessionAutoDeleteCheckpoints, false);
  assert.equal(
    desktopSettingsFromConfig({ desktop: { sessionAutoDeleteCheckpoints: true } }).sessionAutoDeleteCheckpoints,
    true
  );

  for (const bad of ['true', 'false', 'off', 1, 0, null, [], {}]) {
    const parsed = desktopSettingsFromConfig({ desktop: { sessionAutoDeleteCheckpoints: bad } });
    assert.equal(parsed.sessionAutoDeleteCheckpoints, false, JSON.stringify(bad));
    assert.equal(parsed.sessionAutoArchiveDays, 7);
    assert.equal(parsed.sessionAutoDeleteDays, 30);
    assert.equal(parsed.keepAwake, true);
  }

  for (const badDesktop of [null, 'bad', [], true, 1]) {
    const parsed = desktopSettingsFromConfig({ desktop: badDesktop });
    assert.equal(parsed.sessionAutoDeleteCheckpoints, false, JSON.stringify(badDesktop));
    assert.equal(parsed.sessionAutoArchiveDays, 7);
    assert.equal(parsed.sessionAutoDeleteDays, 30);
    assert.equal(parsed.keepAwake, true);
  }
  assert.equal(requiredDesktopSettingKey('sessionAutoDeleteCheckpoints'), 'sessionAutoDeleteCheckpoints');
});

test('IPC accepts only the runtime-backed setting keys', () => {
  assert.equal(requiredDesktopSettingKey('autoClear'), 'autoClear');
  assert.equal(requiredDesktopSettingKey('autoCompact'), 'autoCompact');
  assert.equal(requiredDesktopSettingKey('keepAwake'), 'keepAwake');
  assert.equal(requiredDesktopSettingKey('runInBackground'), 'runInBackground');
  assert.equal(requiredDesktopSettingKey('sessionAutoDeleteCheckpoints'), 'sessionAutoDeleteCheckpoints');
  assert.equal(requiredDesktopSettingKey('computerControl'), 'computerControl');
  assert.equal(requiredDesktopSettingKey('computerObserveOnly'), 'computerObserveOnly');
  assert.equal(requiredDesktopSettingKey('browserControl'), 'browserControl');
  assert.equal(requiredDesktopSettingKey('browserInstalled'), 'browserInstalled');
  assert.equal(requiredDesktopSettingKey('computerInstalled'), 'computerInstalled');
  assert.throws(() => requiredDesktopSettingKey('homeAccess'), /invalid/);
  assert.throws(() => requiredDesktopSettingKey('updates'), /invalid/);
  assert.throws(() => requiredDesktopSettingKey({}), /invalid/);
});

test('desktop capability validation takes the voice vocabulary only as an array of strings', () => {
  const terms = ['Kubernetes', '', ' 김서연 '];
  assert.deepEqual(requiredDesktopCapabilityRequest({ capability: 'setVoiceVocabulary', args: [terms] }), {
    capability: 'setVoiceVocabulary',
    args: [terms],
  });
  assert.deepEqual(requiredDesktopCapabilityRequest({ capability: 'setVoiceVocabulary', args: [[]] }).args, [[]]);
  for (const bad of ['Kubernetes', null, { 0: 'a' }, ['a', 1], [null]]) {
    assert.throws(
      () => requiredDesktopCapabilityRequest({ capability: 'setVoiceVocabulary', args: [bad] }),
      /vocabulary terms must be an array of strings/,
      JSON.stringify(bad)
    );
  }
});

/** A port that records what the store asks of the core. */
function recordingPort(answers = {}) {
  const calls = [];
  const watchers = new Set();
  const port = {
    invoke: async (name, args) => {
      calls.push(['invoke', name, args]);
      const answer = answers[name];
      return typeof answer === 'function' ? answer(args) : answer;
    },
    call: async (method, params) => {
      calls.push(['call', method, params]);
      const answer = answers[method];
      return typeof answer === 'function' ? answer(params) : answer;
    },
    watchConfig: (listener) => {
      watchers.add(listener);
      return () => watchers.delete(listener);
    },
  };
  return { port, calls, watchers };
}

test('settings are read and written as operations of the core', async () => {
  const { port, calls } = recordingPort({ readSettings: { keepAwake: true }, updateSetting: { keepAwake: false } });
  const store = new DesktopSettingsStore(port);
  assert.deepEqual(await store.read(), { keepAwake: true });
  assert.deepEqual(await store.update('keepAwake', false), { keepAwake: false });
  await store.update('sessionAutoDeleteCheckpoints', false);
  await store.updateNotificationVolume(40);
  await store.updateSessionRetention('sessionAutoArchiveDays', 30);
  await store.updateBrowserPermissions(defaultBrowserPermissionPolicy());
  assert.deepEqual(
    calls.map(([, name, args]) => [name, args]),
    [
      ['readSettings', []],
      ['updateSetting', ['keepAwake', false]],
      ['updateSetting', ['sessionAutoDeleteCheckpoints', false]],
      ['updateNotificationVolume', [40]],
      ['updateSessionRetention', ['sessionAutoArchiveDays', 30]],
      ['updateBrowserPermissions', [defaultBrowserPermissionPolicy()]],
    ]
  );
});

test('an invalid volume, retention or pin list is refused before the core is asked', async () => {
  const { port, calls } = recordingPort();
  const store = new DesktopSettingsStore(port);
  await assert.rejects(store.update('sessionAutoDeleteCheckpoints', 'false'), /enabled must be a boolean/);
  await assert.rejects(store.update('sessionAutoDeleteCheckpoints', 0), /enabled must be a boolean/);
  await assert.rejects(store.update('homeAccess', true), /setting key is invalid/);
  await assert.rejects(store.updateNotificationVolume(401), /notification volume is invalid/);
  await assert.rejects(store.updateSessionRetention('sessionAutoArchiveDays', 3), /retention days are invalid/);
  await assert.rejects(
    store.updateSessionRetention('sessionAutoDeleteCheckpoints', true),
    /retention setting is invalid/
  );
  await assert.rejects(store.updateActivityRailPins(['nowhere']), /Activity rail pins must be/);
  await assert.rejects(store.updateBrowserCookieAutoImport({ enabled: true, profileId: '' }), /needs a Chrome profile/);
  assert.deepEqual(calls, []);
});

test('a setting changed by another writer reaches the watcher once, unrelated config changes do not', async () => {
  let settings = { keepAwake: true };
  const { port, watchers } = recordingPort({ readSettings: () => settings });
  const store = new DesktopSettingsStore(port);
  const seen = [];
  const stop = await store.watch((next) => seen.push(next));
  const changed = async () => {
    for (const listener of watchers) listener();
    await new Promise((resolve) => setImmediate(resolve));
  };
  await changed();
  assert.deepEqual(seen, []);
  settings = { keepAwake: false };
  await changed();
  await changed();
  assert.deepEqual(seen, [{ keepAwake: false }]);
  stop();
  assert.equal(watchers.size, 0);
});

test('the session retention policy is read from the core config, null when a stored day value is invalid', async () => {
  const stored = { config: { desktop: { sessionAutoArchiveDays: 30 } } };
  const { port } = recordingPort({ 'config/read': () => stored });
  const store = new DesktopSettingsStore(port);
  assert.deepEqual(await store.readSessionRetention(), {
    sessionAutoArchiveDays: 30,
    sessionAutoDeleteDays: 30,
    sessionAutoDeleteCheckpoints: true,
  });
  stored.config.desktop = { sessionAutoArchiveDays: 7, sessionAutoDeleteDays: 90, sessionAutoDeleteCheckpoints: false };
  assert.deepEqual(await store.readSessionRetention(), {
    sessionAutoArchiveDays: 7,
    sessionAutoDeleteDays: 90,
    sessionAutoDeleteCheckpoints: false,
  });
  for (const bad of ['yes', 'false', 1, 0, null, [], {}]) {
    stored.config.desktop = { sessionAutoArchiveDays: 30, sessionAutoDeleteCheckpoints: bad };
    assert.deepEqual(
      await store.readSessionRetention(),
      { sessionAutoArchiveDays: 30, sessionAutoDeleteDays: 30, sessionAutoDeleteCheckpoints: false },
      JSON.stringify(bad)
    );
  }
  for (const badDesktop of [null, 'bad', [], true, 1]) {
    stored.config.desktop = badDesktop;
    assert.deepEqual(
      await store.readSessionRetention(),
      { sessionAutoArchiveDays: 7, sessionAutoDeleteDays: 30, sessionAutoDeleteCheckpoints: false },
      JSON.stringify(badDesktop)
    );
  }
  stored.config.desktop = { sessionAutoArchiveDays: 30, sessionAutoDeleteDays: 5 };
  assert.equal(await store.readSessionRetention(), null);
});
