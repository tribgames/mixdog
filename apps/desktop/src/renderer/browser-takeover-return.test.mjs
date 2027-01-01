// A page handed to the user, over the app's own dock, browser panel and approval card: where the panel lies over the
// conversation it is finished from the panel, and its end brings the conversation back.
import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act, useRef, useState } from 'react';

import { installTestDom } from './test-support/test-dom.mjs';
import { waitFor } from './test-support/wait-for.mjs';

installTestDom(null, {
  html: '<!doctype html><html><body><main class="main-panel"></main></body></html>',
  expose: [
    ...['Node', 'Element', 'HTMLElement', 'HTMLInputElement', 'HTMLTextAreaElement', 'HTMLButtonElement'],
    ...['KeyboardEvent', 'Event', 'CustomEvent', 'MutationObserver', 'navigator'],
  ],
});
const { createRoot } = await import('react-dom/client');
const h = React.createElement;
window.requestAnimationFrame = (callback) => window.setTimeout(callback, 0);
window.cancelAnimationFrame = (handle) => window.clearTimeout(handle);
globalThis.IntersectionObserver = window.IntersectionObserver = class {
  observe() {}
  unobserve() {}
  disconnect() {}
};
Object.defineProperty(document, 'visibilityState', { configurable: true, get: () => 'visible' });
document.hasFocus = () => true;
window.Element.prototype.checkVisibility = () => true;
// Nothing is laid out here; where the panel and the card meet, the panel is on top.
document.elementFromPoint = () => document.querySelector('.browser-pane-content');
window.KeyframeEffect = class {};
window.DOMMatrixReadOnly = class {
  m41 = 0;
};
window.Element.prototype.getBoundingClientRect = () => {
  const box = { x: 0, y: 0, left: 0, top: 0, right: 400, bottom: 700, width: 400, height: 700 };
  return { ...box, toJSON: () => box };
};

const ELECTRON = 'Mozilla/5.0 (Windows NT 10.0; Win64; x64) Chrome/140 Electron/43';
const IPHONE = 'Mozilla/5.0 (iPhone; CPU iPhone OS 18_0 like Mac OS X) AppleWebKit/605.1.15';
let agent = ELECTRON;
Object.defineProperty(window.navigator, 'userAgent', { configurable: true, get: () => agent });
/** How wide each pane is, which decides whether its dock stands beside the conversation. */
let paneWidth = 0;
Object.defineProperty(window.HTMLElement.prototype, 'clientWidth', { configurable: true, get: () => paneWidth });
const measuring = new Set();
globalThis.ResizeObserver = window.ResizeObserver = class {
  constructor(callback) {
    this.measure = () => callback([], this);
  }
  observe(target) {
    if (target.matches('.pane-cell')) measuring.add(this.measure);
  }
  unobserve() {}
  disconnect() {
    measuring.delete(this.measure);
  }
};

const { useAppSideDocks } = await import('./use-app-side-docks.ts');
const { useSessionPaneSurfaces } = await import('./use-session-pane-surfaces.ts');
const { useAgentBrowserSurfaceRequests } = await import('./use-agent-browser-surface-requests.ts');
const { useConversationApprovals } = await import('./use-conversation-approvals.tsx');
const { renderPaneSideDockView } = await import('./app-shell-side-dock.tsx');
const { SessionBrowserParkingHost } = await import('./session-browser-surfaces.tsx');
const { browserPaneModule } = await import('./lazy-widgets.ts');
const { showBorrowedBrowserTab } = await import('./browser-pane-borrowed-tab.ts');
const { revealBrowserPane } = await import('./browser-page-request.ts');
await browserPaneModule.load();

