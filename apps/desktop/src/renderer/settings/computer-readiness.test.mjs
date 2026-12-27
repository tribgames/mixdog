import assert from 'node:assert/strict';
import test from 'node:test';

import React, { act } from 'react';
import { installTestDom } from '../test-support/test-dom.mjs';

const { dom } = installTestDom(null, {
  html: '<!doctype html><html><body></body></html>',
  expose: ['HTMLElement', 'Event'],
  actEnvironment: false,
});
globalThis.React = React;
Object.defineProperty(globalThis, 'navigator', { configurable: true, value: dom.window.navigator });
globalThis.IS_REACT_ACT_ENVIRONMENT = true;
window.HTMLElement.prototype.attachEvent = () => {};
window.HTMLElement.prototype.detachEvent = () => {};
window.matchMedia = () => ({ matches: false, addEventListener() {}, removeEventListener() {} });

const { createRoot } = await import('react-dom/client');
const { computerReadinessBlocking, computerReadinessRows } = await import(
  './computer-readiness.ts'
);
const { ComputerReadinessSection, useComputerReadiness } = await import(
  './computer-readiness-section.tsx'
);

const ready = { state: 'ready' };
const linux = (capabilities = {}, extra = {}) => ({
  platform: 'linux',
  screen_capture: 'ready',
  accessibility: 'ready',
  input: 'ready',
  linux: {
    session: 'wayland',
    desktop: 'gnome',
    capabilities: {
      capture: ready,
      windows: ready,
      accessibility: ready,
      semanticActions: ready,
      pointer: ready,
      keyboard: ready,
      clipboard: ready,
      ocr: ready,
      ...capabilities,
    },
    ...extra,
  },
});
const rowsOf = (readiness) => computerReadinessRows(readiness);

const windows = (pcAccess) => ({
  platform: 'win32',
  screen_capture: 'not_required_on_windows',
  accessibility: 'not_required_on_windows',
  input: 'target_integrity_dependent',
  ...(pcAccess ? { pcAccess: { state: pcAccess } } : {}),
});

test('the PC access row’s Approve runs one approval, refreshes, and says so when it failed', async (t) => {
  const reads = [windows('outdated'), windows('needs-enroll'), windows('needs-enroll'), windows('ready')];
  let reading = 0;
  const answers = [{ outcome: 'done' }, { outcome: 'failed', detail: 'ENGLISH DIAGNOSTIC' }];
  const approvals = [];
  const api = {
    computerReadiness: async () => reads[Math.min(reading++, reads.length - 1)],
    approvePcAccess: async () => {
      approvals.push(true);
      return answers[approvals.length - 1];
    },
  };
  const host = document.createElement('main');
  document.body.append(host);
  const root = createRoot(host);
  t.after(async () => {
    await act(async () => root.unmount());
    host.remove();
  });
  await act(async () => root.render(React.createElement(Harness, { api })));
  await act(async () => {});
  const button = () => host.querySelector('[data-readiness-row="pc-access"] button');
  assert.equal(button().textContent, 'Approve');

  await act(async () => button().click());
  assert.equal(approvals.length, 1);
  assert.equal(button().textContent, 'Approve new phone', 'the read after it shows the next step');

  await act(async () => button().click());
  assert.equal(approvals.length, 2);
  assert.match(host.textContent, /PC access could not be set up\./);
  assert.doesNotMatch(host.textContent, /ENGLISH DIAGNOSTIC/);
  // Every phone enrolled (the phone's own password enroll): the section goes.
  await act(async () => {
    window.dispatchEvent(new window.Event('focus'));
  });
  assert.equal(host.querySelector('[data-computer-readiness]'), null);
});

test('while the PC access prompt is open the row says so and Approve cannot queue another', async (t) => {
  let answer;
  const approvals = [];
  const api = {
    computerReadiness: async () => windows('outdated'),
    approvePcAccess: () => {
      approvals.push(true);
      return new Promise((resolve) => {
        answer = resolve;
      });
    },
  };
  const host = document.createElement('main');
  document.body.append(host);
  const root = createRoot(host);
  t.after(async () => {
    await act(async () => root.unmount());
    host.remove();
  });
  await act(async () => root.render(React.createElement(Harness, { api })));
  await act(async () => {});
  const button = () => host.querySelector('[data-readiness-row="pc-access"] button');
  await act(async () => button().click());
  assert.match(
    host.textContent,
    /PC access is waiting for the administrator prompt\. Approve it on this PC to continue\./
  );
  assert.equal(button().disabled, true);
  await act(async () => button().click());
  assert.equal(approvals.length, 1, 'a second press launches nothing');

  await act(async () => answer({ outcome: 'done' }));
  assert.doesNotMatch(host.textContent, /waiting for the administrator prompt/);
  assert.equal(button().disabled, false);
});

