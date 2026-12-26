import test from 'node:test';
import assert from 'node:assert/strict';
import React, { act, useState } from 'react';
import { installTestDom } from '../test-support/test-dom.mjs';
import { createExtensionsPane, createSkillsPane, settingsViewModule } from '../app-shell-components';
import { utilityDockModule } from '../app-snapshot-views';
import { _resetBootWarmupForTest } from '../boot-warmup';
import { _setChunkFilesForTest } from '../chunk-prefetch';
import { projectAddDialogModule, starterGuideModule } from '../first-screen-deferred';
import { studioViewModule } from '../studio-loader';
import { useAppWorkspaceWarmup } from '../use-app-boot';
import { loadedSidebarUsageModule } from '../use-usage-rail-pin';
import { waitFor } from '../test-support/wait-for.mjs';
import { useAppFrameBootEffects } from './app-frame-boot-effects';
import { AppSidebarDrawer } from './AppSidebarDrawer.tsx';
import { AppShellOverlays } from './AppShellOverlays.tsx';

function mountShell(t, desktop = false) {
  return installTestDom(t, {
    html: '<!doctype html><html><body><div id="root"></div></body></html>',
    jsdom: { url: 'https://mixdog.test/' },
    ...(desktop ? { globals: { navigator: { userAgent: 'Electron/43.0.0' } } } : {}),
    rootId: 'root',
    expose: [
      'navigator',
      'Node',
      'Element',
      'HTMLElement',
      'HTMLButtonElement',
      'Event',
      'CustomEvent',
      'KeyboardEvent',
      'MutationObserver',
    ],
  });
}

const defaultProps = {
  quickAccessMode: null,
  quickAccessProjectPath: '',
  quickAccessRecentFiles: [],
  workbenchCommands: [],
  openFileTab: () => {},
  setQuickAccessMode: () => {},
  tabSwitcher: null,
  focusedLeafForShortcuts: null,
  stripTitleFor: (_k, sel) => (sel.kind === 'session' ? 'Session tab' : 'Tab'),
  pendingUnsavedClose: null,
  unsavedCloseBusy: false,
  unsavedCloseError: '',
  saveAndClosePendingTab: () => {},
  discardAndClosePendingTab: () => {},
  cancelPendingTabClose: () => {},
  settingsOpen: false,
  settingsSection: null,
  setSettingsOpen: () => {},
  commandSurface: null,
  commandSurfaceSessionId: '',
  commandSurfaceLane: null,
  setCommandSurface: () => {},
  setCommandSurfaceSessionId: () => {},
  replaceWithInheritedSession: async () => {},
  onboardingOpen: false,
  setOnboardingOpen: () => {},
  updateDialogOpen: false,
  updaterState: { status: 'ready', version: '1.0.0' },
  closeDesktopUpdate: () => {},
  installDesktopUpdate: () => {},
  error: '',
  connected: true,
  setError: () => {},
  snapshot: {},
};

async function mountOverlays(t) {
  const { dom, root } = mountShell(t);
  const render = (props) =>
    act(async () => {
      root.render(React.createElement(AppShellOverlays, { ...defaultProps, ...props }));
    });
  const settleLazy = (ms) =>
    act(async () => {
      await new Promise((resolve) => setTimeout(resolve, ms));
    });
  return { document: dom.window.document, container: dom.window.document.getElementById('root'), render, settleLazy };
}

test('AppShellOverlays renders no tab switcher or unsaved dialog by default', async (t) => {
  const { container, render } = await mountOverlays(t);
  await render({});
  assert.equal(container.querySelector('.workspace-tab-switcher'), null);
  assert.equal(container.querySelector('.unsaved-changes-dialog'), null);
});

test('AppShellOverlays renders the tab switcher with the first option selected', async (t) => {
  const { container, render } = await mountOverlays(t);
  await render({
    tabSwitcher: { keys: ['session:s1', 'session:s2'], index: 0 },
    focusedLeafForShortcuts: {
      id: 'leaf1',
      tabs: [
        { kind: 'session', id: 's1' },
        { kind: 'session', id: 's2' },
      ],
      activeTabKey: 'session:s1',
    },
  });
  assert.notEqual(container.querySelector('.workspace-tab-switcher'), null);
  const options = container.querySelectorAll('.workspace-tab-switcher [role="option"]');
  assert.equal(options.length, 2);
  assert.equal(options[0].getAttribute('aria-selected'), 'true');
  assert.equal(options[1].getAttribute('aria-selected'), 'false');
});

