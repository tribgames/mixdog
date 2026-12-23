import { mock } from 'node:test';
import { JSDOM } from 'jsdom';

// react-dom decides at import time whether a DOM exists, so the globals come first.
export const dom = new JSDOM('<!doctype html><section class="conversation"><div id="root"></div></section>', {
  url: 'https://mixdog.test/',
});
dom.window.Element.prototype.scrollIntoView = () => {};
// jsdom's hasFocus() is true only while an element holds focus; a window with
// the keyboard focus but nothing focused is the real browser's usual state.
let windowHasFocus = true;
dom.window.document.hasFocus = () => windowHasFocus;
export const setWindowFocus = (on) =>
  act(async () => {
    windowHasFocus = on;
    dom.window.dispatchEvent(new dom.window.Event(on ? 'focus' : 'blur'));
  });
for (const key of [
  'window',
  'document',
  'HTMLElement',
  'HTMLInputElement',
  'HTMLTextAreaElement',
  'HTMLButtonElement',
  'Element',
  'Node',
  'navigator',
]) {
  Object.defineProperty(globalThis, key, {
    configurable: true,
    value: key === 'window' ? dom.window : dom.window[key],
  });
}
globalThis.IS_REACT_ACT_ENVIRONMENT = true;
const { default: React, act } = await import('react');
const { createRoot } = await import('react-dom/client');
const {
  ApprovalCard,
  HeldRequestCard,
  publishHeldSettlements,
  releaseApprovalCardState,
  releaseApprovalSessionState,
  retainHeldSettlements,
} = await import('../ApprovalCard.tsx');
const { onBrowserPageRevealRequested } = await import('../browser-page-request.ts');
const { QuestionCard } = await import('../QuestionCard.tsx');
const { TranscriptRow } = await import('../transcript-row.tsx');
const { easedAt, installHeightMotion, MOTION_MS } = await import('./height-motion.mjs');

mock.timers.enable({ apis: ['Date'] });
export const settle = () =>
  act(async () => {
    mock.timers.tick(450);
    dom.window.dispatchEvent(new dom.window.Event('focus'));
  });

export async function mount(element) {
  const doc = dom.window.document;
  const root = createRoot(doc.getElementById('root'));
  await act(async () => root.render(element));
  const buttons = () => [...doc.querySelectorAll('.approval-prompt .approval-buttons .approval-button')];
  return {
    doc,
    /** Renders `next` in the same root, as a parent rendering again would. */
    show: (next) => act(async () => root.render(next)),
    /** The decision buttons' labels, left to right. */
    rows: () => buttons().map((button) => button.querySelector('.approval-button-label').textContent),
    row: (index) => buttons()[index],
    button: (label) => buttons().find((button) => button.querySelector('.approval-button-label').textContent === label),
    title: () => doc.querySelector('.approval-title')?.textContent,
    requester: () => doc.querySelector('.approval-chip-name')?.textContent,
    // A pointer click (detail 1); keyboard activation clicks with detail 0.
    click: (node, detail = 1) =>
      act(async () => node.dispatchEvent(new dom.window.MouseEvent('click', { bubbles: true, detail }))),
    key: (key, options = {}, target = doc.activeElement || doc.body) =>
      act(async () =>
        target.dispatchEvent(
          new dom.window.KeyboardEvent('keydown', { key, bubbles: true, cancelable: true, ...options })
        )
      ),
    type: (field, value) =>
      act(async () => {
        const proto = field.tagName === 'TEXTAREA' ? dom.window.HTMLTextAreaElement : dom.window.HTMLInputElement;
        Object.getOwnPropertyDescriptor(proto.prototype, 'value').set.call(field, value);
        field.dispatchEvent(new dom.window.Event('input', { bubbles: true }));
      }),
    done: () => act(async () => root.unmount()),
  };
}

export const comment = {
  id: 'a1',
  name: 'github',
  kind: 'outbound',
  agentId: 'github-watcher',
  remember: ['once', 'agent'],
  outbound: {
    category: 'comment',
    target: '22nsuk/mixdog#120',
    account: 'github.com',
    payload: 'LGTM',
    editable: ['body'],
    details: {},
  },
};

export function card(approval, extra = {}) {
  const decisions = [];
  const element = React.createElement(ApprovalCard, {
    approval,
    resolve: async (decision) => {
      decisions.push(decision);
      return true;
    },
    ...extra,
  });
  return { element, decisions };
}

