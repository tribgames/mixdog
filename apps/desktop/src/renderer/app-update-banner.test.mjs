import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';

import { installTestDom } from './test-support/test-dom.mjs';
import { AppUpdateBanner } from './AppUpdateBanner.tsx';
import { RailUpdateSlot, useRailUpdate } from './RailUpdateSlot.tsx';

const base = { installed: '1.3.2', version: '1.4.0' };

function mount(t, native) {
  const { root, document, window } = installTestDom(t, {
    rootId: 'root',
    expose: ['Event', 'HTMLInputElement', 'HTMLTextAreaElement'],
  });
  if (native) window.mixdogNative = native;
  return { root, document, window };
}

test('android banner follows the native event and drives the bridge', async (t) => {
  let state = { ...base, status: 'available' };
  const calls = [];
  const native = {
    platform: 'android',
    version: '1',
    call: (method, _args) => {
      calls.push(method);
      if (method === 'startAppUpdate') state = { ...base, status: 'downloading', receivedBytes: 1, totalBytes: 2 };
      return Promise.resolve(method === 'openAppUpdateInBrowser' ? true : state);
    },
  };
  const { root, document, window } = mount(t, native);
  await act(async () => root.render(React.createElement(AppUpdateBanner)));
  const banner = document.querySelector('.app-update-banner');
  assert.ok(banner);
  assert.equal(banner.querySelectorAll('.mx-button').length, 1);
  assert.equal(banner.querySelector('.mx-button.is-primary').textContent, 'Update');
  await act(async () => banner.querySelector('.mx-button.is-primary').click());
  assert.ok(calls.includes('startAppUpdate'));
  assert.equal(document.querySelector('.app-update-banner').dataset.kind, 'downloading');
  state = { ...base, status: 'up-to-date' };
  await act(async () => window.dispatchEvent(new window.Event('mixdognativeupdate')));
  assert.equal(document.querySelector('.app-update-banner'), null);
});

function Harness({ desktopState, installDesktop, openSettings }) {
  return React.createElement(RailUpdateSlot, { update: useRailUpdate(desktopState, installDesktop, openSettings) });
}

test('rail slot (desktop): reads the desktop updater', async (t) => {
  const { root, document } = mount(t, undefined);
  const calls = [];
  const opened = [];
  const show = (desktopState) =>
    act(async () =>
      root.render(
        React.createElement(Harness, {
          desktopState,
          installDesktop: () => calls.push('install'),
          openSettings: (s) => opened.push(s),
        })
      )
    );
  const slot = () => document.querySelector('.rail-update-slot');
  for (const status of ['disabled', 'idle', 'checking', 'up-to-date']) {
    await show({ status });
    assert.equal(slot(), null, status);
  }
  await show({ status: 'error', message: 'x' });
  assert.equal(slot(), null);
  await show({ status: 'ready', version: '1.2.7' });
  assert.equal(slot().getAttribute('aria-label'), 'Mixdog v1.2.7 install');
  await act(async () => slot().click());
  assert.deepEqual(calls, ['install']);
  await show({ status: 'downloading', version: '1.2.7', percent: 40 });
  assert.equal(slot().getAttribute('aria-label'), 'Mixdog v1.2.7 downloading 40%');
  await act(async () => slot().click());
  assert.deepEqual(opened, ['update']);
  await show({ status: 'downloading', version: '1.2.7' });
  assert.equal(slot().getAttribute('aria-label'), 'Mixdog v1.2.7 downloading');
});
