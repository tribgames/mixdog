import test from 'node:test';
import assert from 'node:assert/strict';
import React, { act } from 'react';
import { createRoot } from 'react-dom/client';
import { installTestDom } from '../test-support/test-dom.mjs';

const { window, document } = installTestDom(null, {
  expose: ['navigator', 'Element', 'HTMLElement', 'Node', 'Event', 'CustomEvent', 'KeyboardEvent', 'MutationObserver'],
  globals: {
    getComputedStyle: (...asked) => window.getComputedStyle(...asked),
    ResizeObserver: class {
      observe() {}
      disconnect() {}
    },
    DOMMatrix: class {
      m41 = 0;
    },
  },
});
window.matchMedia ??= () => ({ matches: false, addEventListener() {}, removeEventListener() {} });
window.Element.prototype.scrollTo ??= () => {};
window.Element.prototype.animate ??= () => {};

/** `7.x` brings new features; `8.x` only mends. */
const notesOf = (version) => `## v${version} - 2026-10-12
${
  version.startsWith('7')
    ? `
<!-- release banner
title: Your own composer
text: Drag buttons and info to where you want them.
open: settings:composer

title: Flexible panels
text: Keep them together.
open: panel:files

title: Windows of their own
text: Drag a terminal out of the window.
-->`
    : ''
}
### New

- Notes of ${version}.
`;
const VERSIONS = ['8.5.0', '8.4.0', '8.3.0', '8.2.0', '8.1.0'].concat([
  '7.9.0',
  '7.8.0',
  '7.7.0',
  '7.6.0',
  '7.5.0',
  '7.4.0',
  '7.3.0',
  '7.2.0',
  '7.1.0',
]);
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
const click = (node) => act(async () => (typeof node === 'string' ? one(node) : node).click());
const until = async (ready, what) => {
  for (let i = 0; i < 400 && !ready(); i += 1) await act(async () => new Promise((resolve) => setTimeout(resolve, 5)));
  assert.ok(ready(), what);
};
const turns = async (count = 5) => {
  for (let i = 0; i < count; i += 1) await new Promise((resolve) => setTimeout(resolve, 0));
};
/** The title of every popup over the window. */
const titles = () => [...document.querySelectorAll('.mx-dialog-card h2')].map((title) => title.textContent);
const inPopup = (label) =>
  [...document.querySelectorAll('.mx-dialog-card button')].find(
    (button) => button.textContent === label || button.getAttribute('aria-label') === label
  );
const pressEscape = () =>
  act(async () =>
    document.activeElement.dispatchEvent(
      new window.KeyboardEvent('keydown', { key: 'Escape', bubbles: true, cancelable: true })
    )
  );

/** One launch after the update from 7.0.0, the drawer kept in state as the shell keeps it. `sharing` is what the core
 *  says of the statistics. */
async function launch(t, version, { panelOpen = true, sharing = { offered: false }, ready } = {}) {
  page.version = version;
  window.localStorage.setItem(SEEN_VERSION_KEY, '7.0.0');
  window.localStorage.setItem(STARTER_GUIDE_STORAGE_KEY, '{"closed":true}');
  const calls = [];
  /** How often the core was asked about the statistics. */
  const reads = [];
  window.mixdogDesktop = {
    readActivityRailPins: async () => null,
    subscribeActivityRailPins: () => () => {},
    readCapabilities: async (asked) => {
      reads.push(...asked.map(({ capability }) => capability).filter((name) => name === 'getSharedStats'));
      return asked.map(() => ({ ok: true, value: { sharing } }));
    },
  };
  const app = {};
  const releaseWays = { 'panel:files': () => () => calls.push('files') };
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
      releaseWays,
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
    delete window.mixdogDesktop;
  });
  await act(async () => root.render(React.createElement(Shell)));
  const news = version.startsWith('7') ? '.release-news' : '.release-banner';
  await until(ready ?? (() => one(news)), 'the news are up');
  await act(async () => turns());
  return {
    calls,
    reads,
    setSettingsOpen: (open) => act(async () => app.setSettingsOpen(open)),
    showSession: (id) => act(async () => app.setShownKey(`session:${id}`)),
  };
}
const seen = () => window.localStorage.getItem(SEEN_VERSION_KEY);
const gone = () => until(() => !titles().length, 'the popup has faded');

