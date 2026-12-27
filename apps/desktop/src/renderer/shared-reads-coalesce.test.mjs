import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import { createRoot } from 'react-dom/client';
import { installTestDom } from './test-support/test-dom.mjs';
import { announceSetupChange } from './setup-change-refresh.ts';
import { resetSidebarReferenceCache } from './sidebar-reference-cache.ts';
import { useLeadMainRoute } from './workflows-main-route.ts';

installTestDom(null, {
  html: '<!doctype html><html><body></body></html>',
  jsdom: { url: 'about:blank' },
  expose: ['navigator', 'HTMLElement', 'Event', 'CustomEvent'],
  actEnvironment: false,
});

for (const order of ['old then new', 'new then old']) {
  test(`a read that predates a setup change never overwrites the refresh (${order})`, async () => {
    resetSidebarReferenceCache();
    const pending = [];
    const api = {
      getSnapshot: async () => ({}),
      invokeCapability: ({ capability }) =>
        new Promise((resolve, reject) => pending.push({ capability, resolve, reject })),
    };
    const lead = (model) => ({ value: [{ id: 'workflow-lead', provider: 'p', model }] });
    const { dom } = installTestDom(null, {
      html: '<!doctype html><html><body><div id="root"></div></body></html>',
      jsdom: { url: 'about:blank' },
      expose: ['navigator', 'HTMLElement', 'Event', 'CustomEvent'],
      actEnvironment: false,
    });
    globalThis.IS_REACT_ACT_ENVIRONMENT = true;
    let shown = null;
    function Harness() {
      shown = useLeadMainRoute(true, api)[0];
      return null;
    }
    const root = createRoot(dom.window.document.getElementById('root'));
    const flush = () => act(async () => new Promise((resolve) => setTimeout(resolve, 5)));
    await act(async () => root.render(React.createElement(Harness)));
    assert.equal(pending.length, 1, 'mount starts the first read');
    await act(async () => announceSetupChange('save_preset'));
    assert.equal(pending.length, 2, 'the setup change starts exactly one new request');
    const [oldRead, newRead] = pending;
    const settle = order === 'old then new' ? [oldRead, newRead] : [newRead, oldRead];
    for (const read of settle) {
      read.resolve(lead(read === oldRead ? 'old-model' : 'new-model'));
      await flush();
    }
    assert.equal(shown.model, 'new-model');
    await act(async () => root.unmount());
  });
}
