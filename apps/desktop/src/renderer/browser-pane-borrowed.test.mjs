import assert from 'node:assert/strict';
import test from 'node:test';

import React, { act } from 'react';
import { createRoot } from 'react-dom/client';
import { installTestDom } from './test-support/test-dom.mjs';

installTestDom(null, {
  html: '<!doctype html><html><body></body></html>',
  jsdom: { url: 'https://mixdog.test/' },
  expose: ['Element', 'HTMLElement', 'KeyboardEvent', 'Event', 'CustomEvent', 'navigator'],
});
window.requestAnimationFrame = (callback) => window.setTimeout(callback, 0);
window.cancelAnimationFrame = (handle) => window.clearTimeout(handle);
window.HTMLElement.prototype.attachEvent = () => {};
window.HTMLElement.prototype.detachEvent = () => {};
globalThis.ResizeObserver = window.ResizeObserver = class {
  observe() {}
  unobserve() {}
  disconnect() {}
};
globalThis.MutationObserver ??= window.MutationObserver;
Object.defineProperty(document, 'visibilityState', { configurable: true, get: () => 'visible' });
Object.defineProperty(window.navigator, 'userAgent', { configurable: true, get: () => 'Mozilla/5.0 Electron/30' });

const { default: BrowserPane } = await import('./BrowserPane.lazy.tsx');
const { borrowedBrowserTab, clearBorrowedBrowserTab, showBorrowedBrowserTab } = await import(
  './browser-pane-borrowed-tab.ts'
);
const { PANE_DOCK_CLOSE_EVENT } = await import('./pane-dock-chrome.tsx');
const { holdBrowserTakeover } = await import('./browser-takeover-input.ts');

const wait = (ms = 10) => new Promise((resolve) => setTimeout(resolve, ms));
const flush = () => act(async () => wait(120));

const OWNER_TAB = {
  id: 'p4',
  title: 'OpenDART',
  url: 'https://opendart.example/',
  active: true,
  loading: false,
  kind: 'page',
};

/** The bot conversation `conv` showing task session `task`'s tab p4. */
async function mountBorrowed() {
  const owner = { tabs: [OWNER_TAB] };
  const framed = [];
  let openListener = null;
  window.mixdogDesktop = {
    browserPageFrame: async (sessionId) => {
      framed.push(sessionId);
      return {
        frameId: `f-${owner.tabs.length}`,
        documentId: 'p4:1',
        webContentsId: 7,
        url: OWNER_TAB.url,
        title: OWNER_TAB.title,
        loading: false,
        canGoBack: false,
        canGoForward: false,
        width: 100,
        height: 50,
        viewportWidth: 100,
        viewportHeight: 50,
        tabs: owner.tabs,
      };
    },
    browserPageControl: async () => {},
    browserSetActiveGuest: async () => {},
    browserPresentNative: async () => ({ enabled: false, shown: false }),
    onBrowserOpenRequested: (listener) => {
      openListener = listener;
      return () => {
        openListener = null;
      };
    },
    openExternal: async () => {},
  };
  showBorrowedBrowserTab('conv', { ownerSessionId: 'task', ownerName: '예측', tabId: 'p4' });
  const closes = [];
  const onClose = (event) => closes.push(event.detail);
  window.addEventListener(PANE_DOCK_CLOSE_EVENT, onClose);
  const host = document.createElement('main');
  document.body.append(host);
  const root = createRoot(host);
  await act(async () =>
    root.render(React.createElement(BrowserPane, { sessionId: 'conv', active: true, foreground: true }))
  );
  await flush();
  await flush();
  return {
    host,
    owner,
    framed,
    closes,
    open: (request) => act(async () => openListener?.(request)),
    tabTitle: () => host.querySelector('[role="tab"]')?.textContent ?? null,
    unmount: async () => {
      window.removeEventListener(PANE_DOCK_CLOSE_EVENT, onClose);
      clearBorrowedBrowserTab('conv');
      await act(async () => root.unmount());
      host.remove();
    },
  };
}