test('AppShellOverlays renders the unsaved-changes dialog for a pending tab close', async (t) => {
  const { document, render, settleLazy } = await mountOverlays(t);
  await import('../WorkbenchOverlays.tsx');
  await render({
    pendingUnsavedClose: {
      files: [
        { key: 'file:/path/test.ts', title: '● test.ts' },
        { key: 'side:notes.md', title: 'notes.md' },
      ],
    },
  });
  await settleLazy(10);
  assert.match(document.body.textContent || '', /test\.ts, notes\.md/, 'one question names every file');
});

test('AppShellOverlays renders the update dialog when an update is ready', async (t) => {
  const { document, render } = await mountOverlays(t);
  await render({ updateDialogOpen: true, updaterState: { status: 'ready', version: '2.0.0' } });
  assert.match(document.body.textContent || '', /2\.0\.0/);
  assert.equal(document.activeElement.textContent, 'Cancel', 'a stray Enter does not close the app');
});

test('AppShellOverlays unmounts a closed command surface instead of retaining hidden DOM', async (t) => {
  const { document, render, settleLazy } = await mountOverlays(t);
  await import('../CommandSurface.tsx');
  await render({ commandSurface: 'doctor', commandSurfaceSessionId: '' });
  await settleLazy(20);

  const openDoctorSurface = document.querySelector('[data-surface="doctor"]');
  assert.notEqual(openDoctorSurface, null, 'Doctor surface should be mounted in the DOM');
  assert.equal(openDoctorSurface.closest('.mixdog-settings-layer')?.getAttribute('data-surface-active'), 'true');
  assert.equal(openDoctorSurface.closest('.mixdog-settings-layer')?.hasAttribute('inert'), false);

  await render({ commandSurface: null, commandSurfaceSessionId: '' });
  assert.equal(document.querySelector('[data-surface="doctor"]'), null, 'Closing must unmount the command surface');
});

test('AppShellOverlays renders a session-scoped command surface as the active view', async (t) => {
  const { document, render, settleLazy } = await mountOverlays(t);
  await import('../CommandSurface.tsx');
  await render({
    commandSurface: 'context',
    commandSurfaceSessionId: 'sess-abc',
    commandSurfaceLane: { toasts: [] },
  });
  await settleLazy(20);
  const contextSurface = document.querySelector('[data-surface="context"]');
  assert.notEqual(contextSurface, null, 'Context surface should be mounted');
  assert.equal(contextSurface.closest('.mixdog-settings-layer')?.getAttribute('data-surface-active'), 'true');
});
const noop = () => {};
const emptyWorkspace = { focusedLeafId: '', leaves: [] };
const railViews = ['sessions', 'extensions', 'skills'];
const ExtensionsPane = createExtensionsPane();
const SkillsPane = createSkillsPane();
const drawerProps = {
  // A restored open sidebar must not count as opening Settings.
  sidebarOpen: true,
  sidebarMotion: 'instant',
  openSidebar: noop,
  applySidebarOpen: noop,
  onboardingActive: false,
  closeSidebarForNavigation: noop,
  updaterState: defaultProps.updaterState,
  openDesktopUpdate: noop,
  setCommandSurface: noop,
  workbenchSideLayout: { layout: { left: railViews.map((id) => [id]), right: [] } },
  sideViewDescriptors: new Map(railViews.map((id) => [id, { id, label: id, icon: () => null }])),
  sidebarDiff: null,
  closeSidebarDiff: noop,
  openFileTab: noop,
};