const noop = () => {};
const DESCRIPTORS = new Map(['session-diff', 'browser'].map((id) => [id, { id, label: id, icon: () => h('span') }]));
const TAB = { id: 'p4', title: 'Shop', url: 'https://shop.example/', active: true, loading: false, kind: 'page' };
const PAGE = {
  ...{ documentId: 'p4:1', frameId: 'f', webContentsId: 7, url: TAB.url, title: TAB.title, loading: false },
  ...{ canGoBack: false, canGoForward: false, width: 0, height: 0, viewportWidth: 0, viewportHeight: 0, tabs: [TAB] },
};
const captcha = (session, more = {}) => ({
  ...{ id: `ask-${session}`, name: 'handoff_user', kind: 'takeover', sessionId: session },
  takeover: { surface: 'browser', instructions: 'Solve the CAPTCHA', tab: 'P4', url: TAB.url, ...more },
});
const ELSEWHERE = { approved: true, device: 'DESKTOP-7' };

function Conversation({ snapshot }) {
  const { approvalDock } = useConversationApprovals(snapshot, useRef(snapshot.sessionId));
  return h(
    'section',
    { className: 'conversation composer-region' },
    h('div', { className: 'composer-island-approval' }, approvalDock),
    h('form', { className: 'composer composer-input-row' }, h('textarea'))
  );
}

/** Conversation `session`, its dock and its browser, on a phone or in a pane `width` wide of this PC; `beside`: another
 *  conversation in a pane of its own, `child`: a session it delegated to. */
