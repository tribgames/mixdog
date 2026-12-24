import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import { installTestDom } from '../test-support/test-dom.mjs';

function api() {
  return {
    async readCapabilities(requests) {
      return requests.map(() => ({ ok: true, value: null }));
    },
    async invokeCapability() {
      return { value: null, snapshot: null };
    },
    async listProviderModels() {
      return [];
    },
    async getSnapshot() {
      return null;
    },
    async getUpdaterState() {
      return { status: 'idle' };
    },
    async checkForDesktopUpdate() {
      return { status: 'idle' };
    },
    subscribeState: () => () => {},
    subscribeUpdaterState: () => () => {},
  };
}

const PHONE = { userAgent: 'Mozilla/5.0 (Linux; Android 16) Mobile', platform: 'Linux', maxTouchPoints: 5 };

async function renderSettings(t, { remote, phone = false, ssh = false, initialSection = null }) {
  const { root, document, window } = installTestDom(t, {
    rootId: 'root',
    expose: ['HTMLElement', 'Node', 'Element', 'KeyboardEvent', 'MutationObserver'],
    globals: phone ? { navigator: PHONE } : {},
  });
  if (remote) {
    window.mixdogRemoteServer = 'relay';
    window.mixdogRemoteWindow = { hostId: 'a', hostName: 'Home PC' };
    window.mixdogRemoteWindowSwitcher = {
      listHosts: () => Promise.resolve([{ id: 'a', name: 'Home PC', online: true, lastConnectedAt: 1, current: true }]),
      openHost: () => Promise.resolve(true),
      manageConnections: () => Promise.resolve(true),
    };
  }
  const desktop = api();
  if (ssh) window.mixdogDesktop = { ...desktop, connection: { id: 'server', kind: 'ssh', name: 'Server' } };
  const { SettingsView } = await import('./SettingsView');
  await act(async () =>
    root.render(React.createElement(SettingsView, { api: desktop, open: true, initialSection, onClose: () => {} }))
  );
  return document;
}

const railLabels = (document) =>
  [...document.querySelectorAll('.mixdog-settings__rail-group button')].map((button) =>
    button.getAttribute('aria-label')
  );

test('remote settings: This device group holds Theme, Display and Composer, the PC group holds the rest, pages carry a where badge', async (t) => {
  const document = await renderSettings(t, { remote: true });
  const groups = [...document.querySelectorAll('.mixdog-settings__rail-group')];
  assert.equal(groups.length, 2);
  assert.match(groups[0].querySelector('.mixdog-settings__rail-group-label').textContent, /This device/);
  assert.deepEqual(
    [...groups[0].querySelectorAll('button')].map((button) => button.getAttribute('aria-label')),
    // Theme, skin, fonts, color themes and the composer's layout are stored per device (localStorage).
    ['Theme', 'Display', 'Composer']
  );
  assert.match(groups[1].querySelector('.mixdog-settings__rail-group-label').textContent, /Home PC/);
  assert.ok(railLabels(document).includes('General'));
  assert.ok(railLabels(document).includes('Notifications'));
  // General (a PC page): badge names the PC and the device-local settings are gone.
  assert.match(document.querySelector('.mixdog-settings__where').textContent, /Home PC/);
  assert.equal(document.querySelector('.mixdog-settings__where').dataset.settingsWhere, 'pc');
  assert.equal(document.body.textContent.includes('Display language'), false);
  assert.equal(
    document.body.textContent.includes('Confirm question answers'),
    false,
    'a device-local toggle stays off the PC page'
  );
  await act(async () => groups[0].querySelector('button[aria-label="Display"]').click());
  assert.equal(document.querySelector('#mixdog-settings-title').textContent, 'Display');
  assert.equal(document.querySelector('.mixdog-settings__where').dataset.settingsWhere, 'device');
  assert.match(document.querySelector('.mixdog-settings__where').textContent, /This device/);
  for (const title of [
    'Display language',
    'Link preview',
    'Side panels',
    'Confirm question answers',
    'Suggest the next message',
  ]) {
    assert.ok(document.body.textContent.includes(title), title);
  }
});

