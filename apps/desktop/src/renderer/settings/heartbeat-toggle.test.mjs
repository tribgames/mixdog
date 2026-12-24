import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import { installTestDom } from '../test-support/test-dom.mjs';
import { BotsPanel } from './desktop-pet-toggle.tsx';
import { t as translate } from '../i18n.ts';

function mount(t) {
  const { dom, root } = installTestDom(t, {
    expose: ['HTMLElement', 'Element', 'Node', 'MouseEvent', 'PointerEvent', 'Event', 'KeyboardEvent'],
    rootId: 'root',
  });
  const api = new Proxy(
    {},
    { get: (_, name) => (String(name).startsWith('subscribe') ? () => () => undefined : async () => undefined) }
  );
  dom.window.mixdogDesktop = api;
  const render = (data = {}, pending = '') =>
    act(async () => root.render(React.createElement(BotsPanel, { data, pending, run: async () => undefined, api })));
  return { render, document: dom.window.document };
}

test('Settings → Bots no longer renders the global check-in switch or interval rows', async (t) => {
  const { render, document } = mount(t);
  await render({ heartbeat: { heartbeat: true, intervalMinutes: 120 } });
  assert.equal(document.querySelector(`[aria-label="${translate('Regular check-ins')}"]`), null);
  assert.equal(document.querySelector(`[aria-label="${translate('Check-in interval')}"]`), null);
  assert.ok(document.querySelector(`input[aria-label="${translate('Reactions')}"]`), 'Reactions stays');
});