async function mountPane(t, session, options = {}) {
  const { phone = false, width = 560, stopped = async () => true, beside = '', child = '' } = options;
  const pool = [{ sessionId: child, parentSessionId: session, ownerSessionId: session, title: 'Child' }];
  agent = phone ? IPHONE : ELECTRON;
  paneWidth = phone ? 390 : width;
  document.documentElement.toggleAttribute('data-mixdog-mobile-tabs', phone);
  window.localStorage.clear();
  const pane = { answers: [], reply: async () => true };
  let open;
  let frame;
  window.mixdogDesktop = {
    onBrowserOpenRequested: (listener) => {
      open ??= listener;
      return noop;
    },
    subscribeActivityRailPins: () => noop,
    readActivityRailPins: async () => null,
    resolveToolApprovalForSession: (...answer) => {
      pane.answers.push(answer);
      return pane.reply();
    },
    ...(phone
      ? {
          remoteBrowserStream: async () => {},
          remoteBrowserStreamAck: noop,
          remoteBrowserSessionTabs: true,
          remoteBrowserControl: async () => {},
          onRemoteBrowserFrame: (listener) => {
            frame = listener;
            return noop;
          },
        }
      : {
          takeoverReady: stopped,
          browserPageFrame: () => new Promise(noop),
          browserPageMetadata: async () => ({ ...PAGE }),
          browserPageControl: async () => {},
          browserSetActiveGuest: async () => {},
          browserPresentNative: async () => ({ enabled: false, shown: false, focused: false }),
        }),
  };
  function App() {
    const [snapshots, setSnapshots] = useState({});
    const [visited, visit] = useState(session);
    const leaves = [visited, beside].filter(Boolean).map((id, index) => ({
      ...{ type: 'leaf', id: `L${index + 1}`, tabs: [{ kind: 'session', id }], activeKey: `session:${id}` },
    }));
    const paneWorkspace = { leaves, focusedLeafId: 'L1', focusLeaf: noop };
    const surfaces = useSessionPaneSurfaces();
    const docks = useAppSideDocks({ paneWorkspace, sessionSurfaces: surfaces, applySidebarOpen: noop });
    const owners = leaves.map((leaf) => ({ sessionId: leaf.tabs[0].id, leafId: leaf.id }));
    useAgentBrowserSurfaceRequests({
      ...{ owners, focusedLeafId: 'L1', surfaces },
      ...{ ownerSources: () => ({ sessions: [], pool }), prefetch: async () => {}, select: docks.paneSideDocks.select },
    });
    const show = (next) => setSnapshots((current) => ({ ...current, [next.sessionId]: next }));
    Object.assign(pane, { show, surfaces, docks, visit });
    const renderLeaf = (leaf) => {
      const sessionId = leaf.tabs[0].id;
      const dock = renderPaneSideDockView(leaf, leaf.id === 'L1', {
        ...{ paneWorkspace, sessionSurfaces: surfaces, paneSideDocks: docks.paneSideDocks },
        ...{ workbenchSideLayout: docks.workbenchSideLayout, sideViewPlaces: docks.sideViewPlaces },
        ...{ closePaneRightRegion: docks.closePaneRightRegion, sideViewDescriptors: DESCRIPTORS, dockBodyWarm: false },
        ...{ paneProjectPathFor: () => '', renderRightView: () => null, renderFileProblems: () => null, sessions: [] },
        ...{ sideFileGuard: {}, openFileTab: noop, selectWorkbenchSideView: noop, sessionsReady: true },
      });
      const snapshot = snapshots[sessionId] ?? { sessionId, items: [] };
      const conversation = h(Conversation, { key: sessionId, snapshot });
      return h('div', { key: leaf.id, className: 'pane-cell', 'data-pane-id': leaf.id }, conversation, dock);
    };
    const parking = h(SessionBrowserParkingHost, { controller: surfaces.browserSurfaces });
    return h(React.Fragment, null, leaves.map(renderLeaf), parking);
  }
  const root = createRoot(document.querySelector('main'));
  await act(async () => root.render(h(App)));
  t.after(async () => {
    await act(async () => root.unmount());
    agent = ELECTRON;
    document.documentElement.removeAttribute('data-mixdog-mobile-tabs');
  });
  const settle = () => act(async () => new Promise((resolve) => setTimeout(resolve, 60)));
  return Object.assign(pane, {
    settle,
    shown: (leaf = 'L1') => document.querySelector(`[data-pane-id="${leaf}"] .pane-side-dock`).dataset.open === 'true',
    composer: () => document.querySelector('form.composer textarea'),
    done: (viewer = session) =>
      document.querySelector(`[data-browser-session-id="${viewer}"] .browser-remote-takeover button`),
    resize: async (next) => {
      paneWidth = next;
      await act(async () => {
        for (const measure of [...measuring]) measure();
      });
      await settle();
    },
    /** The user's own way to the panel, or the PC's for a page of session `of` that waits. */
    reveal: async (handoff = true, of = session) => {
      await act(async () => open({ sessionId: of, reveal: true, ...(handoff ? { handoff, tabId: 'p4' } : {}) }));
      await settle();
      if (phone) await act(async () => frame({ sessionId: of, seq: 1, ...PAGE }));
      await settle();
    },
    ask: (approval) => act(async () => pane.show({ sessionId: session, items: [], toolApproval: approval })),
    /** The conversation hears how it ended; null: that it is gone, and not how. */
    hear: async (approval, result = ELSEWHERE) => {
      await act(async () =>
        pane.show({
          ...{ sessionId: session, items: [], toolApproval: null },
          ...(result ? { toolApprovalResult: { id: approval.id, ...result } } : {}),
        })
      );
      await settle();
    },
    press: async (button) => {
      await act(async () => button.click());
      await settle();
    },
    cardButton: (label) =>
      [...document.querySelectorAll('.approval-prompt .approval-button')].find((button) =>
        button.textContent.includes(label)
      ),
  });
}

const PLACES = [
  ['a phone', { phone: true }],
  ['a pane too narrow for both', { width: 560 }],
];
for (const [place, options] of PLACES) {
  test(`${place}: a CAPTCHA is finished from the panel over the conversation, which comes back`, async (t) => {
    const session = `done-${options.phone ? 'phone' : 'narrow'}`;
    const pane = await mountPane(t, session, options);
    // Open before the page was handed over, over a view of the dock.
    await act(async () => pane.surfaces.setSessionPanelView(session, 'session-diff'));
    await pane.reveal(false);
    const approval = captcha(session);
    await pane.ask(approval);
    await pane.reveal();
    await waitFor(pane.done);
    assert.equal(document.querySelector('.browser-remote-takeover p').textContent, "Press Done once you've finished");
    assert.equal(pane.shown(), true);

    pane.done().focus();
    await pane.press(pane.done());
    assert.deepEqual(pane.answers, [[session, approval.id, { approved: true, response: 'done' }]]);
    assert.equal(pane.shown(), false, 'no panel is left over the conversation');
    await pane.hear(approval);
    assert.equal(document.activeElement === pane.composer(), !options.phone, 'a phone raises no keyboard');
    assert.equal(pane.surfaces.browserAutoRevealSuppressed.current.has(session), false);
    await pane.reveal(false);
    assert.equal(pane.shown(), true, 'the agent can show its page again');
  });

  test(`${place}: Cancel on the card brings the conversation back as well`, async (t) => {
    const session = `cancel-${options.phone ? 'phone' : 'narrow'}`;
    const pane = await mountPane(t, session, options);
    await pane.ask(captcha(session));
    await pane.reveal();
    assert.equal(pane.shown(), true);
    await pane.press(pane.cardButton('Cancel'));
    assert.equal(pane.answers[0][2].approved, false);
    assert.equal(pane.shown(), false);
  });
}

