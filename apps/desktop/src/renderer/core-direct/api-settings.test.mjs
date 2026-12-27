// createSettingsApi against a fake core connection: the method and params of each key equal what the main process sent for the
// same IPC call (main/ipc-window-settings.ts, ipc-notifications.ts, ipc-sessions.ts, ipc-file-dialogs.ts through the operation
// lane), the replies keep the IPC handlers' shapes, and the desktop events come from the announcements and the held sections.
import assert from 'node:assert/strict';
import test from 'node:test';

import { desktopSettingsFromConfig } from '../../shared/desktop-settings.ts';
import { createSettingsApi } from './api-settings.ts';

const flush = async () => {
  for (let i = 0; i < 8; i += 1) await new Promise((resolve) => setImmediate(resolve));
};

function world({ replies = {}, entries = [], pcClient = null } = {}) {
  const sent = [];
  const events = new Set();
  const stores = new Set();
  const held = [...entries];
  const connection = {
    call: async (method, params) => {
      sent.push({ method, params });
      const reply = replies[method];
      return typeof reply === 'function' ? reply(params) : reply;
    },
    notify() {},
    attach: () => () => undefined,
    watchFiles: async () => undefined,
    unwatchFiles: async () => undefined,
    snapshot: () => ({ status: 'ready', entries: held }),
    whenSynced: async () => undefined,
    whenAppSnapshot: async () => ({ status: 'ready', entries: held }),
    onEvent: (listener) => {
      events.add(listener);
      return () => events.delete(listener);
    },
    onStoreChange: (listener) => {
      stores.add(listener);
      return () => stores.delete(listener);
    },
    client: () => ({ store: {} }),
  };
  const ctx = { connection, window: () => undefined, pcClient: () => pcClient, call: connection.call, setSender() {} };
  const set = (section, key, value, type = 'section') => {
    const at = held.findIndex((entry) => entry.section === section && entry.key === key);
    const entry = { section, key, revision: 1, value };
    if (at < 0) held.push(entry);
    else held[at] = entry;
    for (const listener of [...stores]) listener({ type, section, key });
  };
  const notify = (method, params) => {
    for (const listener of [...events]) listener({ type: 'notification', notification: { method, params } });
  };
  return { api: createSettingsApi(ctx), sent, set, notify, held, listeners: { events, stores } };
}

const entry = (section, key, value) => ({ section, key, revision: 1, value });

test('readSettings_fails_closed_for_malformed_desktop_or_checkpoint_flag_and_defaults_true_when_absent', async () => {
  const absent = world({ entries: [entry('config', 'agent', {})] });
  assert.equal((await absent.api.readSettings()).sessionAutoDeleteCheckpoints, true);

  for (const bad of ['true', 'false', 1, 0, null]) {
    const invalidFlag = world({
      entries: [entry('config', 'desktop', { sessionAutoDeleteCheckpoints: bad }), entry('config', 'agent', {})],
    });
    const settings = await invalidFlag.api.readSettings();
    assert.equal(settings.sessionAutoDeleteCheckpoints, false, JSON.stringify(bad));
    assert.equal(settings.keepAwake, true);
  }

  for (const badDesktop of ['bad', [], true, 1]) {
    const invalidDesktop = world({ entries: [entry('config', 'desktop', badDesktop), entry('config', 'agent', {})] });
    const settings = await invalidDesktop.api.readSettings();
    assert.equal(settings.sessionAutoDeleteCheckpoints, false, JSON.stringify(badDesktop));
    assert.equal(settings.keepAwake, true);
  }

  const pagedNullDesktop = world({
    entries: [entry('config', 'desktop', null), entry('config', 'agent', {})],
    replies: { 'config/read': { config: { desktop: null } } },
  });
  assert.equal((await pagedNullDesktop.api.readSettings()).sessionAutoDeleteCheckpoints, false);

  const pagedAbsentDesktop = world({
    entries: [entry('config', 'desktop', null), entry('config', 'agent', {})],
    replies: { 'config/read': { config: {} } },
  });
  assert.equal((await pagedAbsentDesktop.api.readSettings()).sessionAutoDeleteCheckpoints, true);
});

