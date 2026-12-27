// The phone's settings, updater, rail-pin, notification and feedback calls on the settings adapter (remote-protocol-settings.ts):
// the argument checks with their texts come first, then one core request, then the value the relay frame carries. Inputs are inline.
import assert from 'node:assert/strict';
import test from 'node:test';
import { normalizeActivityRailLayout } from '../shared/activity-rail-layout.ts';
import { DEFAULT_ACTIVITY_RAIL_PINS } from '../shared/activity-rail-pins.ts';
import { adapter } from './remote-protocol-settings.ts';

function scripted({ replies = {}, sections = {}, browserId } = {}) {
  const sent = [];
  const client = {
    call: async (method, params) => {
      sent.push({ method, params });
      const reply = replies[method];
      if (reply instanceof Error) throw reply;
      return (typeof reply === 'function' ? reply(params) : reply) ?? {};
    },
    store: {
      appFeed: () => ({}),
      section: (name, key = null) => sections[`${name}:${key}`],
      subscribe: () => () => {},
    },
    on: () => () => {},
  };
  const host = { ctx: { browserId }, client: () => client, declareLane() {} };
  return { sent, call: async (name, args) => adapter.calls[name](args, host) };
}

test("a setting toggle needs a boolean and writes the setting's own config path", async () => {
  const { sent, call } = scripted({ replies: { 'config/value/write': { config: {} } } });
  await assert.rejects(call('updateSetting', ['saveChatLogins', 'yes']), {
    name: 'TypeError',
    message: 'enabled must be a boolean.',
  });
  for (const value of [false, true, 'false']) {
    await assert.rejects(call('updateSetting', ['sessionAutoDeleteCheckpoints', value]), {
      name: 'TypeError',
      message: 'setting sessionAutoDeleteCheckpoints is not available over remote access.',
    });
  }
  assert.deepEqual(sent, []);
  await call('updateSetting', ['saveChatLogins', true]);
  await call('updateSetting', ['autoClear', false]);
  assert.deepEqual(sent, [
    { method: 'config/value/write', params: { path: 'desktop.saveChatLogins', value: true, announce: 'desktop' } },
    { method: 'config/value/write', params: { path: 'agent.autoClear.enabled', value: false, announce: 'desktop' } },
  ]);
});

test('rail pins: a list of unsupported destinations is refused before any write; a valid one is written once and answered as saved', async () => {
  const { sent, call } = scripted({
    replies: { 'config/value/write': { values: [{ pins: ['sessions', 'agents'], revision: 4 }] } },
  });
  for (const bad of ['sessions', ['nowhere'], [1]]) {
    await assert.rejects(call('updateActivityRailPins', [bad]), {
      message: 'Activity rail pins must be an array of supported destinations.',
    });
  }
  assert.deepEqual(sent, []);
  assert.deepEqual(await call('updateActivityRailPins', [['sessions', 'agents', 'sessions']]), {
    pins: ['sessions', 'agents'],
    revision: 4,
  });
  assert.deepEqual(sent, [
    {
      method: 'config/value/write',
      params: { path: 'desktop.activityRailPins', value: ['sessions', 'agents', 'sessions'] },
    },
  ]);
  const unsaved = scripted({ replies: { 'config/value/write': { values: [] } } });
  await assert.rejects(unsaved.call('updateActivityRailPins', [['sessions']]), {
    message: 'The config write did not return valid activity rail pins.',
  });
});

test('the rail layout names the revision it was made from; refused as stale, the newer rail is the held one', async () => {
  const layout = normalizeActivityRailLayout(null);
  const desktop = { activityRailPins: { revision: 5 }, activityRailLayout: { ...layout, revision: 5 } };
  const value = { ...layout, revision: 4 };
  const write = { method: 'config/value/write', params: { path: 'desktop.activityRailLayout', value } };
  const state = { pins: [...DEFAULT_ACTIVITY_RAIL_PINS], revision: 5, layout: desktop.activityRailLayout };
  const taken = scripted({ replies: { 'config/value/write': { values: [null], config: { desktop } } } });
  assert.deepEqual(await taken.call('updateActivityRailLayout', [layout, 4]), { saved: true, state });
  assert.deepEqual(taken.sent, [write]);

  const stale = Object.assign(new Error('domainError'), {
    detail: { kind: 'rpc', data: { reason: 'domainError', domain: 'config', code: 'ACTIVITY_RAIL_STALE' } },
  });
  const late = scripted({
    replies: { 'config/value/write': stale },
    sections: { 'config:desktop': { value: desktop } },
  });
  assert.deepEqual(await late.call('updateActivityRailLayout', [layout, 4]), { saved: false, state });
  assert.deepEqual(late.sent, [write]);
  assert.equal(await late.call('activityRailMovesAll', []), false, 'a host that does not say so stores the pins alone');
});

test('update commands go to the core as check or install, and install is confirmed only by a literal true', async () => {
  const { sent, call } = scripted();
  await call('checkForDesktopUpdate', []);
  await call('showDesktopUpdate', [true]);
  await call('showDesktopUpdate', ['true']);
  assert.deepEqual(
    sent.map((s) => s.params),
    [{ action: 'check' }, { action: 'install', confirmed: true }, { action: 'install', confirmed: false }]
  );
});

test('feedback is checked before it is posted', async () => {
  const { sent, call } = scripted();
  await assert.rejects(call('submitFeedback', [null]), { name: 'TypeError', message: 'Feedback is invalid.' });
  assert.deepEqual(sent, []);
});

test('readSettings on a phone defaults checkpoint auto-delete true when absent and fails closed when malformed', async () => {
  const absent = scripted({
    sections: { 'config:agent': { value: {} } },
    replies: { 'config/read': { config: {} } },
  });
  assert.equal((await absent.call('readSettings', [])).sessionAutoDeleteCheckpoints, true);

  const explicitFalse = scripted({
    sections: { 'config:agent': { value: {} }, 'config:desktop': { value: { sessionAutoDeleteCheckpoints: false } } },
  });
  assert.equal((await explicitFalse.call('readSettings', [])).sessionAutoDeleteCheckpoints, false);

  const malformedFlag = scripted({
    sections: { 'config:agent': { value: {} }, 'config:desktop': { value: { sessionAutoDeleteCheckpoints: 'true' } } },
  });
  assert.equal((await malformedFlag.call('readSettings', [])).sessionAutoDeleteCheckpoints, false);

  const malformedDesktop = scripted({
    sections: { 'config:agent': { value: {} }, 'config:desktop': { value: null } },
    replies: { 'config/read': { config: { desktop: null } } },
  });
  assert.equal((await malformedDesktop.call('readSettings', [])).sessionAutoDeleteCheckpoints, false);
});
