import test from 'node:test';
import assert from 'node:assert/strict';
import React, { act } from 'react';
import { createRoot } from 'react-dom/client';
import { installTestDom } from '../test-support/test-dom.mjs';

const { window, document } = installTestDom(null, {
  expose: ['navigator', 'Element', 'HTMLElement', 'Node', 'Event', 'CustomEvent', 'KeyboardEvent', 'MutationObserver'],
  globals: {
    ResizeObserver: class {
      observe() {}
      disconnect() {}
    },
  },
});
window.matchMedia ??= () => ({ matches: false, addEventListener() {}, removeEventListener() {} });
window.Element.prototype.scrollTo ??= () => {};

const notesOf = (version) => `## v${version} - 2026-10-12

<!-- release banner
title: Your own composer
text: Drag buttons and info to where you want them.
open: settings:composer

title: Windows of their own
text: Drag a terminal out of the window.
-->
### New

- Notes of the release.
`;
const VERSIONS = ['7.6.0', '7.5.0', '7.4.0', '7.3.0', '7.2.0', '7.1.0'];
const CHANGELOG = VERSIONS.map(notesOf).join('\n');
// The page's record; a test runs as the version it sets there, since one that was closed stays closed.
const page = {
  version: '',
  changelog: { en: `data:text/javascript,${encodeURIComponent(`export default ${JSON.stringify(CHANGELOG)};`)}` },
  pictures: { 'release-default.png': 'assets/changelog/release-default.png' },
};
globalThis.mixdogAppMeta = page;
const { announceDrawerDismiss } = await import('../drawer-intent.ts');
const { acquireTitleBarDim } = await import('../titlebar-dim.ts');
const { STARTER_GUIDE_STORAGE_KEY } = await import('../starter-guide-gate.ts');
const { SEEN_VERSION_KEY } = await import('../settings/whats-new.ts');
const { settingsViewModule } = await import('../app-shell-components.tsx');
const { AppSidebarDrawer } = await import('./AppSidebarDrawer.tsx');
settingsViewModule.load = async () => ({});

test.after(() => window.close());

const one = (selector) => document.querySelector(selector);
const click = (selector) => act(async () => one(selector).click());
const until = async (ready, what) => {
  for (let i = 0; i < 400 && !ready(); i += 1) await act(async () => new Promise((resolve) => setTimeout(resolve, 5)));
  assert.ok(ready(), what);
};

/** One launch after the update from 7.0.0, the drawer kept in state as the shell keeps it. */
async function launch(t, version, { panelOpen = true } = {}) {
  page.version = version;
  window.localStorage.setItem(SEEN_VERSION_KEY, '7.0.0');
  window.localStorage.setItem(STARTER_GUIDE_STORAGE_KEY, '{"closed":true}');
  const calls = [];
  const app = {};
  function Shell() {
    const [sidebarOpen, setSidebarOpen] = React.useState(panelOpen);
    const [settingsOpen, setSettingsOpen] = React.useState(false);
    const [shownKey, setShownKey] = React.useState('session:a');
    Object.assign(app, { setSettingsOpen, setShownKey });
    return React.createElement(AppSidebarDrawer, {
      sidebarOpen,
      sidebarMotion: 'instant',
      shownKey,
      openSidebar: () => setSidebarOpen(true),
      applySidebarOpen: setSidebarOpen,
      settingsOpen,
      setSettingsOpen,
      onboardingActive: false,
      closeSidebarForNavigation() {},
      openSettings: (section) => {
        calls.push(['settings', section ?? 'general']);
        setSettingsOpen(true);
      },
      updaterState: { status: 'idle' },
      openDesktopUpdate() {},
      focusComposer: () => calls.push('composer'),
      setCommandSurface() {},
      workbenchSideLayout: { layout: { left: [['sessions']], right: [] } },
      sideViewDescriptors: new Map([['sessions', { id: 'sessions', label: 'Sessions', icon: () => null }]]),
      activeSideViews: { left: 'sessions', right: null },
      selectWorkbenchSideView() {},
      renderWorkbenchSideView: () => null,
      sidebarDiff: null,
      closeSidebarDiff() {},
      openFileTab() {},
      mountedSidebarPanels: new Set(),
    });
  }
  const container = document.createElement('div');
  document.body.append(container);
  const root = createRoot(container);
  t.after(async () => {
    await act(async () => root.unmount());
    container.remove();
  });
  await act(async () => root.render(React.createElement(Shell)));
  await until(() => one('.release-banner'), 'the banner is up');
  return {
    calls,
    setSettingsOpen: (open) => act(async () => app.setSettingsOpen(open)),
    showSession: (id) => act(async () => app.setShownKey(`session:${id}`)),
  };
}
const seen = () => window.localStorage.getItem(SEEN_VERSION_KEY);

