import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import { createPrimaryWindowActivation } from '../main/notification-window.ts';
import { openLinkedSession } from '../main/session-link-scheme.ts';
import { createHostApi } from '../preload/host-api.ts';
import { useAppFrameEntryIntake } from './app-root/app-frame-entry-intake.ts';
import { useAppFrameNavigationState } from './app-root/app-frame-navigation-state.ts';
import { DESKTOP_TOAST_EVENT } from './desktop-toasts.tsx';
import MarkdownAstBody from './MarkdownAstBody.tsx';
import { parseMarkdownToHast } from './markdown-ast.ts';
import { activateTabInPaneLeaf, findPaneLeaf } from './pane-layout.ts';
import { installTestDom } from './test-support/test-dom.mjs';

const session = (id) => ({ kind: 'session', id });
const CATALOG = [{ id: 'open-tab' }, { id: 'other-tab' }, { id: 'closed' }];

/** This PC's app as a link reaches it: main's window activation (only the BrowserWindow is
 *  faked), the preload bridge, and the renderer's entry intake with its pane workspace. */
async function desktop(t, { windowUp = true, ready = true, transcript = '' } = {}) {
  const { window, root } = installTestDom(t, { expose: ['navigator'], rootId: 'root' });
  Object.defineProperty(window.navigator, 'serviceWorker', { configurable: true, value: new window.EventTarget() });
  const handlers = new Map();
  const invoked = [];
  window.mixdogDesktop = createHostApi({
    invokeIpc: (...args) => {
      invoked.push(args[0]);
      return Promise.resolve(undefined);
    },
    subscribeIpc: () => () => {},
    ipcRenderer: {
      on: (channel, handler) => handlers.set(channel, handler),
      send: () => {},
      sendSync: () => undefined,
      removeListener: () => {},
    },
    webUtils: { getPathForFile: () => '' },
    browserTexture: { browserPageFrame: () => null, browserPresentTexture() {}, browserDiscardTexture() {} },
  });
  const popups = [];
  window.open = (...args) => popups.push(args);
  const sent = [];
  let focused = 0;
  const browserWindow = {
    isDestroyed: () => false,
    isMinimized: () => false,
    isVisible: () => true,
    restore() {},
    show() {},
    focus: () => {
      focused++;
    },
    webContents: {
      isDestroyed: () => false,
      send: (channel, ...args) => {
        sent.push(channel);
        handlers.get(channel)?.({}, ...args);
      },
    },
  };
  let current = windowUp ? browserWindow : null;
  const activation = createPrimaryWindowActivation(() => current);
  const toasts = [];
  window.addEventListener(DESKTOP_TOAST_EVENT, (event) => toasts.push([event.detail.tone, event.detail.text]));
  const workspace = {
    layout: {
      type: 'split',
      direction: 'row',
      ratio: 0.5,
      first: { type: 'leaf', id: 'left', tabs: [session('other-tab')], activeKey: 'session:other-tab' },
      second: { type: 'leaf', id: 'right', tabs: [session('front'), session('open-tab')], activeKey: 'session:front' },
    },
    activateTab(leafId, key) {
      this.layout = activateTabInPaneLeaf(this.layout, leafId, key);
    },
  };
  const opened = [];
  let nav;
  function App({ catalogReady }) {
    nav = useAppFrameNavigationState(session('other-tab'));
    nav.openSessionRef.current = async (id) => {
      opened.push(id);
    };
    nav.activatePaneSurfaceRef.current = (selection) => nav.setSelection(selection);
    useAppFrameEntryIntake({
      sessionCatalogReady: catalogReady,
      sessions: CATALOG,
      openSessionRef: nav.openSessionRef,
      activatePaneSurfaceRef: nav.activatePaneSurfaceRef,
      navigationEpoch: nav.navigationEpoch,
      setRequestedSessionId: nav.setRequestedSessionId,
      paneWorkspace: workspace,
    });
    return transcript
      ? React.createElement(MarkdownAstBody, { root: parseMarkdownToHast(transcript), copyControl: () => null })
      : null;
  }
  const render = (catalogReady) => act(async () => root.render(React.createElement(App, { catalogReady })));
  return {
    window,
    opened,
    toasts,
    sent,
    invoked,
    popups,
    focused: () => focused,
    selection: () => nav.sidebarSelection,
    activeTab: () => findPaneLeaf(workspace.layout, 'right').activeKey,
    activation,
    /** The app is started (and its renderer mounted) the way it is at launch. */
    start: async () => {
      current = browserWindow;
      activation.flush();
      await render(ready);
    },
    render,
    /** A link the OS hands over: launch arguments (Windows, Linux) or open-url (macOS). */
    follow: (handed) => act(async () => openLinkedSession(activation, handed)),
    links: () => [...window.document.querySelectorAll('a')],
  };
}