test('desktop_setting_writes_announce_desktop_and_read_back_the_saved_config', async () => {
  const saved = {
    agent: { autoClear: { enabled: true } },
    desktop: { sessionAutoDeleteDays: 90, sessionAutoDeleteCheckpoints: false },
  };
  const { api, sent } = world({
    replies: { 'config/value/write': { values: [true] }, 'config/read': { config: saved } },
  });
  assert.deepEqual(await api.updateSetting('autoClear', true), desktopSettingsFromConfig(saved));
  assert.deepEqual(sent, [
    { method: 'config/value/write', params: { path: 'agent.autoClear.enabled', value: true, announce: 'desktop' } },
    { method: 'config/read', params: { keys: ['agent', 'desktop'] } },
  ]);
  sent.length = 0;
  const updatedCheckpoints = await api.updateSetting('sessionAutoDeleteCheckpoints', false);
  assert.equal(updatedCheckpoints.sessionAutoDeleteCheckpoints, false);
  assert.equal(updatedCheckpoints.sessionAutoDeleteDays, 90);
  await api.setNotificationVolume(40);
  await api.setSessionRetention('sessionAutoArchiveDays', 30);
  await api.setBrowserPermissions({ defaults: {}, sites: [] });
  assert.deepEqual(
    sent.filter((call) => call.method === 'config/value/write').map((call) => [call.params.path, call.params.announce]),
    [
      ['desktop.sessionAutoDeleteCheckpoints', 'desktop'],
      ['desktop.notificationVolume', 'desktop'],
      ['desktop.sessionAutoArchiveDays', 'desktop'],
      ['desktop.browserPermissions', 'desktop'],
    ]
  );
  assert.equal(sent[0].params.value, false);
  assert.equal(sent[2].params.value, 40);
  assert.equal(sent[4].params.value, 30);
});

test('notification_preferences_of_an_unpaired_device_write_nothing', async () => {
  const { api, sent } = world({
    replies: { 'remoteAccess/state': { clients: [] }, 'notify/state': { supported: true } },
  });
  await assert.rejects(api.setNotificationPreferences('nobody', {}), /not paired/);
  assert.ok(!sent.some((call) => call.method === 'config/value/write'));
});

test('remote_access_calls_send_the_operation_params', async () => {
  const off = { relay: { clientUrl: '', token: '', clients: [] }, enabled: false };
  const { api, sent } = world({
    replies: {
      'remoteAccess/rotate': off,
      'remoteAccess/revokeClient': off,
      'remoteAccess/resolveClaim': true,
      'remoteAccess/pairCode': { code: '123456', expiresAt: 1 },
      'remoteAccess/setEnabled': { enabled: true, name: 'x', defaultName: 'y' },
    },
  });
  assert.equal((await api.rotateRemoteAccess()).enabled, false);
  assert.equal((await api.revokeRemoteAccessClient('c1')).enabled, false);
  assert.equal(await api.resolveRemoteClientClaim('k1', true), true);
  assert.deepEqual(await api.getRemotePairCode('renew'), { code: '123456', expiresAt: 1 });
  await api.getRemotePairCode('bogus');
  assert.deepEqual(await api.setRemoteAccessEnabled(true), { enabled: true, name: 'x', defaultName: 'y' });
  await api.setRemotePcName('Desk');
  await api.setRemotePcName(7);
  assert.equal(await api.setRemoteClientAlias('c1', 'Mom’s iPhone'), undefined);
  await api.setRemoteClientAlias('c1', '');
  assert.deepEqual(
    sent.map((call) => [call.method, call.params]),
    [
      ['remoteAccess/rotate', {}],
      ['remoteAccess/revokeClient', { clientId: 'c1' }],
      ['remoteAccess/resolveClaim', { claimId: 'k1', approve: true }],
      ['remoteAccess/pairCode', { action: 'renew' }],
      ['remoteAccess/pairCode', { action: 'ensure' }],
      ['remoteAccess/setEnabled', { enabled: true }],
      ['remoteAccess/setName', { name: 'Desk' }],
      ['remoteAccess/setName', { name: '' }],
      ['remoteAccess/setClientAlias', { clientId: 'c1', alias: 'Mom’s iPhone' }],
      ['remoteAccess/setClientAlias', { clientId: 'c1', alias: '' }],
    ]
  );
});

test('remote_access_reads_come_from_the_held_section', async () => {
  const disabled = {
    disabled: true,
    info: { relay: { clientUrl: '', token: '', clients: [] }, enabled: false },
    settings: { enabled: false, name: 'Desk', defaultName: 'BENCH' },
    claims: [{ claimId: 'k1' }],
  };
  const { api, sent } = world({ entries: [entry('remote', null, disabled)] });
  assert.equal((await api.getRemoteAccessInfo({ activate: true })).enabled, false);
  assert.deepEqual(await api.getRemoteAccessSettings(), disabled.settings);
  assert.deepEqual(await api.listRemoteClientClaims(), disabled.claims);
  assert.deepEqual(sent, []);
  const live = world({
    entries: [
      entry('remote', null, {
        disabled: false,
        info: {
          enabled: true,
          connected: true,
          relay: { clientUrl: 'https://relay.example/x', token: 't', clients: [] },
        },
      }),
    ],
    replies: {
      'remoteAccess/activate': {
        disabled: false,
        info: {
          enabled: true,
          connected: true,
          relay: { clientUrl: 'https://relay.example/x', token: 't', clients: [] },
        },
      },
    },
  });
  const info = await live.api.getRemoteAccessInfo();
  assert.deepEqual(live.sent, [{ method: 'remoteAccess/activate', params: {} }]);
  assert.equal(info.enabled, true);
  assert.equal(info.relayConnectUrl, 'https://relay.example/connect');

  const offline = { disabled: false, info: null, settings: null, clients: [{ id: 'c1' }] };
  const paged = world({ entries: [entry('remote', null, null)], replies: { 'remoteAccess/state': offline } });
  assert.deepEqual(await paged.api.getRemoteConnectionState(), offline);
  assert.deepEqual(paged.sent, [{ method: 'remoteAccess/state', params: {} }]);
});