test('beside the conversation the browser stays, and the card alone has Done', async (t) => {
  const pane = await mountPane(t, 'beside', { width: 1400 });
  await pane.ask(captcha('beside'));
  await pane.reveal();
  assert.equal(pane.done(), null);
  await pane.press(pane.cardButton('Done'));
  assert.equal(pane.answers.length, 1);
  await pane.hear(captcha('beside'));
  assert.equal(pane.shown(), true);
});

test('Done waits in the panel, as on the card, until the agent has stopped', async (t) => {
  let stop;
  const stopped = () => new Promise((resolve) => (stop = resolve));
  const pane = await mountPane(t, 'stopping', { stopped });
  await pane.ask(captcha('stopping'));
  await pane.reveal();
  await waitFor(pane.done);
  assert.equal(pane.done().disabled, true);
  await act(async () => stop(true));
  assert.equal(pane.done().disabled, false);
});

test('a step that ends in a value leads back to its card, which goes on waiting', async (t) => {
  const pane = await mountPane(t, 'value', { phone: true });
  const approval = captcha('value', { value: { requestId: 'secret_step-1', name: 'token', destination: '' } });
  await pane.ask(approval);
  await pane.reveal();
  await waitFor(pane.done);
  await pane.press(pane.done());
  assert.deepEqual(pane.answers, []);
  assert.equal(pane.shown(), false);
  await act(async () => revealBrowserPane('value'));
  await pane.settle();
  assert.equal(pane.shown(), true, 'the card opens its page again');
  await pane.hear(approval);
  assert.equal(pane.shown(), false, 'and its end elsewhere is heard as any other');
});

test('ended elsewhere, only the phone’s panel that came up for it goes', async (t) => {
  for (const [session, options, opened, result, stays] of [
    ['away-phone', { phone: true }, 'by the card', ELSEWHERE, false],
    ['lost-phone', { phone: true }, 'by the card', null, true],
    ['own-phone', { phone: true }, 'before', ELSEWHERE, true],
    ['early-phone', { phone: true }, 'ahead of the card', ELSEWHERE, false],
    ['switched-phone', { phone: true }, 'and another chat seen', ELSEWHERE, false],
    ['away-narrow', { width: 560 }, 'by the card', ELSEWHERE, true],
  ]) {
    await t.test(`${session}: opened ${opened}`, async (one) => {
      const pane = await mountPane(one, session, options);
      if (opened === 'before') await pane.reveal(false);
      if (opened === 'ahead of the card') await pane.reveal();
      const approval = captcha(session);
      await pane.ask(approval);
      if (opened !== 'ahead of the card') await pane.reveal();
      if (opened === 'and another chat seen') {
        for (const chat of ['another-chat', session]) await act(async () => pane.visit(chat));
        await pane.settle();
      }
      assert.equal(pane.shown(), true);
      await pane.hear(approval, result);
      assert.equal(pane.shown(), stays);
    });
  }
});

