import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import { MIXY_AGENT_ID } from '../shared/core-src/runtime/agent/orchestrator/session/agent-home.mjs';
import { installTestDom } from './test-support/test-dom.mjs';
import { HeartbeatSwitch } from './agent-heartbeat-switch.tsx';
import { t as translate } from './i18n.ts';
import { announceSetupChange } from './setup-change-refresh.ts';
import { invalidateCapabilitySettings } from './settings/capability-data.ts';

const settle = () => act(async () => new Promise((done) => setTimeout(done, 0)));

const DOM_EXPOSE = [
  'HTMLElement',
  'HTMLInputElement',
  'Element',
  'Node',
  'MouseEvent',
  'PointerEvent',
  'Event',
  'KeyboardEvent',
  'CustomEvent',
];

function createHelpers(dom, root, api, defaultAgentId) {
  const render = (agentId = defaultAgentId, active = true) =>
    act(async () => root.render(React.createElement(HeartbeatSwitch, { api, agentId, active })));
  const toggle = () => dom.window.document.querySelector(`input[aria-label="${translate('Regular check-ins')}"]`);
  const picker = () => dom.window.document.querySelector(`[aria-label="${translate('Check-in interval')}"]`);
  const intervalRow = () => dom.window.document.querySelector('[data-heartbeat-interval="true"]');
  const description = () => dom.window.document.querySelector('.agent-profile-heartbeat small')?.textContent?.trim();
  const options = () => [...dom.window.document.querySelectorAll('[role="option"]')].map((o) => o.textContent.trim());
  const pick = async (label) => {
    await act(async () => picker().click());
    const item = [...dom.window.document.querySelectorAll('[role="option"]')].find(
      (o) => o.textContent.trim() === label
    );
    assert.ok(item, `option ${label} should be rendered`);
    await act(async () => item.dispatchEvent(new dom.window.MouseEvent('pointerdown', { bubbles: true })));
    await act(async () => item.click());
  };
  return { render, toggle, picker, intervalRow, description, options, pick, document: dom.window.document };
}

function mount(t, byAgent, defaultAgentId = 'marketer') {
  const { dom, root } = installTestDom(t, { expose: DOM_EXPOSE, rootId: 'root' });
  const calls = [];
  const stateOf = (id) => {
    if (!byAgent[id]) byAgent[id] = { heartbeat: false, intervalMinutes: 60 };
    return byAgent[id];
  };
  const api = {
    invokeCapability: async ({ capability, args }) => {
      calls.push([capability, args]);
      if (capability === 'getHeartbeatSettings') return { ok: true, value: { ...stateOf(args[0]) } };
      if (capability === 'setHeartbeatEnabled') {
        const entry = stateOf(args[1]);
        entry.heartbeat = args[0];
        return { ok: true, value: { ...entry } };
      }
      if (capability === 'setHeartbeatInterval') {
        const entry = stateOf(args[1]);
        entry.intervalMinutes = args[0];
        return { ok: true, value: { ...entry } };
      }
      return { ok: true };
    },
  };
  return { ...createHelpers(dom, root, api, defaultAgentId), calls };
}

test('each bot reads and writes its own check-ins switch and interval; interval is disabled and dimmed while off', async (t) => {
  const store = { marketer: { heartbeat: false, intervalMinutes: 120 } };
  const view = mount(t, store, 'marketer');
  await view.render();
  await settle();
  assert.deepEqual(view.calls[0], ['getHeartbeatSettings', ['marketer']]);
  assert.equal(view.toggle().checked, false);
  assert.equal(view.picker().textContent.trim(), translate('2 hours'));
  assert.equal(view.picker().disabled, true);
  assert.equal(view.intervalRow().hasAttribute('data-dim'), true);

  await act(async () => view.picker().click());
  assert.deepEqual(view.options(), [], 'disabled picker does not open');

  await act(async () => view.toggle().click());
  await settle();
  assert.deepEqual(view.calls.at(-1), ['setHeartbeatEnabled', [true, 'marketer']]);
  assert.equal(view.toggle().checked, true);
  assert.equal(view.picker().disabled, false);
  assert.equal(view.intervalRow().hasAttribute('data-dim'), false);

  await act(async () => view.picker().click());
  assert.deepEqual(view.options(), [
    translate('30 minutes'),
    translate('1 hour'),
    translate('2 hours'),
    translate('4 hours'),
  ]);
  const four = [...view.document.querySelectorAll('[role="option"]')].find(
    (o) => o.textContent.trim() === translate('4 hours')
  );
  await act(async () => four.click());
  await settle();
  assert.deepEqual(view.calls.at(-1), ['setHeartbeatInterval', [240, 'marketer']]);
  assert.equal(view.picker().textContent.trim(), translate('4 hours'));

  // A different bot with nothing stored defaults to off at 1 hour and keeps its own state.
  await view.render('writer');
  await settle();
  assert.deepEqual(view.calls.at(-1), ['getHeartbeatSettings', ['writer']]);
  assert.equal(view.toggle().checked, false);
  assert.equal(view.picker().textContent.trim(), translate('1 hour'));
  assert.equal(view.picker().disabled, true);
  assert.deepEqual(store.marketer, { heartbeat: true, intervalMinutes: 240 });
});

test('Mixy keeps her multi-bot description while ordinary bots get the single-bot description', async (t) => {
  const store = { [MIXY_AGENT_ID]: { heartbeat: true, intervalMinutes: 60 } };
  const view = mount(t, store, MIXY_AGENT_ID);
  await view.render(MIXY_AGENT_ID);
  await settle();
  assert.deepEqual(view.calls[0], ['getHeartbeatSettings', [MIXY_AGENT_ID]]);
  assert.equal(
    view.description(),
    translate('Regularly checks your bots and sessions and lets you know only when something needs attention.')
  );
  await view.pick(translate('30 minutes'));
  await settle();
  assert.deepEqual(view.calls.at(-1), ['setHeartbeatInterval', [30, MIXY_AGENT_ID]]);

  await view.render('marketer');
  await settle();
  assert.equal(
    view.description(),
    translate(
      "Regularly checks this bot's sessions and routines and lets you know in this bot's chat only when something needs attention."
    )
  );
});

