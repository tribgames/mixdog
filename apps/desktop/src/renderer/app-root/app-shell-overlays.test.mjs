import test from 'node:test';
import assert from 'node:assert/strict';
import React, { act } from 'react';
import { installTestDom } from '../test-support/test-dom.mjs';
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
  settingsOpening: { section: null },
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

test('Settings over the main window are gone before the model picker their Doctor card leads to is asked for', async (t) => {
  const { dom, root } = mountShell(t);
  const { document } = dom.window;
  const issues = [{ id: 'model', fix: 'model', text: 'No model is chosen', args: {} }];
  dom.window.mixdogDesktop = {
    invokeCapability: async ({ capability }) => ({
      value: capability === 'runDoctor' ? { checks: [], issues } : null,
      snapshot: null,
    }),
    readCapabilities: async (requests) => requests.map(() => ({ ok: true, value: null })),
    listProviderModels: async () => [],
    getSnapshot: async () => null,
    subscribeState: () => () => {},
  };
  await import('../settings/SettingsView.tsx');
  const asked = [];
  function Shell() {
    const [settingsOpen, setSettingsOpen] = React.useState(true);
    return React.createElement(AppShellOverlays, {
      ...defaultProps,
      settingsOpen,
      settingsOpening: { section: 'update' },
      setSettingsOpen,
      openSettings: (section) => asked.push([section, document.querySelector('.mixdog-settings, .mx-dialog-card')]),
    });
  }
  const press = (name) =>
    act(async () => [...document.querySelectorAll('button')].find((button) => button.textContent === name).click());
  await act(async () => root.render(React.createElement(Shell)));
  await press('Run diagnostics');
  await press('Choose');
  assert.deepEqual(asked, [['model', null]]);
});