test("closing the owner's last tab closes the borrowed panel", async () => {
  const view = await mountBorrowed();
  try {
    assert.equal(view.tabTitle(), '예측 · OpenDART');
    assert.deepEqual(view.closes, []);
    assert.ok(view.framed.length > 0);
    assert.ok(
      view.framed.every((sessionId) => sessionId === 'task'),
      'the viewer never reads (or makes) a page of its own'
    );
    // The owner closes p4, its last tab: the host now sends an empty list.
    view.owner.tabs = [];
    await flush();
    await flush();
    assert.deepEqual(view.closes, [{ surface: 'browser', sessionId: 'conv' }]);
  } finally {
    await view.unmount();
  }
});

test("the Chrome import asked for in the viewer's conversation opens over a borrowed page", async () => {
  const { requestBrowserImport } = await import('./browser-page-request.ts');
  const view = await mountBorrowed();
  try {
    window.mixdogDesktop.browserProfileImportSources = async () => [];
    assert.equal(view.host.querySelector('[role="dialog"]'), null);
    await act(async () => requestBrowserImport('conv'));
    await flush();
    assert.ok(view.host.querySelector('[role="dialog"]'));
  } finally {
    await view.unmount();
  }
});

test("a paired client streams the borrowed owner's page, not the viewer's own", async () => {
  const streams = [];
  window.mixdogDesktop = {
    remoteBrowserStream: async (sessionId, options) => {
      streams.push([sessionId, options]);
    },
    remoteBrowserStreamAck() {},
    onRemoteBrowserFrame: () => () => {},
    remoteBrowserControl: async () => {},
    onBrowserOpenRequested: () => () => {},
    openExternal: async () => {},
  };
  showBorrowedBrowserTab('conv', { ownerSessionId: 'task', ownerName: '예측', tabId: 'p4' });
  const host = document.createElement('main');
  document.body.append(host);
  const root = createRoot(host);
  try {
    await act(async () =>
      root.render(React.createElement(BrowserPane, { sessionId: 'conv', active: true, foreground: true }))
    );
    await flush();
    const started = streams.filter(([, options]) => options).map(([sessionId]) => sessionId);
    assert.ok(started.length > 0);
    assert.ok(
      started.every((sessionId) => sessionId === 'task'),
      `streamed ${started.join(',')}`
    );
  } finally {
    await act(async () => root.unmount());
    clearBorrowedBrowserTab('conv');
    host.remove();
  }
});

test("a paired client's borrowed tab ✕ only dismisses the view: the child's real tab stays (session tabs on)", async () => {
  const controls = [];
  window.mixdogDesktop = {
    remoteBrowserStream: async () => {},
    remoteBrowserStreamAck() {},
    onRemoteBrowserFrame: () => () => {},
    remoteBrowserSessionTabs: true,
    remoteBrowserControl: async (sessionId, input) => {
      controls.push([sessionId, input.type]);
      return input.type === 'close-tab' ? { remainingTabs: 0 } : undefined;
    },
    onBrowserOpenRequested: () => () => {},
    openExternal: async () => {},
  };
  const agent = Object.getOwnPropertyDescriptor(window.navigator, 'userAgent');
  Object.defineProperty(window.navigator, 'userAgent', {
    configurable: true,
    value: 'Mozilla/5.0 (iPhone; CPU iPhone OS 18_0 like Mac OS X) AppleWebKit/605.1.15',
  });
  showBorrowedBrowserTab('conv', { ownerSessionId: 'task', ownerName: '예측', tabId: 'p4' });
  const closes = [];
  const onClose = (event) => closes.push(event.detail);
  window.addEventListener(PANE_DOCK_CLOSE_EVENT, onClose);
  const host = document.createElement('main');
  document.body.append(host);
  const root = createRoot(host);
  try {
    await act(async () =>
      root.render(React.createElement(BrowserPane, { sessionId: 'conv', active: true, foreground: true }))
    );
    await flush();
    await act(async () => host.querySelector('.browser-tab-close').click());
    await flush();
    assert.deepEqual(
      controls.filter(([, type]) => type === 'close-tab'),
      [],
      "the child's tab is not closed"
    );
    assert.deepEqual(closes, [{ surface: 'browser', sessionId: 'conv' }]);
  } finally {
    window.removeEventListener(PANE_DOCK_CLOSE_EVENT, onClose);
    if (agent) Object.defineProperty(window.navigator, 'userAgent', agent);
    else delete window.navigator.userAgent;
    await act(async () => root.unmount());
    clearBorrowedBrowserTab('conv');
    host.remove();
  }
});

