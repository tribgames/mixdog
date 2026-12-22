import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';

import React, { act, useState } from 'react';
import { createRoot } from 'react-dom/client';
import { installTestDom } from './test-support/test-dom.mjs';

const { dom } = installTestDom(null, {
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
const { scheduleBrowserForegroundRepaint, watchBrowserForegroundReturns } = await import(
  './browser-foreground-lifecycle.ts'
);
const {
  browserAutoFitZoom,
  browserViewportZoom,
  browserViewportEmulation,
  readBrowserViewportPreset,
  resolveBrowserViewportPreset,
  writeBrowserViewportPreset,
} = await import('./browser-viewport-mode.ts');

test('Browser viewport presets expose responsive fill and exact device frames', () => {
  assert.deepEqual(resolveBrowserViewportPreset('responsive'), {
    id: 'responsive',
    label: 'Desktop · 100%',
    width: null,
    height: null,
    deviceScaleFactor: 1,
    mobile: false,
    touch: false,
    userAgent: null,
  });
  const iphone = resolveBrowserViewportPreset('phone-390');
  assert.deepEqual(
    {
      id: iphone.id,
      label: iphone.label,
      width: iphone.width,
      height: iphone.height,
    },
    {
      id: 'phone-390',
      label: 'Phone · 390×844',
      width: 390,
      height: 844,
    }
  );
  assert.equal(resolveBrowserViewportPreset('unknown').id, 'responsive');
});

test('Retired device-named viewport ids keep their size class', () => {
  assert.equal(resolveBrowserViewportPreset('iphone-14').id, 'phone-390');
  assert.equal(resolveBrowserViewportPreset('pixel-7').id, 'phone-412');
});

test('Browser viewport emulation carries the preset device metrics', () => {
  const iphone = resolveBrowserViewportPreset('phone-390');
  assert.deepEqual(browserViewportEmulation(iphone), {
    width: 390,
    height: 844,
    deviceScaleFactor: 3,
    mobile: true,
    touch: true,
    userAgent: iphone.userAgent,
  });
  assert.match(iphone.userAgent, /iPhone/);
});

test('Browser viewport zoom follows the preset and pane width', () => {
  const iphone = resolveBrowserViewportPreset('phone-390');
  assert.equal(browserAutoFitZoom(720), 0.5);
  assert.equal(browserAutoFitZoom(1440), 1);
  const normal = resolveBrowserViewportPreset('responsive');
  assert.deepEqual(
    [360, 720, 1440].map((width) => browserViewportZoom(normal, width)),
    [1, 1, 1]
  );
  assert.equal(browserViewportZoom(normal, 720, 1.25), 1.25);
  assert.equal(browserViewportZoom(resolveBrowserViewportPreset('fit'), 720), 0.5);
  assert.equal(browserViewportZoom(iphone, 720), 1);
});

test('Browser viewport choice persists per session and fails closed to responsive', () => {
  window.localStorage.clear();
  assert.equal(readBrowserViewportPreset(window.localStorage, 'alpha').id, 'responsive');

  writeBrowserViewportPreset(window.localStorage, 'alpha', 'phone-412');
  assert.equal(readBrowserViewportPreset(window.localStorage, 'alpha').id, 'phone-412');
  assert.equal(readBrowserViewportPreset(window.localStorage, 'beta').id, 'responsive');

  window.localStorage.setItem('mixdog.browser-viewport.v1:alpha', 'invalid-device');
  assert.equal(readBrowserViewportPreset(window.localStorage, 'alpha').id, 'responsive');
});

test('Browser Use refreshes on visible foreground returns and detaches cleanly', () => {
  const returnWindow = new dom.window.EventTarget();
  const returnDocument = new dom.window.EventTarget();
  let visibilityState = 'visible';
  Object.defineProperty(returnDocument, 'visibilityState', {
    configurable: true,
    get: () => visibilityState,
  });
  let reports = 0;
  const dispose = watchBrowserForegroundReturns(returnWindow, returnDocument, () => {
    reports += 1;
  });

  returnWindow.dispatchEvent(new dom.window.Event('focus'));
  returnWindow.dispatchEvent(new dom.window.Event('pageshow'));
  assert.equal(reports, 2);

  visibilityState = 'hidden';
  returnDocument.dispatchEvent(new dom.window.Event('visibilitychange'));
  assert.equal(reports, 2);

  visibilityState = 'visible';
  returnDocument.dispatchEvent(new dom.window.Event('visibilitychange'));
  assert.equal(reports, 3);

  dispose();
  returnWindow.dispatchEvent(new dom.window.Event('focus'));
  assert.equal(reports, 3);
});

test('Browser Use repaints after the foreground dock layout settles', () => {
  let nextFrame = 0;
  const frames = new Map();
  const frameWindow = {
    requestAnimationFrame(callback) {
      nextFrame += 1;
      frames.set(nextFrame, callback);
      return nextFrame;
    },
    cancelAnimationFrame(frame) {
      frames.delete(frame);
    },
  };
  let reports = 0;
  const dispose = scheduleBrowserForegroundRepaint(frameWindow, () => {
    reports += 1;
  });

  const layoutFrame = frames.get(1);
  frames.delete(1);
  layoutFrame(0);
  assert.equal(reports, 0);
  const paintFrame = frames.get(2);
  frames.delete(2);
  paintFrame(0);
  assert.equal(reports, 1);
  dispose();
  assert.equal(frames.size, 0);
});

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

test('over Settings, a failed kind is named with its reason and the kinds that worked are done', async () => {
  const view = renderDialog(
    {
      browserProfileImportSources: async () => [chromeSource({ passwords: true, history: true })],
      onBrowserProfileImportProgress: () => () => {},
      browserProfileImportStart: async (input) => ({
        jobId: input.jobId,
        counts: { passwords: 0, cookies: 0, history: 40 },
        errors: { passwords: 'Elevation was cancelled or failed.', cookies: 'Chrome data decryption failed.' },
      }),
    },
    { layer: 'settings' }
  );
  try {
    await view.render();
    assert.ok(view.host.querySelector('.settings-confirm-layer > [role="dialog"][data-settings-nested-dialog]'));
    await act(async () => view.host.querySelector('.browser-import-admin input').click());
    await act(async () => view.host.querySelector('.browser-import-primary').click());
    assert.deepEqual(failedRows(view.host), ['Saved passwords', 'Cookies']);
    assert.equal(view.host.querySelectorAll('.browser-import-state.is-completed').length, 1);
    assert.match(view.host.querySelector('.browser-import-items').textContent, /40 imported/);
    assert.match(view.host.textContent, /Failed to import: Chrome data decryption failed\./);
    assert.deepEqual(noticeHeadlines(view.host), [
      'Saved passwords could not be imported: Elevation was cancelled or failed.',
      'Cookies could not be imported: Chrome data decryption failed.',
    ]);
  } finally {
    await act(async () => view.root.unmount());
    view.host.remove();
  }
});

test('a paired client is sent to the PC only while a prompt can appear there', async () => {
  for (const [name, mayPrompt, done, expected] of [
    ['a PC that does not tell', undefined, [], true],
    ['both may ask', { passwords: true, cookies: true }, [], true],
    ['the one that may ask is done', { passwords: true, cookies: false }, ['passwords'], false],
    ['the one that may ask failed', { passwords: true, cookies: false }, ['passwords', 'failed'], false],
    ['the one that may ask is still due', { passwords: false, cookies: true }, ['passwords'], true],
    ['nothing asks', { passwords: false, cookies: false }, [], false],
  ]) {
    let progress;
    let jobId;
    let finish;
    const view = renderDialog({
      remoteBrowserStream: async () => {},
      browserProfileImportSources: async () => [{ ...chromeSource({ passwords: true, history: true }), mayPrompt }],
      onBrowserProfileImportProgress: (listener) => {
        progress = listener;
        return () => {};
      },
      browserProfileImportStart: (input) => {
        jobId = input.jobId;
        return new Promise((resolve) => (finish = resolve));
      },
    });
    const said = () => view.host.querySelector('[role="status"]')?.textContent ?? '';
    try {
      await view.render();
      await act(async () => view.host.querySelector('.browser-import-admin input').click());
      assert.equal(said(), '', name);
      await act(async () => view.host.querySelector('.browser-import-primary').click());
      const [item, state = 'completed'] = done;
      if (item) await act(async () => progress({ jobId, item, state, count: 1 }));
      assert.equal(said(), expected ? 'Approve it in the confirmation prompt on the PC.' : '', name);
      await act(async () => finish({ jobId, counts: { passwords: 1, cookies: 1, history: 1 }, errors: {} }));
      assert.equal(said(), '', name);
    } finally {
      await act(async () => view.root.unmount());
      view.host.remove();
    }
  }
});

test("a kind this build cannot import says why in the UI's language", async () => {
  const { default: i18n } = await import('./i18n.ts');
  const ko = JSON.parse(readFileSync(new URL('./locales/ko.json', import.meta.url), 'utf8'));
  i18n.addResourceBundle('ko', 'translation', ko);
  await i18n.changeLanguage('ko');
  const view = renderDialog({
    browserProfileImportSources: async () => [chromeSource({ passwords: false, cookies: false, history: true })],
    onBrowserProfileImportProgress: () => () => {},
  });
  try {
    await view.render();
    const reasons = [...view.host.querySelectorAll('.browser-import-item.is-disabled small')].map(
      (node) => node.textContent
    );
    assert.deepEqual(reasons, [
      ko['This build cannot import saved passwords.'],
      ko['This build cannot import cookies.'],
    ]);
  } finally {
    await act(async () => view.root.unmount());
    view.host.remove();
    await i18n.changeLanguage('en');
  }
});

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
    await act(async () => view.host.querySelector('.browser-import-primary').click());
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
    const importButton = document.querySelector('.browser-import-primary');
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
    await act(async () => document.querySelector('.browser-import-primary').click());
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

test('the dialog preselects the bound profile, else the one Chrome used last, else the first', async () => {
  const profiles = ['Default', 'Profile 1', 'Profile 2'].map((id) => ({ id, name: id }));
  const preselected = async (lastUsedProfileId, status) => {
    const view = renderDialog({
      browserProfileImportSources: async () => [{ ...chromeSource(), profiles, lastUsedProfileId }],
      browserCookieAutoImportStatus: status,
      onBrowserProfileImportProgress: () => () => {},
    });
    try {
      await view.render();
      return view.host.querySelector('.browser-import-source select').value.split('\u0000')[1];
    } finally {
      await act(async () => view.root.unmount());
      view.host.remove();
    }
  };
  const bound = (profileId) => async () => ({ profileId });
  assert.equal(await preselected('Profile 1', bound('Profile 2')), 'Profile 2');
  assert.equal(await preselected('Profile 1', bound('')), 'Profile 1');
  assert.equal(await preselected('Profile 1', bound('Deleted')), 'Profile 1');
  const unavailable = async () => {
    throw new Error('Automatic cookie import is unavailable on this system.');
  };
  assert.equal(await preselected('Profile 1', unavailable), 'Profile 1');
  assert.equal(await preselected(undefined, undefined), 'Default');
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
    await act(async () => document.querySelector('.browser-import-primary').click());
    assert.match(view.host.textContent, /Some data could not be imported/);
    assert.match(view.host.querySelector('.browser-import-items').textContent, /12 imported/);
    assert.equal(view.host.querySelectorAll('.browser-import-state.is-failed').length, 1);
    assert.match(view.host.textContent, /2 decryption failures/);
    assert.equal(view.host.querySelector('.browser-import-primary').textContent, 'Retry');
  } finally {
    await act(async () => view.root.unmount());
    view.host.remove();
  }
});

test('import dialog starts only one job when submit is activated twice', async () => {
  let starts = 0;
  let finish;
  const view = renderDialog({
    browserProfileImportSources: async () => [chromeSource({ cookies: false, history: true })],
    onBrowserProfileImportProgress: () => () => {},
    browserProfileImportStart: async (input) => {
      starts += 1;
      return await new Promise((resolve) => {
        finish = () =>
          resolve({
            jobId: input.jobId,
            counts: { passwords: 0, cookies: 0, history: 1 },
            errors: {},
          });
      });
    },
  });

  try {
    await view.render();
    const importButton = document.querySelector('.browser-import-primary');
    assert.ok(importButton);
    await act(async () => {
      importButton.click();
      importButton.click();
    });
    assert.equal(starts, 1);
    await act(async () => finish());
  } finally {
    await act(async () => view.root.unmount());
    view.host.remove();
  }
});

test('import dialog closes with Escape and restores the trigger focus', async () => {
  window.mixdogDesktop = {
    browserProfileImportSources: async () => [chromeSource({ cookies: false, history: true })],
    onBrowserProfileImportProgress: () => () => {},
  };
  const host = document.createElement('main');
  document.body.append(host);
  const root = createRoot(host);

  function Harness() {
    const [open, setOpen] = useState(false);
    return React.createElement(
      React.Fragment,
      null,
      React.createElement(
        'button',
        {
          id: 'import-trigger',
          type: 'button',
          onClick: () => setOpen(true),
        },
        '열기'
      ),
      React.createElement(BrowserImportDialog, {
        open,
        onClose: () => setOpen(false),
      })
    );
  }

  try {
    await act(async () => root.render(React.createElement(Harness)));
    const trigger = document.querySelector('#import-trigger');
    trigger.focus();
    await act(async () => trigger.click());
    assert.ok(document.querySelector('[role="dialog"]'));
    assert.match(document.querySelector('[role="dialog"]').textContent, /This build cannot import cookies\./);

    await act(async () => {
      document.dispatchEvent(
        new window.KeyboardEvent('keydown', {
          key: 'Escape',
          bubbles: true,
          cancelable: true,
        })
      );
    });
    assert.equal(document.querySelector('[role="dialog"]'), null);
    assert.equal(document.activeElement, trigger);
  } finally {
    await act(async () => root.unmount());
    host.remove();
  }
});