test('new features come in a popup over the window; without a server its X asks nothing and gives the keyboard back', async (t) => {
  const { calls } = await launch(t, '7.1.0', { panelOpen: false });
  assert.deepEqual(titles(), ['Update 7.1.0']);
  assert.equal(one('.release-banner'), null);
  assert.equal(one('.rail-update-slot[data-kind="news"]'), null);
  assert.equal(seen(), '7.0.0', 'looking at it is not closing it');
  await click(inPopup('Close'));
  assert.ok(one('[data-leaving]'), 'it fades');
  assert.equal(seen(), '7.1.0');
  await gone();
  assert.deepEqual([titles(), calls], [[], ['composer']]);
});

test('the whole of the update takes the popup’s place in words alone, and the ones before it follow', async (t) => {
  const { calls } = await launch(t, '7.2.0');
  await click('.release-glass');
  await until(() => !one('.release-news'), 'the notes are open');
  assert.deepEqual(titles(), ['Update 7.2.0']);
  assert.equal(seen(), '7.2.0');
  assert.match(one('.mx-dialog-card').textContent, /Notes of 7\.2\.0\./);
  assert.doesNotMatch(one('.mx-dialog-card').textContent, /release banner|Your own composer/);
  assert.equal(one('.mx-dialog-card img, .mx-dialog-card [role="img"]'), null);
  await click(inPopup('Earlier updates'));
  await until(() => titles()[0] === 'Earlier updates', 'the earlier ones are open');
  assert.deepEqual(
    [...document.querySelectorAll('.settings-changelog-release h3 span:first-of-type')].map((node) => node.textContent),
    ['7.1.0'],
    'the ones before it'
  );
  assert.deepEqual(calls, []);
  await pressEscape();
  assert.deepEqual([titles(), calls], [[], ['composer']]);
});

test('“Go there” opens the settings page, and leaving that hands the keyboard to the composer', async (t) => {
  const { calls, setSettingsOpen } = await launch(t, '7.3.0');
  await click(inPopup('Go there'));
  await until(() => calls.length, 'the settings are open');
  assert.deepEqual([calls, seen()], [[['settings', 'composer']], '7.3.0']);
  await gone();
  await setSettingsOpen(false);
  assert.deepEqual(calls.slice(1), ['composer']);
  await setSettingsOpen(true);
  await setSettingsOpen(false);
  assert.equal(calls.length, 2, 'only the opening the popup asked for');
});

test('“Go there” opens a place of the workspace', async (t) => {
  const { calls } = await launch(t, '7.4.0');
  await click(document.querySelectorAll('.release-dots > button')[1]);
  await click(inPopup('Go there'));
  await until(() => calls.length, 'the files are open');
  assert.deepEqual(calls, ['files']);
  await gone();
});

test('a popup over the window holds the news back until it is gone', async (t) => {
  let release;
  await act(async () => {
    const { openModal } = await import('../settings/dialog-modality.ts');
    release = openModal(document.body.appendChild(document.createElement('div')));
  });
  await launch(t, '7.5.0', { ready: () => true });
  await act(async () => turns(20));
  assert.deepEqual(titles(), []);
  await act(async () => release());
  await until(() => one('.release-news'), 'the news are up');
  await click(inPopup('Close'));
  await gone();
});

test('a version that only mends leaves a small card in the left panel, and the rail’s mark leads to it', async (t) => {
  const { reads } = await launch(t, '8.1.0', { panelOpen: false, sharing: { offered: true, joined: false } });
  assert.deepEqual(titles(), []);
  assert.deepEqual(reads, [], 'the statistics are not asked about');
  const mark = one('.activity-rail > .rail-update-slot[data-kind="news"]');
  assert.equal(mark.getAttribute('aria-label'), 'Update 8.1.0');
  assert.equal(one('.workbench-side-panel').hidden, true);
  assert.equal(document.activeElement, document.body, 'the news takes no focus');
  await click(mark);
  assert.equal(one('.workbench-side-panel').hidden, false);
  assert.equal(one('.rail-update-slot'), null);
  assert.equal(document.activeElement, one('.release-banner .release-glass'));
  assert.equal(seen(), '7.0.0', 'looking at it is not closing it');
});