test("a paired client's borrowed dock closes through the viewer's own dock", async () => {
  const streams = [];
  window.mixdogDesktop = {
    remoteBrowserStream: async (sessionId, options) => {
      streams.push([sessionId, options]);
    },
    remoteBrowserStreamAck() {},
    onRemoteBrowserFrame: () => () => {},
    remoteBrowserControl: async () => {},
    onBrowserOpenRequested: () => () => {},
    openExternal: async () => {},
  };
  const agent = Object.getOwnPropertyDescriptor(window.navigator, 'userAgent');
  Object.defineProperty(window.navigator, 'userAgent', {
    configurable: true,
    value: 'Mozilla/5.0 (iPhone; CPU iPhone OS 18_0 like Mac OS X) AppleWebKit/605.1.15',
  });
  showBorrowedBrowserTab('conv', { ownerSessionId: 'task', ownerName: '예측', tabId: 'p4' });
  const closes = [];
  const onClose = (event) => closes.push(event.detail);
  window.addEventListener(PANE_DOCK_CLOSE_EVENT, onClose);
  const host = document.createElement('main');
  document.body.append(host);
  const root = createRoot(host);
  const render = () =>
    act(async () =>
      root.render(React.createElement(BrowserPane, { sessionId: 'conv', active: true, foreground: true }))
    );
  const live = () => streams.filter(([, options]) => options).map(([sessionId]) => sessionId);
  try {
    await render();
    await flush();
    assert.equal(live().at(-1), 'task');
    await act(async () => host.querySelector('.dock-header-close').click());
    // The close is addressed to the viewer's own dock, whose dismissal then
    // drops the borrow (agent-browser-surface-requests.test.mjs).
    assert.deepEqual(closes, [{ surface: 'browser', sessionId: 'conv' }]);
  } finally {
    window.removeEventListener(PANE_DOCK_CLOSE_EVENT, onClose);
    if (agent) Object.defineProperty(window.navigator, 'userAgent', agent);
    else delete window.navigator.userAgent;
    await act(async () => root.unmount());
    clearBorrowedBrowserTab('conv');
    host.remove();
  }
});

const PHONE_AGENT = 'Mozilla/5.0 (iPhone; CPU iPhone OS 18_0 like Mac OS X) AppleWebKit/605.1.15';
/** A sign-in's card in conversation `conv` holds the page like this (ApprovalCard.tsx). */
const SIGN_IN = { tab: 'P4', request: { id: 'ask-1', viewer: 'conv', favicon: '' } };

/** A paired client whose conversation `conv` shows the page of `owner`, asked to sign in there. `held`: what else the PC
 *  says of that page; `desktop`: what else it offers; `open`: the panel is open from the start. */