test('macOS maps each missing grant to a row that opens its System Settings pane', () => {
  const mac = (screen_capture, accessibility) => ({
    platform: 'darwin',
    screen_capture,
    accessibility,
    input: 'accessibility_dependent',
  });
  assert.deepEqual(rowsOf(mac('granted', 'granted')), []);
  const rows = rowsOf(mac('denied', 'not-determined'));
  assert.deepEqual(
    rows.map((row) => [row.id, row.title, row.status, row.action]),
    [
      ['screen', 'Screen Recording', 'Allow needed', { kind: 'open_settings', label: 'Open settings', pane: 'screen' }],
      [
        'accessibility',
        'Accessibility',
        'Allow needed',
        { kind: 'open_settings', label: 'Open settings', pane: 'accessibility' },
      ],
    ]
  );
  assert.equal(rowsOf(mac('restricted', 'granted')).length, 1);
  assert.equal(computerReadinessBlocking(rows), true);
});

function Harness({ api }) {
  const readiness = useComputerReadiness(api, false);
  return React.createElement(ComputerReadinessSection, { rows: readiness.rows, api, refresh: readiness.refresh });
}

test('the section lists rows, runs actions, and disappears by itself on the next read', async (t) => {
  const reads = [
    linux({
      pointer: { state: 'needs_setup', fix: 'allow_input' },
      keyboard: { state: 'needs_setup', fix: 'allow_input' },
      clipboard: { state: 'needs_setup', fix: 'install_package', package: 'wl-clipboard', optional: true },
    }),
    linux({
      pointer: { state: 'needs_setup', fix: 'allow_input' },
      keyboard: { state: 'needs_setup', fix: 'allow_input' },
      clipboard: { state: 'needs_setup', fix: 'install_package', package: 'wl-clipboard', optional: true },
    }),
    // The grant went through; only the optional add-on is left, so the section goes.
    linux({ clipboard: { state: 'needs_setup', fix: 'install_package', package: 'wl-clipboard', optional: true } }),
  ];
  let reading = 0;
  const allowed = [];
  const api = {
    computerReadiness: async () => reads[Math.min(reading++, reads.length - 1)],
    requestLinuxInputAccess: async () => {
      allowed.push(true);
      return { ok: false, reason: 'failed' };
    },
  };
  const host = document.createElement('main');
  document.body.append(host);
  const root = createRoot(host);
  t.after(async () => {
    await act(async () => root.unmount());
    host.remove();
  });
  await act(async () => root.render(React.createElement(Harness, { api })));
  await act(async () => {});

  const section = host.querySelector('[data-computer-readiness]');
  assert.ok(section);
  assert.match(section.textContent, /Readiness/);
  assert.deepEqual(
    [...section.querySelectorAll('[data-readiness-row]')].map((row) => row.getAttribute('data-readiness-row')),
    ['input', 'clipboard']
  );
  const clipboard = section.querySelector('[data-readiness-row="clipboard"]');
  assert.equal(clipboard.getAttribute('data-tone'), 'muted');
  assert.equal(clipboard.querySelector('.mx-chip').textContent, 'Optional add-on');

  // A failed grant shows the message and the row stays.
  await act(async () => section.querySelector('[data-readiness-row="input"] button').click());
  assert.deepEqual(allowed, [true]);
  assert.match(host.textContent, /Mouse and keyboard access could not be allowed\./);
  assert.ok(host.querySelector('[data-readiness-row="input"]'));

  // How to install opens a note with the package command.
  await act(async () => host.querySelector('[data-readiness-row="clipboard"] button').click());
  assert.match(host.textContent, /sudo apt install wl-clipboard/);

  // Coming back to the window re-reads; with only the optional add-on left the whole section is gone.
  await act(async () => {
    window.dispatchEvent(new window.Event('focus'));
  });
  assert.equal(host.querySelector('[data-computer-readiness]'), null);
});
