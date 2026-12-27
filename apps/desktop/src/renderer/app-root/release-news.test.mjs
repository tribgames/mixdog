import test from 'node:test';
import assert from 'node:assert/strict';
import React, { act } from 'react';
import { createRoot } from 'react-dom/client';
import { fakeCoreConfig } from '../test-support/fake-core-config.mjs';
import { installTestDom } from '../test-support/test-dom.mjs';

const { window, document } = installTestDom(null, {
  expose: [
    'navigator',
    'Element',
    'HTMLElement',
    'HTMLInputElement',
    'HTMLTextAreaElement',
    'Node',
    'Event',
    'CustomEvent',
    'KeyboardEvent',
    'MutationObserver',
  ],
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
window.Element.prototype.checkVisibility ??= () => true;
Object.defineProperty(window.navigator, 'userAgent', { configurable: true, value: 'Electron' });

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
open: window:conversation
-->`
    : ''
}
### New

- Notes of ${version}.
`;
const VERSIONS = [5, 4, 3, 2, 1]
  .map((minor) => `8.${minor}.0`)
  .concat(Array.from({ length: 19 }, (_, index) => `7.${19 - index}.0`));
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
const { _forgetStatsForTest } = await import('../shared-stats.ts');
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
 *  says of the statistics, `core` what it pushes. */
async function launch(t, version, { panelOpen = true, sharing = { offered: false }, core, ready } = {}) {
  page.version = version;
  _forgetStatsForTest();
  window.localStorage.setItem(SEEN_VERSION_KEY, '7.0.0');
  window.localStorage.setItem(STARTER_GUIDE_STORAGE_KEY, '{"closed":true}');
  const calls = [];
  /** What was told to every client of the core. */
  const noted = [];
  /** How often the core was asked about the statistics. */
  const reads = [];
  window.mixdogDesktop = {
    ...(core ? { sections: core.sections } : {}),
    noteShownOnce: async (...fact) => void noted.push(fact),
    readActivityRailPins: async () => null,
    subscribeActivityRailPins: () => () => {},
    readCapabilities: async (asked) => {
      reads.push(...asked.map(({ capability }) => capability).filter((name) => name === 'getSharedStats'));
      return asked.map(() => ({ ok: true, value: { sharing } }));
    },
  };
  const app = {};
  const releaseWays = {
    'panel:files': () => () => calls.push('files'),
    'window:conversation': () => () => calls.push('window'),
  };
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
    noted,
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
  await launch(t, '8.1.0', { panelOpen: false });
  assert.deepEqual(titles(), []);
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

test('with it the question comes at the next quiet moment, and the card’s notes, closed, ask nothing more', async (t) => {
  t.after(() => window.localStorage.removeItem('mixdog.desktop.stats-asked'));
  const card = document.body.appendChild(document.createElement('div'));
  card.className = 'approval-prompt';
  const field = document.body.appendChild(document.createElement('textarea'));
  t.after(() => field.remove());
  field.focus();
  const { reads } = await launch(t, '8.2.0', { sharing: { offered: true, joined: false } });
  await until(() => reads.length, 'the core was asked');
  field.value = 'Words';
  field.dispatchEvent(new window.Event('input', { bubbles: true }));
  await act(async () => card.remove());
  await act(async () => turns(20));
  assert.deepEqual(titles(), [], 'he types');
  await act(async () => field.blur());
  await until(() => titles().length, 'he is through');
  assert.deepEqual([titles(), Boolean(one('.release-banner'))], [['Join statistics'], true]);
  await click(inPopup('Later'));
  await click('.release-glass');
  await until(() => titles().length, 'the notes are open');
  assert.deepEqual([one('.release-banner'), titles(), seen()], [null, ['Update 8.2.0'], '8.2.0']);
  await click(inPopup('Close'));
  await act(async () => turns(20));
  assert.deepEqual(titles(), []);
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

test('the popup waits while a question waits for the person, and while he types', async (t) => {
  const card = document.body.appendChild(document.createElement('div'));
  card.className = 'question-card';
  card.dataset.asking = '';
  const field = document.body.appendChild(document.createElement('textarea'));
  t.after(() => field.remove());
  field.value = 'A draft from before';
  field.focus();
  const waits = async (what) => {
    await act(async () => turns(20));
    assert.deepEqual([titles(), document.activeElement], [[], field], what);
  };
  await launch(t, '7.9.0', { ready: () => true });
  await waits('the question');
  field.dispatchEvent(new window.Event('input', { bubbles: true }));
  await act(async () => card.remove());
  await waits('the words');
  field.value = '';
  field.dispatchEvent(new window.KeyboardEvent('keyup', { key: 'Enter', bubbles: true }));
  await until(() => titles().length, 'they are sent');
  assert.deepEqual(titles(), ['Update 7.9.0']);
});

test('a draft that only stands in the field holds nothing back', async (t) => {
  const field = document.body.appendChild(document.createElement('textarea'));
  t.after(() => field.remove());
  field.value = 'A draft from before';
  field.focus();
  await launch(t, '7.10.0');
  await click(inPopup('Close'));
  await gone();
  assert.equal(document.activeElement, field);
});

test('closed at another client, the popup fades here too, and no question follows it', async (t) => {
  const core = fakeCoreConfig({});
  const { calls, noted } = await launch(t, '7.11.0', { ...OFFERED, core });
  await act(async () => core.tell({ releaseSeen: '7.11.0' }));
  assert.ok(one('[data-leaving]'), 'it fades');
  await gone();
  await act(async () => turns(20));
  assert.deepEqual([titles(), seen(), calls, noted], [[], '7.11.0', ['composer'], []]);
});

test('a question that waits under the popup comes before the one about the statistics', async (t) => {
  const { reads } = await launch(t, '7.12.0', OFFERED);
  await until(() => reads.length, 'the core was asked');
  await act(async () => turns());
  const card = document.body.appendChild(document.createElement('div'));
  card.className = 'approval-prompt';
  await click(inPopup('Close'));
  await gone();
  await act(async () => turns(20));
  assert.deepEqual(titles(), []);
  await act(async () => card.remove());
  await until(() => titles().length, 'it is answered');
  assert.deepEqual(titles(), ['Join statistics']);
});

/** “Go there” of the item `at`, and that no question comes over the place. */
async function goThere(t, version, at) {
  const app = await launch(t, version, OFFERED);
  await click(document.querySelectorAll('.release-dots > button')[at]);
  await click(inPopup('Go there'));
  await until(() => app.calls.length, 'he is there');
  await gone();
  await act(async () => turns(20));
  assert.deepEqual(titles(), []);
  return app;
}
const asked = async () => {
  await until(() => titles().length, 'he is back');
  assert.deepEqual(titles(), ['Join statistics']);
};

test('after “Go there” the question comes as the person leaves the settings', async (t) => {
  const { setSettingsOpen } = await goThere(t, '7.13.0', 0);
  await setSettingsOpen(false);
  await asked();
});

test('after “Go there” to the files it comes with another conversation, or as they close', async (t) => {
  const { showSession } = await goThere(t, '7.14.0', 1);
  await showSession('b');
  await asked();
});

test('the files that close bring it, too', async (t) => {
  const dock = document.body.appendChild(document.createElement('div'));
  dock.className = 'pane-side-dock';
  t.after(() => dock.remove());
  await goThere(t, '7.15.0', 1);
  await act(async () => dock.setAttribute('data-open', 'true'));
  await act(async () => turns(20));
  assert.deepEqual(titles(), []);
  await act(async () => dock.setAttribute('data-open', 'false'));
  await asked();
});

test('after “Go there” to a window it comes as the main one is used again, not with the tab that one took along', async (t) => {
  const { calls, showSession } = await goThere(t, '7.16.0', 2);
  assert.deepEqual(calls, ['window']);
  await showSession('b');
  await act(async () => turns(20));
  assert.deepEqual(titles(), []);
  await act(async () => window.dispatchEvent(new window.Event('focus')));
  await asked();
});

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
      'Your usage of the last 7 days is included right away.',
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
  assert.deepEqual(first.noted, [
    ['releaseSeen', '7.7.0'],
    ['statsAsked', true],
  ]);

  await launch(t, '7.8.0', OFFERED);
  await click(inPopup('Close'));
  await gone();
  await act(async () => turns(20));
  assert.deepEqual(titles(), []);
});