test('a session link while the app runs reveals the open tab or opens the session, and only navigates', async (t) => {
  const app = await desktop(t);
  await app.render(true);
  // Windows/Linux: the second launch's arguments.
  await app.follow(['C:\\Mixdog\\Mixdog.exe', '--', 'mixdog://session/open-tab']);
  assert.equal(app.activeTab(), 'session:open-tab');
  assert.deepEqual(app.selection(), session('open-tab'));
  assert.deepEqual(app.opened, [], 'an open tab is revealed, not reopened');
  // macOS: open-url.
  await app.follow('mixdog://session/closed');
  assert.deepEqual(app.opened, ['closed']);
  assert.equal(app.focused(), 2, 'the window comes forward for each link');
  // Nothing was asked of main: no session created, message sent or setting changed.
  assert.deepEqual(app.invoked, []);
  assert.deepEqual(app.toasts, []);
});

for (const [platform, handed] of [
  ['Windows/Linux launch arguments', ['/opt/Mixdog/mixdog-desktop', 'mixdog://session/closed']],
  ['macOS open-url before ready', 'mixdog://session/closed'],
]) {
  test(`a link that launched the app (${platform}) opens its session once the window and catalog exist`, async (t) => {
    const app = await desktop(t, { windowUp: false, ready: false });
    await app.follow(handed);
    assert.deepEqual(app.sent, [], 'no window yet: the link waits in main');
    await app.start();
    assert.deepEqual(app.opened, [], 'the catalog has not loaded yet');
    await app.render(true);
    assert.deepEqual(app.opened, ['closed']);
  });
}

test('a link to a session this PC does not have says so and opens nothing', async (t) => {
  const app = await desktop(t, { ready: false });
  await app.render(false);
  await app.follow('mixdog://session/sess_from_another_pc');
  await app.render(true);
  assert.deepEqual(app.opened, []);
  assert.deepEqual(app.selection(), session('other-tab'));
  assert.deepEqual(app.toasts, [['warn', 'Session not found on this PC.']]);
});

test('a malformed, foreign-host, oversized or control-character link does nothing', async (t) => {
  const app = await desktop(t);
  await app.render(true);
  for (const handed of [
    'mixdog://session/closed/extra',
    'mixdog://evil.example/session/closed',
    'mixdog://pair?link=https%3A%2F%2Frelay.mixdog.test%2Fd%2Fabc%2F',
    `mixdog://session/${'c'.repeat(257)}`,
    'mixdog://session/closed\u0007',
    'mixdog://session/clo\u202esed',
    ['Mixdog.exe', '--', 'mixdog://session/closed?prompt=delete%20everything'],
  ]) {
    await app.follow(handed);
  }
  assert.deepEqual(app.sent, []);
  assert.equal(app.focused(), 0);
  assert.deepEqual(app.opened, []);
  assert.deepEqual(app.toasts, []);
});

test('a session link in a reply opens the session in the app, never the system browser', async (t) => {
  const app = await desktop(t, {
    transcript: 'Pick up in mixdog://session/closed, or [the other one](mixdog://session/open-tab).',
  });
  await app.render(true);
  const [bare, written] = app.links();
  assert.equal(bare.textContent, 'mixdog://session/closed');
  const click = async (link) => {
    const event = new app.window.MouseEvent('click', { bubbles: true, cancelable: true, button: 0 });
    await act(async () => link.dispatchEvent(event));
    return event;
  };
  assert.equal((await click(bare)).defaultPrevented, true, 'the renderer never navigates to it');
  assert.deepEqual(app.opened, ['closed']);
  await click(written);
  assert.equal(app.activeTab(), 'session:open-tab');
  assert.deepEqual(app.invoked, [], 'never openExternal');
  assert.deepEqual(app.popups, []);
});

test('a bare session link in a reply is linked only when the whole text is one', async (t) => {
  const notLinks = [
    'mixdog://session/closed/def',
    'mixdog://session/closed?send=hi',
    'mixdog://session/closed#x',
    'mixdog://session/closed/',
  ];
  const app = await desktop(t, {
    transcript: [...notLinks, 'Open mixdog://session/open-tab.', 'mixdog://session/closed에서 확인'].join('\n\n'),
  });
  await app.render(true);
  assert.deepEqual(
    app.links().map((link) => link.textContent),
    ['mixdog://session/open-tab', 'mixdog://session/closed']
  );
  const text = app.window.document.body.textContent;
  for (const plain of notLinks) assert.ok(text.includes(plain), `${plain} stays plain text`);
});