test('a child’s page beside two conversations is finished in the one whose Done is pressed', async (t) => {
  for (const pressed of ['child', 'parent']) {
    await t.test(pressed, async (one) => {
      const ids = { child: `child-${pressed}`, parent: `parent-${pressed}` };
      const pane = await mountPane(one, ids.child, { beside: ids.parent });
      const approval = captcha(ids.child);
      await pane.ask(approval);
      const copy = { ...approval, surfaceSessionId: ids.parent };
      await act(async () => pane.show({ sessionId: ids.parent, items: [], toolApproval: copy }));
      await pane.reveal();
      await act(async () => {
        showBorrowedBrowserTab(ids.parent, { ownerSessionId: ids.child, ownerName: 'Child', tabId: 'p4' });
        revealBrowserPane(ids.parent);
      });
      await waitFor(() => pane.done(ids.child) && pane.done(ids.parent));
      await pane.press(pane.done(ids[pressed]));
      assert.deepEqual(pane.answers, [[ids[pressed], approval.id, { approved: true, response: 'done' }]]);
      assert.deepEqual([pane.shown('L1'), pane.shown('L2')], [pressed !== 'child', pressed !== 'parent']);
    });
  }
});

test('a second page handed over as the first ends keeps its panel', async (t) => {
  const following = (session) => ({ ...captcha(session), id: `next-${session}` });
  const told = (session) => ({
    ...{ sessionId: session, items: [], toolApproval: following(session) },
    toolApprovalResult: { id: captcha(session).id, ...ELSEWHERE },
  });
  await t.test('ended elsewhere', async (one) => {
    const pane = await mountPane(one, 'next-away', { phone: true });
    await pane.ask(captcha('next-away'));
    await pane.reveal();
    await act(async () => pane.show(told('next-away')));
    await pane.settle();
    assert.equal(pane.shown(), true);
    await pane.hear(following('next-away'));
    assert.equal(pane.shown(), false, 'the panel was there for both');
  });
  await t.test('ended elsewhere, the second shown ahead of its card', async (one) => {
    const pane = await mountPane(one, 'next-early', { phone: true, child: 'next-child' });
    await pane.ask(captcha('next-early'));
    await pane.reveal();
    await pane.reveal(true, 'next-child');
    await pane.hear(captcha('next-early'));
    assert.equal(pane.shown(), true);
    await pane.ask({ ...captcha('next-child'), surfaceSessionId: 'next-early' });
    await pane.hear(captcha('next-child'));
    assert.equal(pane.shown(), false);
  });
  await t.test('ended here, its answer confirmed after the second came', async (one) => {
    const pane = await mountPane(one, 'next-here');
    let confirm;
    pane.reply = () => new Promise((resolve) => (confirm = resolve));
    await pane.ask(captcha('next-here'));
    await pane.reveal();
    await waitFor(pane.done);
    await pane.press(pane.done());
    await act(async () => pane.show(told('next-here')));
    await act(async () => confirm(true));
    await pane.settle();
    assert.equal(pane.shown(), true);
    pane.reply = async () => true;
    await pane.press(pane.done());
    assert.equal(pane.answers.at(-1)[1], following('next-here').id);
    assert.equal(pane.shown(), false);
  });
});

test('Done that the PC refuses leaves the page and says so', async (t) => {
  const pane = await mountPane(t, 'refused', { phone: true });
  pane.reply = async () => false;
  await pane.ask(captcha('refused'));
  await pane.reveal();
  await waitFor(pane.done);
  await pane.press(pane.done());
  assert.equal(pane.shown(), true);
  assert.ok(document.querySelector('.browser-remote-takeover p[data-failed]'));
  pane.reply = async () => true;
  await pane.press(pane.done());
  assert.equal(pane.shown(), false);
});

test('Done follows the panel as a resize lays it over the conversation or beside it', async (t) => {
  const pane = await mountPane(t, 'resized', { width: 1400 });
  await pane.ask(captcha('resized'));
  await pane.reveal();
  for (const [width, covers] of [
    [560, true],
    [1400, false],
    [560, true],
  ]) {
    await pane.resize(width);
    assert.equal(Boolean(pane.done()), covers, `${width}px`);
  }
  await pane.press(pane.done());
  assert.equal(pane.shown(), false);
});
