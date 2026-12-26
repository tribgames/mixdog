import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import { installTestDom } from '../test-support/test-dom.mjs';

const { window, document } = installTestDom(null, {
  expose: ['navigator', 'Element', 'HTMLElement', 'Node', 'Event', 'MutationObserver'],
});
const { createRoot } = await import('react-dom/client');
const { StatsSharingSetting } = await import('./stats-sharing-setting.tsx');

test.after(() => window.close());

const settle = () =>
  act(async () => {
    for (let i = 0; i < 5; i += 1) await new Promise((resolve) => setTimeout(resolve, 0));
  });

async function mount(t, readCapabilities, invokeCapability) {
  window.mixdogDesktop = { readCapabilities, invokeCapability };
  const host = document.body.appendChild(document.createElement('div'));
  const root = createRoot(host);
  t.after(() => act(async () => root.unmount()));
  await act(async () => root.render(React.createElement(StatsSharingSetting, { pending: null })));
  await settle();
  return host;
}

test('there is no switch where the core has no server for the statistics, or does not know them', async (t) => {
  const answers = {
    'no server': async () => [{ ok: true, value: { sharing: { offered: false, joined: false } } }],
    'an older core': async () => [{ ok: false, error: 'unknown capability' }],
    'no answer': () => Promise.reject(new Error('gone')),
  };
  for (const [name, answer] of Object.entries(answers)) assert.equal((await mount(t, answer)).innerHTML, '', name);
});

test('the switch joins and leaves, and stays where it was when that fails', async (t) => {
  const sent = [];
  let down = false;
  const host = await mount(
    t,
    async () => [{ ok: true, value: { sharing: { offered: true, joined: false } } }],
    async ({ capability, args: [enabled] }) => {
      sent.push([capability, enabled]);
      if (down) throw new Error('gone');
      return { value: { offered: true, joined: enabled } };
    }
  );
  assert.match(host.textContent, /Personal details, conversations, code and files are not collected\./);
  const control = host.querySelector('[role="switch"]');
  const on = () => control.getAttribute('aria-checked');
  assert.equal(on(), 'false');
  const press = async () => {
    await act(async () => control.click());
    await settle();
  };
  await press();
  assert.equal(on(), 'true');
  down = true;
  await press();
  assert.equal(on(), 'true');
  assert.equal(host.querySelector('[role="alert"]').textContent, 'The setting could not be saved.');
  down = false;
  await press();
  assert.deepEqual([on(), host.querySelector('[role="alert"]')], ['false', null]);
  assert.deepEqual(sent, [
    ['setStatsSharing', true],
    ['setStatsSharing', false],
    ['setStatsSharing', false],
  ]);
});