export const loginTakeover = (id, extra = {}) => ({
  id,
  name: 'ask_user',
  kind: 'takeover',
  sessionId: 'sess-login',
  takeover: {
    surface: 'browser',
    instructions: 'Sign in',
    purpose: 'login',
    url: 'https://accounts.example.com/login',
    origin: 'https://accounts.example.com',
  },
  ...extra,
});

/** This PC: its browser, its panel and the state it mirrors to every client. `calls` are the pages asked for, `shown` the
 *  tabs its panel was moved to, `reveals` the conversations whose panel opened. `held` is what the mirror already says. */
export function loginDesktop({ reply = { status: 'shown', tabId: 'p7' }, held = {} } = {}) {
  const desktop = { calls: [], shown: [], reveals: [], icons: {}, reply };
  const browser = new Set();
  const sites = new Set();
  const pushes = new Set();
  let mirrored = held;
  const entry = () => ({ section: 'hostState', key: 'loginTakeover', revision: 1, value: mirrored });
  desktop.close = onBrowserPageRevealRequested((request) => desktop.reveals.push(request.sessionId));
  desktop.wire = {
    tell: (state) => {
      for (const listener of browser) listener(state);
    },
    publish: (value) => {
      mirrored = value;
      const change = { section: 'hostState', key: 'loginTakeover', entry: entry() };
      for (const listener of pushes) listener({ kind: 'sections', changes: [change] });
    },
    siteRead: (origin) => {
      for (const listener of sites) listener(origin);
    },
  };
  /** What every client can read of the hand-overs now. */
  desktop.mirrored = () => mirrored;
  /** The browser has read the icon of a site's page. */
  desktop.siteRead = (origin, favicon) =>
    act(async () => {
      desktop.icons[origin] = favicon;
      desktop.wire.siteRead(origin);
    });
  /** The browser itself tells its own windows. */
  desktop.tell = (state) => act(async () => desktop.wire.tell(state));
  /** The mirror comes round, on any client. */
  desktop.mirror = (value) => act(async () => desktop.wire.publish(value));
  desktop.sections = {
    snapshot: async () => ({ status: 'ready', entries: [entry()] }),
    subscribe: (listener) => {
      pushes.add(listener);
      return () => pushes.delete(listener);
    },
  };
  desktop.api = {
    sections: desktop.sections,
    takeoverReady: async () => true,
    browserPageControl: async (owner, input) => desktop.shown.push([owner, input.tabId]),
    browserTakeoverOpen: async (sessionId, id) => {
      desktop.calls.push([sessionId, id]);
      if (desktop.reply instanceof Error) throw desktop.reply;
      return desktop.reply;
    },
    onBrowserTakeoverState: (listener) => {
      browser.add(listener);
      return () => browser.delete(listener);
    },
    browserProfileImportSources: async () => [],
    browserPageIdentity: async (url) => {
      const favicon = desktop.icons[new URL(url).origin];
      return favicon ? { url, favicon } : null;
    },
    onBrowserPageIdentityChanged: (listener) => {
      sites.add(listener);
      return () => sites.delete(listener);
    },
  };
  return desktop;
}

/** This PC over its real takeover wiring (main/index.ts): `ask` and `end` are the core's requests, and the card's page is
 *  handed over, watched and told of by the browser host's own code. Only the pages themselves are made up. */