test('the card’s notes, closed, ask nothing', async (t) => {
  const { calls } = await launch(t, '8.2.0', { sharing: { offered: true, joined: false } });
  await click('.release-glass');
  await until(() => titles().length, 'the notes are open');
  assert.deepEqual([one('.release-banner'), titles(), seen()], [null, ['Update 8.2.0'], '8.2.0']);
  await click(inPopup('Close'));
  await act(async () => turns(20));
  assert.deepEqual([titles(), calls], [[], ['composer']]);
});

/** The notes' own load, waited for as the click waits for it, and the renders after it. */
const notesLoaded = async () => {
  await act(async () => {
    const { prepareWhatsNew } = await import('../settings/whats-new-dialog.tsx');
    await prepareWhatsNew({ version: `v${page.version}`, date: '', body: notesOf(page.version), items: [] });
    await turns();
  });
};

test('notes still loading when the card is closed do not open', async (t) => {
  await launch(t, '8.3.0');
  await act(async () => {
    one('.release-glass').click();
    one('.release-banner-close').click();
  });
  await notesLoaded();
  assert.deepEqual([titles(), seen()], [[], '8.3.0']);
});

test('notes still loading when the user goes elsewhere do not open, and the card stays', async (t) => {
  const { showSession, calls, setSettingsOpen } = await launch(t, '8.4.0');
  const elsewhere = {
    'another conversation': () => showSession('b'),
    'a view of the rail': () => click('.activity-rail [data-side-view]'),
    'the panel dismissed': () => act(async () => announceDrawerDismiss()),
    'another dialog': () => act(async () => acquireTitleBarDim()()),
    Settings: () => click('.sidebar-settings-button'),
  };
  for (const [name, go] of Object.entries(elsewhere)) {
    act(() => one('.release-glass').click());
    await go();
    await notesLoaded();
    assert.deepEqual(titles(), [], name);
    assert.ok(one('.release-banner'), name);
  }
  assert.equal(seen(), '7.0.0');
  assert.deepEqual(calls, [['settings', 'general']]);
  await setSettingsOpen(false);
  await click('.release-glass');
  await until(() => titles().length, 'a later press opens them');
  await act(async () => {
    inPopup('Earlier updates').click();
    inPopup('Close').click();
  });
  await act(async () => {
    await (await import('../settings/changelog-dialog.tsx')).prepareChangelog();
    await turns();
  });
  assert.deepEqual(titles(), [], 'earlier updates, asked for in notes closed meanwhile, do not open');
});

const OFFERED = { sharing: { offered: true, joined: false } };

test('closing the popup brings the question about the statistics in its place, at once', async (t) => {
  const { calls, reads } = await launch(t, '7.6.0', OFFERED);
  await until(() => reads.length, 'the core was asked');
  await act(async () => turns());
  act(() => inPopup('Close').click());
  assert.deepEqual([titles(), calls, seen()], [['Join statistics'], [], '7.6.0']);
  assert.ok(one('.mx-dialog-room[data-follows]'), 'the dimmed ground stays');
  assert.deepEqual(
    [...document.querySelectorAll('.stats-promises li')].map((promise) => promise.textContent),
    [
      'Personal details, conversations, code and files are not collected.',
      'Everything collected can be seen in the statistics.',
      'You can turn it off in Settings at any time.',
    ]
  );
});

test('so does closing the notes opened from it, and “Later” is final', async (t) => {
  const first = await launch(t, '7.7.0', OFFERED);
  await click('.release-glass');
  await until(() => !one('.release-news'), 'the notes are open');
  act(() => inPopup('Close').click());
  assert.deepEqual([titles(), first.calls], [['Join statistics'], []]);
  await click(inPopup('Later'));
  assert.deepEqual([titles(), first.calls], [[], ['composer']]);
  assert.equal(window.localStorage.getItem('mixdog.desktop.stats-asked'), '1');

  const next = await launch(t, '7.8.0', OFFERED);
  await click(inPopup('Close'));
  await gone();
  await act(async () => turns(20));
  assert.deepEqual([titles(), next.reads], [[], []]);
});