test('while the panel is closed the rail’s mark opens it at the banner', async (t) => {
  await launch(t, '7.1.0', { panelOpen: false });
  const mark = one('.activity-rail > .rail-update-slot[data-kind="news"]');
  assert.equal(mark.getAttribute('aria-label'), 'What’s new in v7.1.0');
  assert.equal(one('.workbench-side-panel').hidden, true);
  assert.equal(document.activeElement, document.body, 'the news takes no focus');
  await act(async () => mark.click());
  assert.equal(one('.workbench-side-panel').hidden, false);
  assert.equal(one('.rail-update-slot'), null);
  assert.equal(document.activeElement, one('.release-banner-notes'));
  assert.equal(seen(), '7.0.0', 'looking at it is not closing it');
});

test('nothing covers the conversation: the banner stands in the left panel and no dialog opens', async (t) => {
  await launch(t, '7.2.0');
  assert.ok(one('.workbench-side-panel[data-side="left"] .release-banner'));
  assert.equal(one('[role="dialog"]'), null);
  assert.equal(one('.rail-update-slot'), null);
});

test('the notes open with every item’s picture, and closing them hands the keyboard to the composer', async (t) => {
  const { calls } = await launch(t, '7.3.0');
  await click('.release-banner-notes');
  await until(() => one('[role="dialog"]'), 'the notes are open');
  assert.equal(one('.release-banner'), null);
  assert.equal(seen(), '7.3.0');
  const dialog = one('[role="dialog"]');
  assert.deepEqual(
    [...dialog.querySelectorAll('.release-item')].map((item) => [
      item.querySelector('b').textContent,
      Boolean(item.querySelector('img')),
    ]),
    [
      ['Your own composer', true],
      ['Windows of their own', true],
    ]
  );
  assert.match(dialog.textContent, /Notes of the release\./);
  assert.doesNotMatch(dialog.textContent, /release banner/);
  assert.deepEqual(calls, []);
  await act(async () =>
    document.activeElement.dispatchEvent(new window.KeyboardEvent('keydown', { key: 'Escape', bubbles: true }))
  );
  assert.equal(one('[role="dialog"]'), null);
  assert.deepEqual(calls, ['composer']);
});

test('the shortcut opens its settings page, and leaving that hands the keyboard to the composer', async (t) => {
  const { calls, setSettingsOpen } = await launch(t, '7.4.0');
  await click('.release-banner-actions > .is-primary');
  assert.deepEqual(calls, [['settings', 'composer']]);
  assert.equal(one('.release-banner'), null);
  assert.equal(seen(), '7.4.0');
  await setSettingsOpen(false);
  assert.deepEqual(calls.slice(1), ['composer']);
  await setSettingsOpen(true);
  await setSettingsOpen(false);
  assert.equal(calls.length, 2, 'only the opening the banner asked for');
});
/** The notes' own load, waited for as the click waits for it, and the renders after it. */
const notesLoaded = async () => {
  await act(async () => {
    const { prepareWhatsNew } = await import('../settings/whats-new-dialog.tsx');
    await prepareWhatsNew({ version: `v${page.version}`, date: '', body: notesOf(page.version), items: [] });
    for (let i = 0; i < 5; i += 1) await new Promise((resolve) => setTimeout(resolve, 0));
  });
};

test('notes still loading when the banner is closed do not open', async (t) => {
  await launch(t, '7.5.0');
  await act(async () => {
    one('.release-banner-notes').click();
    one('.release-banner-close').click();
  });
  await notesLoaded();
  assert.equal(one('[role="dialog"]'), null);
  assert.equal(seen(), '7.5.0');
});

test('notes still loading when the user goes elsewhere do not open, and the banner stays', async (t) => {
  const { showSession, calls, setSettingsOpen } = await launch(t, '7.6.0');
  const elsewhere = {
    'another conversation': () => showSession('b'),
    'a view of the rail': () => click('.activity-rail [data-side-view]'),
    'the panel dismissed': () => act(async () => announceDrawerDismiss()),
    'another dialog': () => act(async () => acquireTitleBarDim()()),
    Settings: () => click('.sidebar-settings-button'),
  };
  for (const [name, go] of Object.entries(elsewhere)) {
    act(() => one('.release-banner-notes').click());
    await go();
    await notesLoaded();
    assert.equal(one('[role="dialog"]'), null, name);
    assert.ok(one('.release-banner'), name);
  }
  assert.equal(seen(), '7.0.0');
  assert.deepEqual(calls, [['settings', 'general']]);
  await setSettingsOpen(false);
  await click('.release-banner-notes');
  await until(() => one('[role="dialog"]'), 'a later press opens them');
  await act(async () => {
    const [viewAll] = document.querySelectorAll('[role="dialog"] footer button');
    viewAll.click();
    viewAll.dispatchEvent(new window.KeyboardEvent('keydown', { key: 'Escape', bubbles: true }));
  });
  await act(async () => {
    await (await import('../settings/changelog-dialog.tsx')).prepareChangelog();
    for (let i = 0; i < 5; i += 1) await new Promise((resolve) => setTimeout(resolve, 0));
  });
  assert.equal(one('[role="dialog"]'), null, 'all changes, asked for in notes closed meanwhile, do not open');
});