async function mountSignIn(
  body,
  { phone = false, owner = 'task', card = SIGN_IN, oldHost = false, held = {}, desktop = {}, open = true } = {}
) {
  const view = { answers: [], resyncs: [], streams: [], frame: null, reply: async () => true };
  // What the PC mirrors to its clients under `loginTakeover`.
  let mirrored = oldHost ? undefined : { [owner]: { id: 'ask-1', opened: true, ...held } };
  let push = () => {};
  const entry = () => mirrored && { section: 'hostState', key: 'loginTakeover', value: mirrored };
  window.mixdogDesktop = {
    remoteBrowserStream: async (sessionId, options) => {
      view.streams.push([sessionId, options]);
    },
    remoteBrowserStreamAck() {},
    onRemoteBrowserFrame: (listener) => {
      view.frame = listener;
      return () => {};
    },
    remoteBrowserSessionTabs: true,
    remoteBrowserControl: async () => {},
    onBrowserOpenRequested: () => () => {},
    openExternal: async () => {},
    ...desktop,
    resolveToolApprovalForSession: (...args) => {
      view.answers.push(args);
      return view.reply();
    },
    resyncSessionState: async (...args) => {
      view.resyncs.push(args);
      return true;
    },
    sections: {
      snapshot: async () => ({ entries: entry() ? [entry()] : [] }),
      subscribe: (listener) => {
        push = listener;
        return () => {};
      },
    },
  };
  view.mirror = (value) =>
    act(async () => {
      mirrored = value;
      push({ kind: 'sections', changes: [{ section: 'hostState', key: 'loginTakeover', entry: entry() ?? null }] });
    });
  const agent = Object.getOwnPropertyDescriptor(window.navigator, 'userAgent');
  if (phone) Object.defineProperty(window.navigator, 'userAgent', { configurable: true, value: PHONE_AGENT });
  if (owner !== 'conv') showBorrowedBrowserTab('conv', { ownerSessionId: owner, ownerName: '예측', tabId: 'p4' });
  let release = () => {};
  view.ask = (next) =>
    act(async () => {
      release();
      release = next ? holdBrowserTakeover(owner, next.tab, next.request) : () => {};
    });
  view.show = (tabId, tabs = [{ ...OWNER_TAB, id: tabId }]) =>
    act(async () =>
      view.frame({
        sessionId: owner,
        seq: 1,
        frameId: 'f',
        documentId: `${tabId}:1`,
        url: OWNER_TAB.url,
        title: OWNER_TAB.title,
        loading: false,
        canGoBack: false,
        canGoForward: false,
        width: 0,
        height: 0,
        viewportWidth: 0,
        viewportHeight: 0,
        tabs,
      })
    );
  const host = document.createElement('main');
  document.body.append(host);
  const root = createRoot(host);
  view.host = host;
  view.row = () => host.querySelector('.browser-remote-takeover');
  view.done = () => view.row().querySelector('button');
  view.press = () => act(async () => view.done().click());
  view.failure = () => view.row()?.querySelector('p[data-failed]')?.textContent ?? '';
  view.open = async () => {
    await act(async () =>
      root.render(React.createElement(BrowserPane, { sessionId: 'conv', active: true, foreground: true }))
    );
    await flush();
    await view.show('p4');
  };
  try {
    await view.ask(card);
    if (open) await view.open();
    await body(view);
  } finally {
    await act(async () => root.unmount());
    await view.ask(null);
    clearBorrowedBrowserTab('conv');
    host.remove();
    if (agent) Object.defineProperty(window.navigator, 'userAgent', agent);
    else delete window.navigator.userAgent;
  }
}

for (const phone of [true, false]) {
  const client = phone ? 'the phone' : 'a paired PC';
  test(`${client} finishes a child's sign-in under its page: Done answers the conversation's request once`, async () => {
    await mountSignIn(
      async (view) => {
        const row = view.row();
        assert.ok(row, 'the page is handed over');
        assert.equal(row.previousElementSibling.className, 'browser-remote-stage', 'the page ends above the row');
        const keyboard = view.host.querySelector('.browser-remote-keyboard');
        assert.equal(row.nextElementSibling, phone ? keyboard : null);
        assert.equal(Boolean(row.compareDocumentPosition(keyboard) & window.Node.DOCUMENT_POSITION_PRECEDING), !phone);

        let settle;
        view.reply = () => new Promise((resolve) => (settle = resolve));
        await view.press();
        assert.equal(view.done().disabled, true);
        assert.equal(row.getAttribute('aria-busy'), 'true');
        await view.press();
        assert.deepEqual(view.answers, [['conv', 'ask-1', { approved: true, response: 'done' }]]);
        await act(async () => settle(true));
        assert.equal(view.row(), null, 'an accepted answer ends the row before the conversation catches up');
        assert.equal(view.streams.at(-1)[1] !== null, true, 'the page stays on view');
      },
      { phone }
    );
  });
}

