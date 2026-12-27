import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import { createRoot } from 'react-dom/client';
import { installTestDom } from './test-support/test-dom.mjs';

installTestDom(null, {
  html: '<!doctype html><html><body></body></html>',
  jsdom: {
    url: 'https://mixdog.test/',
  },
  expose: ['HTMLElement'],
});

const { useAgentBrowserSurfaceRequests } = await import('./use-agent-browser-surface-requests.ts');
const { useSessionPaneSurfaces } = await import('./use-session-pane-surfaces.ts');
/** The real surfaces and a child's reveal requests over the panes `owners`
 *  names; `peeksOf(owner)` reads that conversation's child lines. */
async function mountChildReveals(t, pool, owners) {
  const { childSurfacePeeksOf } = await import('./child-surface-peeks.tsx');
  let receive;
  window.mixdogDesktop = {
    onBrowserOpenRequested(listener) {
      receive = listener;
      return () => {};
    },
  };
  const shell = { surfaces: null, ensured: [], selections: [], owners };
  const ownerSources = () => ({ sessions: [], pool });
  function Harness() {
    shell.surfaces = useSessionPaneSurfaces();
    useAgentBrowserSurfaceRequests({
      owners: shell.owners,
      focusedLeafId: shell.owners[0]?.leafId ?? '',
      surfaces: { ...shell.surfaces, browserSurfaces: { ensure: (id) => shell.ensured.push(id) } },
      ownerSources,
      prefetch: async () => {},
      select: (leafId, surface) => shell.selections.push([leafId, surface]),
    });
    return null;
  }
  const host = document.createElement('main');
  document.body.append(host);
  const root = createRoot(host);
  const render = () => act(async () => root.render(React.createElement(Harness)));
  await render();
  t.after(async () => {
    await act(async () => root.unmount());
    host.remove();
  });
  shell.send = (request) => act(async () => receive(request));
  shell.show = async (next) => {
    shell.owners = next;
    await render();
  };
  shell.peeksOf = childSurfacePeeksOf;
  return shell;
}

// The child lines are one store for the app's lifetime: each test names its
// own sessions.
const childPool = (id) => [
  { sessionId: id('kid-1'), parentSessionId: id('boss'), ownerSessionId: id('boss'), title: '시장 조사', tag: 'w1' },
  { sessionId: id('kid-2'), parentSessionId: id('boss'), ownerSessionId: id('boss'), title: '검토', tag: 'w2' },
  { sessionId: id('kid-3'), parentSessionId: id('kid-1'), ownerSessionId: id('boss'), title: '깊이 보기', tag: 'w3' },
];
test("a child's login hand-off opens its handed-over page in the delegating conversation", async (t) => {
  const { borrowedBrowserTab } = await import('./browser-pane-borrowed-tab.ts');
  const id = (name) => `ho-${name}`;
  const shell = await mountChildReveals(t, childPool(id), [{ sessionId: id('boss'), leafId: 'pane-a' }]);
  // The user closed the owner's browser panel; a takeover opens it anyway.
  await act(async () => shell.surfaces.dismissBrowserSurface(id('boss')));
  await shell.send({ sessionId: id('kid-1'), reveal: true, handoff: true, tabId: 'p9', title: 'Sign in' });
  assert.deepEqual(shell.selections, [['pane-a', 'browser']]);
  assert.deepEqual(borrowedBrowserTab(id('boss')), {
    ownerSessionId: id('kid-1'),
    ownerName: '시장 조사',
    tabId: 'p9',
  });
});

test('open policy: agent work never opens the panel, a takeover does, and the "보기" press always does', async () => {
  const { usePaneSideDocks } = await import('./pane-side-dock-state.ts');
  const { revealBrowserPane } = await import('./browser-page-request.ts');
  let receive, surfaces, docks;
  window.mixdogDesktop = {
    onBrowserOpenRequested(listener) {
      receive = listener;
      return () => {};
    },
  };
  function Harness() {
    surfaces = useSessionPaneSurfaces();
    docks = usePaneSideDocks({ leafIds: ['alpha'], groups: [['sourceControl'], ['browser']] });
    useAgentBrowserSurfaceRequests({
      owners: [{ sessionId: 'alpha', leafId: 'alpha' }],
      focusedLeafId: 'alpha',
      surfaces: { ...surfaces, browserSurfaces: { ensure() {} } },
      prefetch: async () => {},
      select: docks.select,
    });
    return null;
  }
  const host = document.createElement('main');
  document.body.append(host);
  const root = createRoot(host);
  try {
    await act(async () => root.render(React.createElement(Harness)));
    // The user is on another dock tab while the agent works: nothing moves.
    await act(async () => docks.select('alpha', 'sourceControl'));
    const original = docks.entryFor('alpha');
    await act(async () => receive({ sessionId: 'alpha', reveal: false }));
    assert.deepEqual(docks.entryFor('alpha'), original, 'keeping the surface live never switches the dock');
    assert.equal(surfaces.sessionSideSurfaces.has('alpha'), false);

    // The transcript's "브라우저 · 보기" opens the panel on its current page.
    await act(async () => revealBrowserPane('alpha'));
    assert.equal(docks.entryFor('alpha').surface, 'browser');
    assert.equal(docks.entryFor('alpha').open, true);
    assert.equal(surfaces.sessionSideSurfaces.get('alpha'), 'browser');

    // The user closes it; a takeover still opens it, because the user must act.
    await act(async () => {
      surfaces.dismissBrowserSurface('alpha');
      docks.setOpen('alpha', false);
    });
    await act(async () => receive({ sessionId: 'alpha', reveal: true }));
    assert.equal(docks.entryFor('alpha').open, false, 'a plain reveal respects the manual close');
    await act(async () => receive({ sessionId: 'alpha', reveal: true, handoff: true }));
    assert.equal(docks.entryFor('alpha').open, true, 'a takeover opens the panel at once');
    assert.equal(docks.entryFor('alpha').surface, 'browser');
    assert.equal(surfaces.sessionSideSurfaces.get('alpha'), 'browser', 'and it stays open after "다 했어요"');

    // Closed again: the user's own press always reopens it.
    await act(async () => {
      surfaces.dismissBrowserSurface('alpha');
      docks.setOpen('alpha', false);
    });
    await act(async () => revealBrowserPane('alpha'));
    assert.equal(docks.entryFor('alpha').open, true);
  } finally {
    await act(async () => root.unmount());
    host.remove();
  }
});
