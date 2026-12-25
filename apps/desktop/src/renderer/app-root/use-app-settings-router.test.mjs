import test from 'node:test';
import assert from 'node:assert/strict';
import React, { act } from 'react';
import { createRoot } from 'react-dom/client';
import { OPEN_CONNECTORS_EVENT, takeDreaminaSettingsRequest } from '../connector-connect.ts';
import { OPEN_PROVIDER_SETTINGS_EVENT } from '../open-provider-settings-event.ts';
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
      uiOpenRequest: null,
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

test('useAppSettingsRouter routes workflow and websearch sections to the workflows side panel', async () => {
  const { hook, state, unmount } = await mountRouter();
  for (const section of ['workflow', 'websearch']) {
    state.activeSideViews = { left: 'projects', right: null };
    state.settingsOpen = true;
    await act(async () => hook.current.openSettings(section));
    assert.equal(state.settingsOpen, false);
    assert.equal(state.activeSideViews.left, 'workflows');
    assert.equal(state.sidebarOpen, true);
    assert.equal(state.mountedPanel, 'workflows');
    assert.equal(state.loadedPanel, 'workflows');
  }
  await unmount();
});

test('where settings have a window of their own they open in it at the requested section', async () => {
  const { hook, state, unmount } = await mountRouter();
  const opened = [];
  window.mixdogDesktop.separate = {
    open: async (part, handover) => void opened.push([part.kind, handover.section]),
    on: () => () => {},
  };
  await act(async () => {
    hook.current.openSettings('composer');
    hook.current.openSettings();
  });
  assert.deepEqual(opened, [
    ['settings', 'composer'],
    ['settings', null],
  ]);
  assert.equal(state.settingsOpen, false);
  await unmount();
});

test('the settings a Studio window asks for open here before the Studio was ever shown', async () => {
  const listeners = [];
  const { unmount } = await mountRouter({
    on: (listener) => {
      listeners.push(listener);
      return () => {};
    },
  });
  const heard = [];
  for (const name of [OPEN_PROVIDER_SETTINGS_EVENT, OPEN_CONNECTORS_EVENT])
    window.addEventListener(name, () => heard.push(name));
  const ask = (detail) => {
    const event = {
      type: 'message',
      key: 'studio',
      part: { kind: 'studio' },
      message: { name: 'studio:settings', detail },
    };
    for (const listener of listeners) listener(event);
  };
  ask('providers');
  assert.deepEqual(heard, [OPEN_PROVIDER_SETTINGS_EVENT]);
  ask('connectors');
  assert.equal(takeDreaminaSettingsRequest(), false);
  ask('dreamina');
  assert.equal(takeDreaminaSettingsRequest(), true);
  assert.deepEqual(heard, [OPEN_PROVIDER_SETTINGS_EVENT, OPEN_CONNECTORS_EVENT, OPEN_CONNECTORS_EVENT]);
  await unmount();
});