test('a refused or failed Done says so and can be pressed again; the row leaves with its request', async () => {
  await mountSignIn(async (view) => {
    view.reply = async () => false;
    await view.press();
    assert.equal(view.done().disabled, false);
    assert.match(view.failure(), /could not be saved/);
    assert.deepEqual(view.resyncs, [['conv', { fresh: true }]], 'the conversation is read again');

    let fail;
    view.reply = () => new Promise((_resolve, reject) => (fail = reject));
    await view.press();
    assert.equal(view.failure(), '', 'a new try starts clean');
    await act(async () => fail(new Error('the connection was interrupted')));
    assert.match(view.failure(), /could not be saved/);
    assert.equal(view.answers.length, 2);

    // Answered on the PC, expired, or its turn stopped: the card's hold ends.
    await view.ask(null);
    assert.equal(view.row(), null);
    assert.ok(view.host.querySelector('.browser-remote-content'));
    assert.equal(view.streams.at(-1)[1] !== null, true);
  });
});

test('only the handed-over tab carries the row, or the tab that replaced it', async () => {
  await mountSignIn(async (view) => {
    const other = { ...OWNER_TAB, id: 'p7' };
    await view.show('p7', [{ ...OWNER_TAB, active: false }, other]);
    assert.equal(view.row(), null, 'another tab while the handed-over one is still open');
    await view.show('p4', [OWNER_TAB, { ...other, active: false }]);
    assert.ok(view.row());
    await view.show('p9', [{ ...OWNER_TAB, id: 'p9' }]);
    assert.ok(view.row(), 'opened again under a new id');
  });
});

test('a sign-in of the conversation itself, an unnamed tab and a later request each get the row', async () => {
  const own = { ...SIGN_IN, tab: '' };
  await mountSignIn(
    async (view) => {
      assert.ok(view.row());
      await view.ask({ ...own, request: { ...own.request, id: 'ask-2' } });
      assert.equal(view.row(), null, 'the PC has not said it handed this one over');
      await view.mirror({ conv: { id: 'ask-2', opened: false } });
      await view.press();
      assert.equal(view.answers.at(-1)[1], 'ask-2');
    },
    { owner: 'conv', card: own }
  );
});

test('no row for another kind of takeover, or from a PC that does not report sign-ins', async () => {
  await mountSignIn(async (view) => assert.equal(view.row(), null), { card: { tab: 'p4' } });
  await mountSignIn(async (view) => assert.equal(view.row(), null), { oldHost: true, phone: true });
});

test('no Done under a page whose provider refused the sign-in, until the page is another', async () => {
  for (const phone of [true, false]) {
    await mountSignIn(
      async (view) => {
        assert.equal(view.row(), null);
        await view.mirror({ task: { id: 'ask-1', opened: true } });
        assert.ok(view.done());
        await view.mirror({ task: { id: 'ask-1', opened: true, refusedProvider: 'Google' } });
        assert.equal(view.row(), null);
      },
      { phone, held: { refusedProvider: 'Google' } }
    );
  }
});

test('an import asked for opens nothing on a PC that has none', async () => {
  const { requestBrowserImport } = await import('./browser-page-request.ts');
  const importing = { browserProfileImportSources: async () => [] };
  for (const desktop of [{}, importing]) {
    await mountSignIn(
      async (view) => {
        await act(async () => requestBrowserImport('conv'));
        await flush();
        assert.equal(view.host.querySelector('.browser-import-dialog') !== null, desktop === importing);
      },
      { phone: true, desktop }
    );
  }
});