test('an invalid stored interval falls back to 1 hour and a pending write disables both controls', async (t) => {
  const { dom, root } = installTestDom(t, { expose: DOM_EXPOSE, rootId: 'root' });
  let finishWrite;
  const api = {
    invokeCapability: ({ capability }) => {
      if (capability === 'getHeartbeatSettings') {
        return Promise.resolve({ ok: true, value: { heartbeat: true, intervalMinutes: 7 } });
      }
      return new Promise((resolve) => {
        finishWrite = (value) => resolve({ ok: true, value });
      });
    },
  };
  const view = createHelpers(dom, root, api, 'marketer');
  await view.render();
  await settle();
  assert.equal(view.picker().textContent.trim(), translate('1 hour'));
  assert.equal(view.picker().disabled, false);

  await view.pick(translate('2 hours'));
  assert.equal(view.toggle().disabled, true);
  assert.equal(view.picker().disabled, true);

  await act(async () => finishWrite({ heartbeat: true, intervalMinutes: 120 }));
  await settle();
  assert.equal(view.toggle().disabled, false);
  assert.equal(view.picker().disabled, false);
  assert.equal(view.picker().textContent.trim(), translate('2 hours'));
});

test('an open profile re-reads on heartbeat invalidation and setup-change broadcasts', async (t) => {
  const store = { marketer: { heartbeat: true, intervalMinutes: 60 } };
  const view = mount(t, store, 'marketer');
  await view.render();
  await settle();

  store.marketer = { heartbeat: true, intervalMinutes: 240 };
  invalidateCapabilitySettings({}, 'setHeartbeatInterval');
  await settle();
  assert.equal(view.picker().textContent.trim(), translate('4 hours'));

  store.marketer = { heartbeat: false, intervalMinutes: 30 };
  await act(async () => announceSetupChange('settings_changed'));
  await settle();
  assert.equal(view.toggle().checked, false);
  assert.equal(view.picker().textContent.trim(), translate('30 minutes'));
  assert.equal(view.picker().disabled, true);
});

test('an older read resolving last never overwrites a newer read or a local write', async (t) => {
  const { dom, root } = installTestDom(t, { expose: DOM_EXPOSE, rootId: 'root' });
  const pendingReads = [];
  const api = {
    invokeCapability: ({ capability, args }) => {
      if (capability === 'getHeartbeatSettings') {
        return new Promise((resolve) => pendingReads.push((value) => resolve({ ok: true, value })));
      }
      if (capability === 'setHeartbeatEnabled') {
        return Promise.resolve({ ok: true, value: { heartbeat: args[0], intervalMinutes: 120 } });
      }
      return Promise.resolve({ ok: true });
    },
  };
  const view = createHelpers(dom, root, api, 'marketer');
  await view.render();
  invalidateCapabilitySettings({}, 'setHeartbeatEnabled');
  assert.equal(pendingReads.length, 2);
  await act(async () => pendingReads[1]({ heartbeat: false, intervalMinutes: 120 }));
  await act(async () => pendingReads[0]({ heartbeat: true, intervalMinutes: 30 }));
  await settle();
  assert.equal(view.toggle().checked, false);
  assert.equal(view.picker().textContent.trim(), translate('2 hours'));

  invalidateCapabilitySettings({}, 'setHeartbeatEnabled');
  assert.equal(pendingReads.length, 3);
  await act(async () => view.toggle().click());
  await settle();
  await act(async () => pendingReads[2]({ heartbeat: false, intervalMinutes: 30 }));
  await settle();
  assert.equal(view.toggle().checked, true);
  assert.equal(view.picker().textContent.trim(), translate('2 hours'));
});

test('a late read or write from the previous bot is ignored after switching bots', async (t) => {
  const { dom, root } = installTestDom(t, { expose: DOM_EXPOSE, rootId: 'root' });
  const readsByBot = {};
  let finishWrite;
  const api = {
    invokeCapability: ({ capability, args }) => {
      if (capability === 'getHeartbeatSettings') {
        return new Promise((resolve) => {
          readsByBot[args[0]] = (value) => resolve({ ok: true, value });
        });
      }
      return new Promise((resolve) => {
        finishWrite = (value) => resolve({ ok: true, value });
      });
    },
  };
  const view = createHelpers(dom, root, api, 'bot-a');
  await view.render('bot-a');
  await act(async () => view.toggle().click());
  await view.render('bot-b');
  await act(async () => readsByBot['bot-b']({ heartbeat: false, intervalMinutes: 60 }));
  await act(async () => readsByBot['bot-a']({ heartbeat: true, intervalMinutes: 240 }));
  await act(async () => finishWrite({ heartbeat: true, intervalMinutes: 240 }));
  await settle();
  assert.equal(view.toggle().checked, false);
  assert.equal(view.picker().textContent.trim(), translate('1 hour'));
  assert.equal(view.toggle().disabled, false);
});

test('a hidden profile reads nothing until shown', async (t) => {
  const store = { marketer: { heartbeat: true, intervalMinutes: 120 } };
  const view = mount(t, store, 'marketer');
  await view.render('marketer', false);
  assert.deepEqual(view.calls, []);
  await view.render('marketer', true);
  await settle();
  assert.equal(view.toggle().checked, true);
  assert.equal(view.picker().textContent.trim(), translate('2 hours'));
});