export async function hostedDesktop() {
  const { EventEmitter } = await import('node:events');
  const { createHandedOverPage } = await import('../../main/browser/user-takes-page.ts');
  const { loginTakeoverOf } = await import('../../main/browser/login-takeover-snapshot.ts');
  const { createTakeoverFeed } = await import('../../main/takeover-feed.ts');
  const { createTakeoverGate } = await import('../../main/takeover-gate.ts');
  const { createTakeoverState } = await import('../../main/takeover-state.ts');
  const desktop = loginDesktop();
  const { icons } = desktop;
  const guests = new Set();
  const onScreen = new Set();
  const addPage = (session, id, url) => {
    const guest = new EventEmitter();
    Object.assign(guest, { session, id, url, commits: 1, getURL: () => guest.url });
    guest.isDestroyed = () => !guests.has(guest);
    guest.isLoadingMainFrame = () => false;
    guests.add(guest);
    return guest;
  };
  const load = (guest, url) => {
    guest.url = url;
    guest.commits += 1;
    guest.emit('did-navigate');
    handed.pageChanged(guest, 'document');
  };
  const close = (guest) => {
    guests.delete(guest);
    guest.emit('destroyed');
  };
  const handed = createHandedOverPage({
    resolveTab: (session, tab) => [...guests].find((guest) => guest.session === session && guest.id === tab) ?? null,
    agentPage: () => null,
    liveGuest: () => null,
    sessionOf: (guest) => guest.session,
    selectGuest: () => {},
    setAgentPage: () => {},
    resumeAgentFollow: () => {},
    pageId: (guest) => guest.id,
    popupsOf: () => [],
    commits: (guest) => guest.commits,
    crashed: () => false,
    hold: () => () => {},
    fence: { up: () => false, lift: async () => {}, raise: () => {} },
    onScreen: (guest) => onScreen.has(guest),
    retain: () => {},
    favicon: (url) => icons[new URL(url).origin],
    address: (url) => url,
    reopen: async (session, id) => addPage(session, id, 'about:blank'),
    load,
    close,
    reveal: () => {},
    reload: async () => {},
    pages: () => [...guests],
    signInPage: async () => ({ asks: false, idle: () => true }),
    signInStarts: (guest) => [guest.url],
    agentWaits: () => false,
    changed: (session, state) => takeovers.pageChanged(session, state),
  });
  const browser = { openTakeoverPage: handed.open, endTakeoverPage: handed.end };
  const gate = createTakeoverGate();
  const takeovers = createTakeoverState({
    gate,
    loginOf: loginTakeoverOf,
    ready: gate.ready,
    browser: () => browser,
    ensureBrowser: async () => browser,
    capture: (session, takeover) => {
      handed.capture(session, takeover);
      return true;
    },
    publish: (state) => desktop.wire.publish(structuredClone(state)),
    tell: (state) => desktop.wire.tell(structuredClone(state)),
    onOpenFailed: () => {},
  });
  const feed = createTakeoverFeed(takeovers.onState);
  desktop.api.takeoverReady = gate.ready;
  desktop.api.browserTakeoverOpen = async (session, id) => {
    desktop.calls.push([session, id]);
    return structuredClone(await takeovers.open(session, id));
  };
  return Object.assign(desktop, {
    addPage,
    load: (guest, url) => act(async () => load(guest, url)),
    closePage: (guest) => act(async () => close(guest)),
    /** The panel comes to draw the page, or draws it no more. */
    look: (guest, on = true) =>
      act(async () => {
        if (on) onScreen.add(guest);
        else onScreen.delete(guest);
        handed.screenChanged();
      }),
    /** The user types or clicks in the page itself. */
    actIn: (guest) => act(async () => handed.personActed(guest)),
    siteRead: (origin, favicon) =>
      act(async () => {
        icons[origin] = favicon;
        desktop.wire.siteRead(origin);
        handed.siteChanged(origin);
      }),
    /** A Chrome import brought its sign-ins over. */
    imported: () =>
      act(async () => handed.signInsImported({ cookies: [{ domain: '.example.com', path: '/' }], automatic: false })),
    ask: (request) => act(async () => feed.onEvent({ type: 'serverRequest', request })),
    end: (requestId, approved) =>
      act(async () => {
        const resolution = { kind: 'decided', decision: { approved } };
        feed.onEvent({ type: 'serverRequestResolved', params: { requestId, resolution } });
      }),
  });
}

/** A paired device: it streams the PC's browser and hears of it by the mirror alone. */
export function loginPhone(options) {
  const phone = loginDesktop(options);
  phone.api = {
    sections: phone.sections,
    remoteBrowserSessionTabs: true,
    remoteBrowserStream: async () => {},
    remoteBrowserControl: async (owner, input) => phone.shown.push([owner, input.tabId]),
    browserProfileImportSources: async () => [],
  };
  return phone;
}

export const secretRequest = (id, secret = {}, extra = {}) => ({
  id,
  name: 'ask_user',
  kind: 'secret',
  sessionId: 'sess-secret',
  remember: ['once'],
  secret: { requestId: `secret_${id}0123456789`, surface: 'browser', target: 'bank', field: 'Password', ...secret },
  ...extra,
});

export {
  act,
  createRoot,
  easedAt,
  HeldRequestCard,
  installHeightMotion,
  MOTION_MS,
  publishHeldSettlements,
  QuestionCard,
  React,
  releaseApprovalCardState,
  releaseApprovalSessionState,
  retainHeldSettlements,
  TranscriptRow,
};