test('main PC settings: one nav in five headed sections, no badge, display settings on the Display page', async (t) => {
  const document = await renderSettings(t, { remote: false });
  assert.equal(document.querySelectorAll('.mixdog-settings__rail-group').length, 1);
  assert.equal(document.querySelector('.mixdog-settings__rail-group-label'), null);
  assert.deepEqual(
    [...document.querySelectorAll('.mixdog-settings__rail-section')].map((node) => node.textContent),
    ['Basics', 'AI behavior', 'Integrations', 'Support', 'Harness configuration']
  );
  assert.equal(document.querySelector('.mixdog-settings__where'), null);
  assert.ok(railLabels(document).includes('Notifications'));
  assert.equal(document.body.textContent.includes('Display language'), false, 'General no longer holds it');
  for (const title of ['Confirm question answers', 'Suggest the next message']) {
    assert.ok(document.body.textContent.includes(title), `General holds ${title}`);
  }
  await act(async () => document.querySelector('.mixdog-settings__rail-group button[aria-label="Display"]').click());
  assert.equal(document.querySelector('#mixdog-settings-title').textContent, 'Display');
  for (const title of ['Display language', 'Side panels', 'Link preview', 'Expand tool activity']) {
    assert.ok(document.body.textContent.includes(title), title);
  }
  assert.deepEqual(
    [...document.querySelectorAll('.settings-group > header h3')].map((node) => node.textContent),
    ['Language and time', 'Windows and panels', 'Tool activity']
  );
  assert.equal(document.body.textContent.includes('Composer style'), false, 'the composer has a page of its own');
  assert.equal(document.body.textContent.includes('Confirm question answers'), false, 'Display no longer holds it');
  const { setToolActivityExpansion, storedToolActivityExpansion } = await import('../tool-activity-expansion.ts');
  const previousExpansion = storedToolActivityExpansion();
  try {
    await act(async () => document.querySelector('button[role="combobox"][aria-label="Expand tool activity"]').click());
    const commandsOption = [...document.querySelectorAll('[role="option"]')].find((node) =>
      node.textContent.includes('Commands and edits')
    );
    await act(async () => commandsOption.click());
    assert.equal(storedToolActivityExpansion(), 'commands');
  } finally {
    await act(async () => setToolActivityExpansion(previousExpansion));
  }
});

test('Credits is listed directly above About and titles its page without the catalog prefix', async (t) => {
  const document = await renderSettings(t, { remote: false });
  const labels = railLabels(document);
  assert.equal(labels.indexOf('Credits'), labels.indexOf('About') - 1);
  const row = document.querySelector('[data-settings-category="credits"]');
  assert.ok(row.querySelector('svg.lucide-users'));
  await act(async () => row.click());
  assert.equal(document.querySelector('#mixdog-settings-title').textContent, 'Credits');
  assert.deepEqual(
    [...document.querySelectorAll('.settings-group > header h3')].map((node) => node.textContent),
    ['Sponsors', 'Contributors']
  );
});

test('the PC arranges its composer on a page of its own; a phone keeps the composer styles on Display', async (t) => {
  const open = (document, page) =>
    act(async () => document.querySelector(`.mixdog-settings__rail-group button[aria-label="${page}"]`).click());
  await t.test('PC', async (t) => {
    const document = await renderSettings(t, { remote: false });
    await open(document, 'Composer');
    assert.equal(document.querySelector('#mixdog-settings-title').textContent, 'Composer');
    assert.ok(document.querySelector('.composer-studio'));
  });
  await t.test('phone', async (t) => {
    const document = await renderSettings(t, { remote: true, phone: true });
    assert.equal(railLabels(document).includes('Composer'), false);
    await open(document, 'Display');
    assert.equal(document.querySelector('#mixdog-settings-title').textContent, 'Display');
    assert.ok(document.body.textContent.includes('Composer style'));
  });
});

test('SSH settings hide Notifications and redirect a direct request to General', async (t) => {
  const document = await renderSettings(t, { remote: false, ssh: true, initialSection: 'notifications' });
  assert.equal(railLabels(document).includes('Notifications'), false);
  assert.equal(document.querySelector('#mixdog-settings-title').textContent, 'General');
});