function SettingsShell() {
  const [settingsOpen, setSettingsOpen] = useState(false);
  const [activeView, setActiveView] = useState('sessions');
  const [mountedSidebarPanels, setMountedSidebarPanels] = useState(() => new Set());
  const mountSidebarPanel = React.useCallback(
    (id) => setMountedSidebarPanels((mounted) => new Set([...mounted, id])),
    []
  );
  useAppFrameBootEffects(true);
  useAppWorkspaceWarmup({ ready: true, workspace: emptyWorkspace });
  const openSettings = () => setSettingsOpen(true);
  const renderWorkbenchSideView = (_side, id, active) => {
    if (!active && !mountedSidebarPanels.has(id)) return null;
    if (id === 'extensions')
      return React.createElement(ExtensionsPane, { active, section: 'plugins', onSectionChange: noop });
    if (id === 'skills') return React.createElement(SkillsPane, { active });
    return null;
  };
  return React.createElement(
    React.Fragment,
    null,
    React.createElement(AppSidebarDrawer, {
      ...drawerProps,
      activeSideViews: { left: activeView, right: null },
      selectWorkbenchSideView: (id) => {
        if (id !== 'sessions') mountSidebarPanel(id);
        setActiveView(id);
      },
      mountedSidebarPanels,
      renderWorkbenchSideView,
      settingsOpen,
      setSettingsOpen,
      openSettings,
    }),
    React.createElement(AppShellOverlays, { ...defaultProps, settingsOpen, setSettingsOpen, openSettings })
  );
}

test('a starter guide closed for good loads no guide chunk at launch', async (t) => {
  const { window, root } = mountShell(t, true);
  window.localStorage.setItem('mixdog.desktop.starter-guide.v1', JSON.stringify({ closed: true, welcomed: true }));
  window.mixdogDesktop = {
    readActivityRailPins: async () => null,
    subscribeActivityRailPins: () => noop,
    readCapabilities: async (requests) => requests.map(() => ({ ok: true, value: null })),
  };
  const guideLoads = t.mock.method(starterGuideModule, 'load');
  await act(async () =>
    root.render(
      React.createElement(AppSidebarDrawer, {
        ...drawerProps,
        activeSideViews: { left: 'sessions', right: null },
        selectWorkbenchSideView: noop,
        mountedSidebarPanels: new Set(),
        renderWorkbenchSideView: () => null,
        settingsOpen: false,
        setSettingsOpen: noop,
        openSettings: noop,
      })
    )
  );
  await act(async () => new Promise((resolve) => setTimeout(resolve, 20)));
  assert.equal(guideLoads.mock.callCount(), 0);
  assert.equal(starterGuideModule.peek(), null);
  await act(async () => root.unmount());
});

