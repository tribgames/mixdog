import test from 'node:test';
import assert from 'node:assert/strict';
import React, { act } from 'react';
import { createRoot } from 'react-dom/client';
import { installTestDom } from '../test-support/test-dom.mjs';
import { useAppSettingsRouter } from './use-app-settings-router.ts';

async function mountRouter(separate) {
  const { dom } = installTestDom(null, {
    html: '<!doctype html><html><body><div id="root"></div></body></html>',
    jsdom: { url: 'about:blank' },
    expose: ['navigator', 'HTMLElement', 'Event', 'CustomEvent'],
    actEnvironment: false,
  });
  globalThis.window.mixdogDesktop = {
    getRemoteAccessInfo: async () => null,
    ...(separate ? { separate } : {}),
  };
  globalThis.IS_REACT_ACT_ENVIRONMENT = true;

  const state = {
    settingsOpen: false,
    settingsSection: null,
    activeSideViews: { left: 'projects', right: null },
    sidebarOpen: false,
    mountedPanel: null,
    loadedPanel: null,
  };
  window.__mixdogSidebarPanelLoader = () => new Promise(() => {});

  const hook = { current: null };
  function TestHarness() {
    hook.current = useAppSettingsRouter({
      sideViewPlaces: {
        showSideView: (id) => {
          state.activeSideViews = { ...state.activeSideViews, left: id };
          state.sidebarOpen = true;
        },
      },
      setExtensionsSection: () => {},
      setSettingsOpen: (open) => {
        state.settingsOpen = open;
      },
      setCommandSurface: () => {},
      mountSidebarPanel: (panel) => {
        state.mountedPanel = panel;
      },
      trackSidebarPanelModule: (panel) => {
        state.loadedPanel = panel;
      },
      setSettingsSection: (s) => {
        state.settingsSection = s;
      },
      sessionId: 's1',
      openConversationCommandSurface: () => {},
      setupUiRequest: null,
    });
    return null;
  }

  const root = createRoot(dom.window.document.getElementById('root'));
  await act(async () => {
    root.render(React.createElement(TestHarness));
  });
  return { hook, state, unmount: () => act(async () => root.unmount()) };
}

test('useAppSettingsRouter opens the settings dialog at the requested section', async () => {
  const { hook, state, unmount } = await mountRouter();
  assert.equal(typeof hook.current.openSettings, 'function');
  for (const section of ['theme', 'composer']) {
    state.settingsOpen = false;
    await act(async () => {
      hook.current.openSettings(section);
    });
    assert.equal(state.settingsOpen, true);
    assert.equal(state.settingsSection, section);
  }
  await unmount();
});

test('settings asked for outside the tour end its stop there; its own opening and the Extensions view do not', async () => {
  const { hook, unmount } = await mountRouter();
  const news = [];
  window.addEventListener('mixdog:settings-tour', (event) => news.push(event.detail));
  const open = (...request) => act(async () => hook.current.openSettings(...request));
  await open('connection', { stop: 'remote', turn: 1, total: 1 });
  await open('plugins');
  assert.deepEqual(news, []);
  await open('theme');
  assert.deepEqual(news, [{ what: 'skip' }]);
  await unmount();
});