// Issue #418 review: the core tells a window's socket the open status reads when it joins the app feed, before the page has
// mounted its listener; such a read reached nobody and the window never claimed it.
test('setup_host_requests_told_before_the_page_listens_reach_its_first_listener_once', () => {
  const { api, notify } = world();
  notify('setup/hostRequest', { id: 'req-early' });
  const first = [];
  const off = api.subscribeSetupHostRequests((id) => first.push(id));
  assert.deepEqual(first, ['req-early']);
  const second = [];
  api.subscribeSetupHostRequests((id) => second.push(id));
  notify('setup/hostRequest', { id: 'req-late' });
  assert.deepEqual(first, ['req-early', 'req-late']);
  assert.deepEqual(second, ['req-late'], 'a read is handed to the page once');
  off();
});

test('remote_settings_and_new_claims_follow_the_remote_section', async () => {
  const base = { settings: { enabled: true, name: 'a', defaultName: 'b' }, claims: [{ claimId: 'k1' }] };
  const { api, set } = world({ entries: [entry('remote', null, base)] });
  const settings = [];
  const claims = [];
  api.subscribeRemoteAccessSettings((value) => settings.push(value));
  api.subscribeRemoteClientClaim((claim) => claims.push(claim));
  await flush();
  assert.deepEqual([settings, claims], [[], []]);
  set('remote', null, { ...base, claims: [{ claimId: 'k1' }, { claimId: 'k2' }] });
  await flush();
  assert.deepEqual(claims, [{ claimId: 'k2' }]);
  assert.deepEqual(settings, []);
  set('remote', null, { settings: { enabled: false, name: 'a', defaultName: 'b' }, claims: [{ claimId: 'k2' }] });
  await flush();
  assert.deepEqual(settings, [{ enabled: false, name: 'a', defaultName: 'b' }]);
  assert.equal(claims.length, 1);
});

test('setting_writes_are_checked_before_anything_is_sent', async () => {
  const { api, sent } = world({
    replies: { 'config/value/write': { values: [true] }, 'config/read': { config: { agent: {}, desktop: {} } } },
  });
  await assert.rejects(api.updateSetting('homeAccess', true), /setting key is invalid/);
  await assert.rejects(api.updateSetting('autoCompact', 'yes'), /enabled must be a boolean/);
  await assert.rejects(api.updateSetting('sessionAutoDeleteCheckpoints', 'false'), /enabled must be a boolean/);
  await assert.rejects(api.updateSetting('sessionAutoDeleteCheckpoints', 0), /enabled must be a boolean/);
  await assert.rejects(api.updateSetting('sessionAutoDeleteCheckpoints', null), /enabled must be a boolean/);
  await assert.rejects(api.setNotificationVolume(401), /notification volume is invalid/);
  await assert.rejects(api.setNotificationVolume('7'), /notification volume is invalid/);
  await assert.rejects(api.setSessionRetention('notificationVolume', 7), /invalid/);
  await assert.rejects(api.setSessionRetention('sessionAutoDeleteCheckpoints', true), /invalid/);
  await assert.rejects(api.setSessionRetention('sessionAutoArchiveDays', '14'), /invalid/);
  await assert.rejects(api.setBrowserPermissions(null), /browser permissions are invalid/);
  assert.deepEqual(sent, []);
  await api.setSessionRetention('sessionAutoArchiveDays', 14);
  await api.setSessionRetention('sessionAutoDeleteDays', 90);
  assert.deepEqual(
    sent
      .filter((call) => call.method === 'config/value/write')
      .map((call) => [call.params.path, call.params.value, call.params.announce]),
    [
      ['desktop.sessionAutoArchiveDays', 14, 'desktop'],
      ['desktop.sessionAutoDeleteDays', 90, 'desktop'],
    ]
  );
});

test('a_core_refusal_of_a_setting_write_rejects_the_call_and_reads_nothing_back', async () => {
  const { api, sent } = world({
    replies: {
      'config/value/write': () => {
        throw new Error('config write rejected');
      },
    },
  });
  await assert.rejects(api.updateSetting('autoClear', false), /config write rejected/);
  assert.deepEqual(
    sent.map((call) => call.method),
    ['config/value/write']
  );
});
