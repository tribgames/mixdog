import assert from 'node:assert/strict';
import test from 'node:test';

import React, { act } from 'react';
import { createRoot } from 'react-dom/client';
import { installTestDom } from './test-support/test-dom.mjs';

installTestDom(null, {
  html: '<!doctype html><html><body></body></html>',
  jsdom: {
    url: 'https://mixdog.test/',
  },
  expose: ['HTMLElement', 'KeyboardEvent', 'navigator'],
});
window.requestAnimationFrame = (callback) => window.setTimeout(callback, 0);
window.cancelAnimationFrame = (handle) => window.clearTimeout(handle);
window.HTMLElement.prototype.attachEvent = () => {};
window.HTMLElement.prototype.detachEvent = () => {};

const { BrowserImportDialog } = await import('./BrowserImportDialog.tsx');

function chromeSource({ passwords = false, cookies = true, history = false } = {}) {
  return {
    id: 'chrome',
    name: 'Google Chrome',
    profiles: [{ id: 'Default', name: '길동', accountEmail: 'owner@example.test' }],
    supports: { passwords, cookies, history },
    supportReasons: {
      ...(!passwords ? { passwords: 'password-importer-missing' } : {}),
      ...(!cookies ? { cookies: 'cookie-importer-missing' } : {}),
    },
  };
}

function renderDialog(api, props = {}) {
  const host = document.createElement('main');
  document.body.append(host);
  const root = createRoot(host);
  window.mixdogDesktop = api;
  return {
    host,
    root,
    render: (open = true, onClose = () => {}) =>
      act(async () => {
        root.render(React.createElement(BrowserImportDialog, { open, onClose, ...props }));
      }),
  };
}

const noticeHeadlines = (host) =>
  [...host.querySelectorAll('.error-notice-copy > span')].map((node) => node.textContent);

const failedRows = (host) =>
  [...host.querySelectorAll('.browser-import-item')]
    .filter((row) => row.querySelector('.browser-import-state.is-failed'))
    .map((row) => row.querySelector('strong').textContent);

test('a refused import keeps the kinds that reported done and fails the rest with the reason', async () => {
  let progress;
  const view = renderDialog({
    browserProfileImportSources: async () => [chromeSource({ history: true })],
    onBrowserProfileImportProgress: (listener) => {
      progress = listener;
      return () => {};
    },
    browserProfileImportStart: async (input) => {
      progress({ jobId: input.jobId, item: 'history', state: 'completed', count: 5 });
      throw new Error("Error invoking remote method 'mixdog:browser-profile-import-start': Error: Importer stopped.");
    },
  });
  try {
    await view.render();
    await act(async () => view.host.querySelector('.browser-import-admin input').click());
    await act(async () => view.host.querySelector('.browser-import-dialog .is-primary').click());
    assert.deepEqual(failedRows(view.host), ['Cookies']);
    assert.match(view.host.querySelector('.browser-import-items').textContent, /5 imported/);
    assert.match(view.host.textContent, /Failed to import: Importer stopped\./);
    assert.doesNotMatch(view.host.querySelector('.browser-import-items').textContent, /invoking remote method/);
    assert.deepEqual(noticeHeadlines(view.host), ['Cookies could not be imported: Importer stopped.']);
  } finally {
    await act(async () => view.root.unmount());
    view.host.remove();
  }
});

test('cookie-only import exposes approval and sends only the selected data', async () => {
  let request;
  const view = renderDialog({
    browserProfileImportSources: async () => [chromeSource()],
    onBrowserProfileImportProgress: () => () => {},
    browserProfileImportStart: async (input) => {
      request = input;
      return {
        jobId: input.jobId,
        counts: { passwords: 0, cookies: 1, history: 0 },
        errors: {},
      };
    },
  });

  try {
    await view.render();
    const approval = document.querySelector('.browser-import-admin input');
    const importButton = document.querySelector('.browser-import-dialog .is-primary');
    assert.ok(approval, 'cookie import must expose administrator approval');
    assert.ok(importButton);
    assert.equal(importButton.disabled, true);

    await act(async () => approval.click());
    assert.equal(importButton.disabled, false);
    await act(async () => importButton.click());

    assert.deepEqual(request.items, ['cookies']);
    assert.equal(request.administratorApproved, true);
    assert.match(document.querySelector('[role="dialog"]').textContent, /Browser data imported/);
    assert.match(document.querySelector('[role="note"]').textContent, /does not verify sign-in/);
    assert.match(document.querySelector('.browser-import-items').textContent, /1 imported/);
    assert.equal(document.querySelectorAll('.browser-import-state.is-failed').length, 0);
  } finally {
    await act(async () => view.root.unmount());
    view.host.remove();
  }
});

test('cookies the built-in browser could not store are counted beside the ones imported', async () => {
  const view = renderDialog({
    browserProfileImportSources: async () => [chromeSource()],
    onBrowserProfileImportProgress: () => () => {},
    browserProfileImportStart: async (input) => ({
      jobId: input.jobId,
      counts: { passwords: 0, cookies: 30, history: 0 },
      skipped: { cookies: 1_234 },
      errors: {},
    }),
  });
  try {
    await view.render();
    await act(async () => document.querySelector('.browser-import-admin input').click());
    await act(async () => document.querySelector('.browser-import-dialog .is-primary').click());
    assert.match(
      view.host.querySelector('.browser-import-items').textContent,
      /30 imported · 1,234 cookies could not be imported/
    );
    assert.equal(view.host.querySelectorAll('.browser-import-state.is-completed').length, 1);
  } finally {
    await act(async () => view.root.unmount());
    view.host.remove();
  }
});

test('partial cookie import shows the returned count and failure even without progress events', async () => {
  const view = renderDialog({
    browserProfileImportSources: async () => [chromeSource()],
    onBrowserProfileImportProgress: () => () => {},
    browserProfileImportStart: async (input) => ({
      jobId: input.jobId,
      counts: { passwords: 0, cookies: 12, history: 0 },
      errors: { cookies: 'Cookie import incomplete: 12 imported, 2 decryption failures.' },
    }),
  });
  try {
    await view.render();
    await act(async () => document.querySelector('.browser-import-admin input').click());
    await act(async () => document.querySelector('.browser-import-dialog .is-primary').click());
    assert.match(view.host.textContent, /Some data could not be imported/);
    assert.match(view.host.querySelector('.browser-import-items').textContent, /12 imported/);
    assert.equal(view.host.querySelectorAll('.browser-import-state.is-failed').length, 1);
    assert.match(view.host.textContent, /2 decryption failures/);
    assert.equal(view.host.querySelector('.browser-import-dialog .is-primary').textContent, 'Retry');
  } finally {
    await act(async () => view.root.unmount());
    view.host.remove();
  }
});