test('desktop Settings and rail panes wait for a request, the rail panes downloaded only, and stay mounted for warm reopen', {
  timeout: 10_000,
}, async (t) => {
  const { window, document, root } = mountShell(t, true);
  const reads = t.mock.fn(async (requests) => requests.map(() => ({ ok: true, value: null })));
  const compactionReads = () =>
    reads.mock.calls
      .flatMap(({ arguments: [requests] }) => requests)
      .filter(({ capability }) => capability === 'getCompactionSettings').length;
  window.mixdogDesktop = {
    getSnapshot: async () => ({}),
    readActivityRailPins: async () => null,
    subscribeActivityRailPins: () => noop,
    readCapabilities: reads,
  };
  const panelLoads = [];
  window.__mixdogSidebarPanelLoader = (panel) => panelLoads.push(panel);
  const built = Object.fromEntries(
    ['utility-dock', 'usage-flyout', 'sidebar:extensions', 'sidebar:skills'].map((name) => [
      name,
      [`assets/${name.replace(':', '-')}.js`],
    ])
  );
  _setChunkFilesForTest(built);
  t.after(() => _setChunkFilesForTest({}));
  const loads = t.mock.method(settingsViewModule, 'load');
  const idle = [];
  let wake;
  const enqueue = (callback) => {
    idle.push(callback);
    wake?.();
    wake = undefined;
    return idle.length;
  };
  _resetBootWarmupForTest({ requestIdleCallback: enqueue, setTimeout: enqueue, clearTimeout: noop });
  t.after(() => _resetBootWarmupForTest());
  // jsdom fetches no preload: each lands as soon as it is requested.
  const landPreloads = () => {
    for (const link of document.querySelectorAll('link[rel="modulepreload"]:not([data-landed])')) {
      link.dataset.landed = '';
      link.dispatchEvent(new window.Event('load'));
    }
  };

  await act(async () => root.render(React.createElement(SettingsShell)));
  await act(async () => {
    while (!window.__mixdogBootWarmupDrained) {
      landPreloads();
      if (!idle.length) {
        await new Promise((resolve) => {
          wake = resolve;
          setTimeout(resolve, 5);
        });
        continue;
      }
      idle.shift()();
    }
  });
  const preloaded = [...document.querySelectorAll('link[rel="modulepreload"]')].map((link) =>
    link.getAttribute('href')
  );
  assert.deepEqual(
    preloaded.sort(),
    Object.values(built)
      .flat()
      .map((file) => `./${file}`)
      .sort(),
    'the dock, the usage flyout and the rail pages are downloaded at idle'
  );
  assert.deepEqual(panelLoads, [], 'no rail page is evaluated before its first open');
  assert.equal(utilityDockModule.peek(), null, 'the utility dock is not evaluated before its first open');
  assert.equal(loadedSidebarUsageModule(), null, 'the usage flyout is not evaluated before its first open');
  assert.equal(document.querySelector('.extensions-pane'), null, 'no hidden Extensions page is mounted');
  assert.equal(document.querySelector('.skills-pane'), null, 'no hidden Skills page is mounted');
  assert.equal(studioViewModule.peek(), null, 'an unopened Studio tab stays cold after desktop idle');
  assert.equal(projectAddDialogModule.peek(), null, 'an unopened Add Project dialog stays cold after desktop idle');
  const dialog = () => document.querySelector('.mixdog-settings-layer:has(.mixdog-settings-v2)');
  const gear = document.querySelector('.sidebar-settings-button');
  await act(async () => gear.focus());
  assert.equal(loads.mock.callCount(), 0, 'closed startup must not request the Settings chunk');
  assert.equal(compactionReads(), 0, 'closed startup must not sweep Settings capabilities');
  assert.equal(dialog(), null);

  const railButton = (id) => document.querySelector(`.activity-rail-navigation button[data-side-view="${id}"]`);
  for (const [id, selector] of [
    ['extensions', '.extensions-pane:not(.skills-pane)'],
    ['skills', '.skills-pane'],
  ]) {
    const button = railButton(id);
    const beforeOpen = compactionReads();
    await act(async () => button.click());
    await waitFor(() => document.querySelector(selector));
    const pane = document.querySelector(selector);
    assert.equal(pane.dataset.surfaceActive, 'true');
    assert.deepEqual(panelLoads.at(-1), id, `${id} is evaluated on its first open`);
    await waitFor(() => compactionReads() > beforeOpen);
    const beforeClose = compactionReads();
    await act(async () => railButton('sessions').click());
    assert.equal(pane.dataset.surfaceActive, 'false');
    assert.equal(compactionReads(), beforeClose, `${id} does not read while hidden`);
    await act(async () => button.click());
    assert.equal(pane.dataset.surfaceActive, 'true', `${id} reopens the same pane`);
    await act(async () => railButton('sessions').click());
  }

  const beforeSettings = compactionReads();
  await act(async () => {
    gear.click();
    assert.ok(loads.mock.calls[0], 'the first Settings request starts loading');
    await loads.mock.calls[0].result;
  });
  const firstDialog = dialog();
  assert.equal(firstDialog?.getAttribute('data-surface-active'), 'true');
  assert.ok(compactionReads() > beforeSettings, 'the Settings capability sweep runs on first open');

  await act(async () => firstDialog.querySelector('button[aria-label="Close settings"]').click());
  assert.equal(dialog(), null, 'closing Settings unmounts its overlay DOM');
  const firstOpenLoads = loads.mock.callCount();
  await act(async () => gear.click());
  const reopenedDialog = dialog();
  assert.notEqual(reopenedDialog, null, 'reopening mounts a fresh Settings dialog');
  assert.equal(reopenedDialog.getAttribute('data-surface-active'), 'true');
  assert.equal(loads.mock.callCount(), firstOpenLoads, 'reopening reuses the loaded module without re-importing');
});
