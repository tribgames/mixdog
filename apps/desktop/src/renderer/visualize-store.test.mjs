import assert from 'node:assert/strict';
import test from 'node:test';

import { onBrowserPageRevealRequested } from './browser-page-request.ts';
import {
  applyVisualizeEvent,
  onVisualizeRevealRequested,
  openVisualizePageLink,
  resetVisualizePanelMemory,
  reopenVisualizeTargets,
  revealVisualizeTab,
  resyncVisualizeStates,
  suppressVisualizeReveal,
  visualizeRevealSuppressed,
  visualizeStateFor,
  useVisualizeAvailable,
} from './visualize-store.ts';

const tab = { id: 'v1', label: 'index.html', revision: 0, panes: [] };

test('a chat card press is the user asking: it lifts the closed rule, selects and reveals', async () => {
  const sent = [];
  const revealed = [];
  const previous = globalThis.window;
  globalThis.window = { mixdogDesktop: { visualizeCommand: async (command) => sent.push(command) } };
  const stop = onVisualizeRevealRequested((sessionId) => revealed.push(sessionId));
  try {
    suppressVisualizeReveal('card-1');
    revealVisualizeTab('card-1', 'v2');
    assert.equal(visualizeRevealSuppressed('card-1'), false);
    assert.deepEqual(revealed, ['card-1']);
    suppressVisualizeReveal('card-2');
    await reopenVisualizeTargets('card-2', 'v1', ['site/index.html'], 'Home');
    assert.equal(visualizeRevealSuppressed('card-2'), false, "main's reveal of the reopen is not swallowed");
    assert.deepEqual(sent, [
      { sessionId: 'card-1', tabId: 'v2', action: 'activate' },
      { sessionId: 'card-2', tabId: 'v1', action: 'reopen', targets: ['site/index.html'], label: 'Home' },
    ]);
  } finally {
    stop();
    globalThis.window = previous;
  }
});

test('a remote reconnect replaces every session with the host snapshot and reveals nothing', () => {
  const reveals = [];
  const stop = onVisualizeRevealRequested((sessionId) => reveals.push(sessionId));
  try {
    applyVisualizeEvent({ sessionId: 'g1', state: { sessionId: 'g1', tabs: [tab], active: 'v1' } });
    applyVisualizeEvent({ sessionId: 'g2', state: { sessionId: 'g2', tabs: [tab], active: 'v1' } });
    const reloaded = { ...tab, revision: 4 };
    resyncVisualizeStates([
      { sessionId: 'g2', tabs: [reloaded], active: 'v1' },
      { sessionId: 'g3', tabs: [], active: null },
    ]);
    assert.deepEqual(visualizeStateFor('g1').tabs, [], 'a session closed during the gap is dropped');
    assert.equal(visualizeStateFor('g2').tabs[0].revision, 4, 'a reload missed during the gap remounts');
    assert.deepEqual(visualizeStateFor('g3').tabs, []);
    assert.deepEqual(reveals, [], 'no version moved and no panel was remembered open: nothing is revealed');
  } finally {
    stop();
  }
});

test('a link the user clicks in a pane opens like a chat web link; a script-posted one opens nothing', (t) => {
  const requests = [];
  const external = [];
  const stop = onBrowserPageRevealRequested((request) => requests.push(request));
  const navigatorDescriptor = Object.getOwnPropertyDescriptor(globalThis, 'navigator');
  const previousWindow = globalThis.window;
  const activation = { isActive: false };
  Object.defineProperty(globalThis, 'navigator', { configurable: true, value: { userActivation: activation } });
  globalThis.window = { mixdogDesktop: { openExternal: async (url) => external.push(url) } };
  t.after(() => {
    stop();
    if (navigatorDescriptor) Object.defineProperty(globalThis, 'navigator', navigatorDescriptor);
    globalThis.window = previousWindow;
  });
  openVisualizePageLink('s3', 'https://example.com/');
  assert.deepEqual(requests, [], 'no user activation');
  activation.isActive = true;
  openVisualizePageLink('s3', 'https://example.com/');
  assert.deepEqual(requests, [{ sessionId: 's3', url: 'https://example.com/' }]);
  // Ctrl/Cmd-click, or no browser pane to reveal: the system browser takes it.
  openVisualizePageLink('s3', 'https://example.net/', true);
  stop();
  openVisualizePageLink('s3', 'https://example.org/');
  assert.deepEqual(requests.length, 1);
  assert.deepEqual(external, ['https://example.net/', 'https://example.org/']);
});

test('startup hydration does not resurrect a tab closed by a live event while the initial snapshot is in flight', async (t) => {
  const React = await import('react');
  const { act } = React;
  const { installTestDom } = await import('./test-support/test-dom.mjs');
  const { dom, root } = installTestDom(t, { rootId: 'root' });
  resyncVisualizeStates([]);
  resetVisualizePanelMemory();
  let pushEvent;
  let resolveStartup;
  dom.window.mixdogDesktop = {
    onVisualizeChanged: (listener) => {
      pushEvent = listener;
      return () => {
        pushEvent = undefined;
      };
    },
    visualizeState: () =>
      new Promise((resolve) => {
        resolveStartup = resolve;
      }),
  };
  let available = null;
  function AvailabilityProbe() {
    available = useVisualizeAvailable();
    return null;
  }
  try {
    await act(async () => root.render(React.createElement(AvailabilityProbe)));
    assert.equal(typeof pushEvent, 'function', 'connect subscribed to live events');
    assert.equal(typeof resolveStartup, 'function', 'startup snapshot read is pending');
    assert.equal(available, false);

    // Live close arrives with no goneOpens while the startup snapshot is still in flight.
    await act(async () => {
      pushEvent({
        sessionId: 'boot-close-race',
        state: { sessionId: 'boot-close-race', tabs: [], active: null },
      });
    });
    assert.deepEqual(
      visualizeStateFor('boot-close-race').tabs.map((item) => item.id),
      []
    );
    assert.equal(available, false);

    // Older startup snapshot resolves carrying the now-closed tab: must not resurrect it.
    await act(async () => {
      resolveStartup([{ sessionId: 'boot-close-race', tabs: [tab], active: 'v1' }]);
      await new Promise((resolve) => setTimeout(resolve, 0));
    });
    assert.deepEqual(
      visualizeStateFor('boot-close-race').tabs.map((item) => item.id),
      [],
      'closed tab is not resurrected by older startup snapshot'
    );
    assert.equal(available, false, 'useVisualizeAvailable stays false');
  } finally {
    await act(async () => root.unmount());
    resyncVisualizeStates([]);
    resetVisualizePanelMemory();
  }
});