for (const phone of [true, false]) {
  const client = phone ? 'the phone' : 'a paired PC';
  test(`${client}: Import on a refused sign-in's card opens the import dialog in the view, for the PC, and says to approve it there`, async (t) => {
    const chrome = {
      id: 'chrome',
      name: 'Google Chrome',
      profiles: [{ id: 'Default', name: '길동' }],
      supports: { passwords: false, cookies: true, history: false },
    };
    const jobs = [];
    const desktop = {
      browserProfileImportSources: async () => [chrome],
      onBrowserProfileImportProgress: () => () => {},
      browserProfileImportStart: (request) => new Promise((resolve) => jobs.push({ request, resolve })),
    };
    const refused = { refusedProvider: 'Google' };
    const { ApprovalCard } = await import('./ApprovalCard.tsx');
    const { onBrowserPageRevealRequested } = await import('./browser-page-request.ts');
    t.mock.timers.enable({ apis: ['Date'], now: Date.now() });
    // A sub-agent's page is on view already; the conversation's own is opened by the request itself.
    for (const owner of ['task', 'conv']) {
      await mountSignIn(
        async (view) => {
          const reveals = [];
          const stopReveals = onBrowserPageRevealRequested((request) => reveals.push(request.sessionId));
          const cardHost = document.createElement('section');
          document.body.append(cardHost);
          const cardRoot = createRoot(cardHost);
          const approval = {
            id: 'ask-1',
            name: 'ask_user',
            kind: 'takeover',
            sessionId: owner,
            takeover: { surface: 'browser', instructions: '', purpose: 'login', tab: 'p4', url: OWNER_TAB.url },
          };
          const dialog = () => view.host.querySelector('.browser-import-dialog');
          const said = () => dialog().querySelector('[role="status"]')?.textContent;
          const press = (selector) => act(async () => dialog().querySelector(selector).click());
          const answer = (result) =>
            act(async () => {
              jobs.at(-1).resolve(result);
              await wait();
            });
          try {
            await act(async () =>
              cardRoot.render(
                React.createElement(ApprovalCard, { approval, resolve: async () => true, hostSessionId: 'conv' })
              )
            );
            await act(async () => {
              t.mock.timers.tick(450);
              window.dispatchEvent(new window.Event('focus'));
            });
            assert.equal(cardHost.querySelector('.approval-title').textContent, 'Google blocked sign-in');
            assert.equal(dialog(), null);
            const importButton = [...cardHost.querySelectorAll('.approval-button')].at(-1);
            assert.equal(importButton.querySelector('.approval-button-label').textContent, 'Import');
            await act(async () => importButton.click());
            assert.deepEqual(reveals, ['conv']);
            await (owner === 'task' ? flush() : view.open());
            assert.ok(dialog(), `${owner}: the dialog is open in the view`);
            assert.ok(
              view.streams.every(([sessionId]) => sessionId === owner),
              'over the page of the session that asked'
            );
            assert.match(dialog().querySelector('select').textContent, /Google Chrome · 길동/);

            await press('.browser-import-admin input');
            assert.equal(said(), undefined, 'nothing waits on the PC yet');
            await press('.browser-import-primary');
            assert.deepEqual(jobs.at(-1).request.items, ['cookies']);
            assert.equal(jobs.at(-1).request.administratorApproved, true);
            assert.equal(said(), 'Approve it in the confirmation prompt on the PC.');
            const { jobId } = jobs.at(-1).request;
            await answer({ jobId, counts: {}, errors: { cookies: 'Elevation was cancelled or failed.' } });
            assert.equal(said(), undefined);
            assert.match(dialog().textContent, /Cookies could not be imported: Elevation was cancelled or failed\./);
            await press('.browser-import-primary');
            assert.equal(said(), 'Approve it in the confirmation prompt on the PC.', 'asked again on Retry');
            await answer({ jobId, counts: { cookies: 12 }, errors: {} });
            assert.match(dialog().textContent, /Browser data imported/);
            await press('.browser-import-secondary');
            assert.equal(dialog(), null);
            assert.ok(view.host.querySelector('.browser-remote-content'), 'the page is there again');
          } finally {
            stopReveals();
            await act(async () => cardRoot.unmount());
            cardHost.remove();
          }
        },
        { phone, owner, card: null, held: refused, desktop, open: owner === 'task' }
      );
    }
  });
}

test("a failed open keeps the owner's tab on display; a real open takes the panel back", async () => {
  const view = await mountBorrowed();
  try {
    await view.open({ sessionId: 'conv', reveal: true, error: 'navigation to 192.168.0.9 is blocked' });
    await flush();
    assert.deepEqual(borrowedBrowserTab('conv'), { ownerSessionId: 'task', ownerName: '예측', tabId: 'p4' });
    assert.equal(view.tabTitle(), '예측 · OpenDART');
    assert.deepEqual(view.closes, []);

    await view.open({ sessionId: 'conv', reveal: true, tabId: 'p9', title: 'Own page' });
    assert.equal(borrowedBrowserTab('conv'), null);
  } finally {
    await view.unmount();
  }
});
