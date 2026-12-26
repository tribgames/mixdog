// The page of a conversation's browser dock where the app has it: drawn in the parking host, outside the pane that keeps
// its slot, under the app's own shortcuts and what the conversation asks the person.
import assert from 'node:assert/strict';
import { EventEmitter } from 'node:events';
import test from 'node:test';

import React, { act, useRef } from 'react';

import { installTestDom } from './test-support/test-dom.mjs';
import { waitFor } from './test-support/wait-for.mjs';

installTestDom(null, {
  html: '<!doctype html><html><body><main></main></body></html>',
  jsdom: { url: 'https://mixdog.test/' },
  expose: ['Element', 'HTMLElement', 'KeyboardEvent', 'Event', 'CustomEvent', 'navigator'],
});
const { createRoot } = await import('react-dom/client');
const h = React.createElement;
window.requestAnimationFrame = (callback) => window.setTimeout(callback, 0);
window.cancelAnimationFrame = (handle) => window.clearTimeout(handle);
globalThis.ResizeObserver = window.ResizeObserver = class {
  observe() {}
  unobserve() {}
  disconnect() {}
};
globalThis.MutationObserver = window.MutationObserver;
// Nothing is over the page but what the app is told of.
globalThis.IntersectionObserver = window.IntersectionObserver = class {
  constructor(seen) {
    this.seen = seen;
  }
  observe() {
    this.seen([{ isVisible: true }]);
  }
  unobserve() {}
  disconnect() {}
};
Object.defineProperty(document, 'visibilityState', { configurable: true, get: () => 'visible' });
document.hasFocus = () => true;
Object.defineProperty(window.navigator, 'userAgent', { configurable: true, get: () => 'Mozilla/5.0 Electron/43' });
window.open = () => null;
window.Element.prototype.checkVisibility = () => true;
const PAGE = { x: 400, y: 40, width: 500, height: 600 };
/** Where the pane's own things stand; the page is over the slot. */
window.Element.prototype.getBoundingClientRect = function () {
  const { x, y, width, height } =
    this.matches('.session-browser-slot, .browser-isolated-surface') || this.closest('[data-over-the-page]')
      ? PAGE
      : { x: 0, y: 0, width: 380, height: 700 };
  return { x, y, width, height, left: x, top: y, right: x + width, bottom: y + height };
};

const { SessionBrowserParkingHost, SessionBrowserSlot, useSessionBrowserSurfaces } = await import(
  './session-browser-surfaces.tsx'
);
const { ApprovalPrompt } = await import('./approval-prompt.tsx');
const { ComposerPastedTextDialog } = await import('./ComposerPastedTextDialog.tsx');
const { useWorkspaceShortcuts } = await import('./app-workspace-shortcuts.ts');
const { watchPageKeys } = await import('../main/browser/page-keys.ts');

function Pane({ id, slot, approval, dialog }) {
  const anchor = useRef(null);
  return h(
    'div',
    { className: 'pane-cell', 'data-pane-id': id },
    h('textarea', { ref: anchor }),
    slot,
    approval &&
      h(
        'div',
        approval === 'over' ? { 'data-over-the-page': '' } : null,
        h(ApprovalPrompt, { title: 'Run it?', kind: 'tool', buttons: [{ label: 'Allow', tone: 'primary', onPress() {} }] })
      ),
    dialog && h(ComposerPastedTextDialog, { anchor, text: '', onSave: () => '', onClose() {}, returnFocus() {} })
  );
}

async function mountDock(t) {
  const asked = [];
  const sent = [];
  let pictures = 0;
  let press;
  const page = {
    ...{ documentId: 'p1:1', frameId: 'f', webContentsId: 7, url: 'https://a.example/', title: '', loading: false },
    ...{ canGoBack: false, canGoForward: false, width: 500, height: 600, viewportWidth: 500, viewportHeight: 600 },
  };
  window.mixdogDesktop = {
    // The page hangs: no picture of it ever comes.
    browserPageFrame: () => {
      pictures += 1;
      return new Promise(() => {});
    },
    browserPageMetadata: async () => ({ ...page }),
    browserPageControl: async (_session, action) => void sent.push(action.type),
    browserSetActiveGuest: async () => {},
    browserPresentNative: async (_session, rect, placement) => {
      asked.push(rect ? (placement.focus ? 'focus' : 'page') : 'away');
      return { enabled: true, shown: rect !== null };
    },
    onBrowserPageKey: (listener) => {
      press = listener;
      return () => {};
    },
  };
  const ran = [];
  const does = (name) => () => ran.push(name);
  const tab = { key: 'one', selection: { kind: 'session' } };
  function App(asks) {
    const controller = useSessionBrowserSurfaces();
    useWorkspaceShortcuts({
      ...{ tabs: [tab], activeTabKey: 'one', navigateTab: does('tab'), togglePanel: does('panel') },
      ...{ toggleSidebar: does('side bar'), openQuickAccess: does('quick') },
    });
    const slot = h(SessionBrowserSlot, { controller, sessionId: 'task', active: true, foreground: true });
    return h(
      React.Fragment,
      null,
      h(Pane, { id: 'one', slot, ...asks.one }),
      h(Pane, { id: 'two', ...asks.two }),
      h(SessionBrowserParkingHost, { controller })
    );
  }
  const root = createRoot(document.querySelector('main'));
  const show = (asks) => act(async () => root.render(h(App, asks)));
  await show({});
  t.after(() => act(async () => root.unmount()));
  await act(async () => waitFor(() => asked.at(-1) === 'page'));
  assert.equal(document.querySelector('.browser-isolated-surface').closest('.pane-cell'), null, 'as the app mounts it');
  const guest = Object.assign(new EventEmitter(), { id: 7 });
  let windowFocused = 0;
  watchPageKeys(guest, {
    appKeys: () => true,
    focusWindow: () => {
      windowFocused += 1;
    },
    tell: (key) => press(key),
  });
  return {
    ...{ asked, sent, ran, show, page },
    pictures: () => pictures,
    /** A key pressed in the page: whether the window got the keyboard with it. */
    async key(key, held = {}) {
      const before = windowFocused;
      let kept = true;
      await act(async () =>
        guest.emit(
          'before-input-event',
          { preventDefault: () => (kept = false) },
          { type: 'keyDown', key, code: '', control: false, alt: false, shift: false, meta: false, ...held }
        )
      );
      return kept ? 'page' : windowFocused > before ? 'window' : 'taken';
    },
    async release() {
      await act(async () => {
        window.dispatchEvent(new window.KeyboardEvent('keyup', { key: 'Control' }));
        await new Promise((resolve) => setTimeout(resolve, 20));
      });
    },
  };
}

test('what a conversation asks takes the place of its own page at once, and of no other', async (t) => {
  const dock = await mountDock(t);
  const still = async (asks, why) => {
    dock.asked.length = 0;
    await dock.show(asks);
    await act(async () => new Promise((resolve) => setTimeout(resolve, 40)));
    assert.equal(dock.asked.includes('away'), false, why);
  };
  await still({ one: { approval: 'beside' } }, 'an approval beside the page');
  await still({ two: { dialog: true } }, 'a dialog of another conversation');
  await still({ two: { approval: 'over' } }, 'an approval of another conversation, which stands under this one');
  const pictures = dock.pictures();
  for (const one of [{ approval: 'over' }, { dialog: true }]) {
    await still({}, 'nothing asked');
    dock.asked.length = 0;
    await dock.show({ one });
    assert.equal(dock.asked[0], 'away', JSON.stringify(one));
    await dock.show({});
    await act(async () => waitFor(() => dock.asked.at(-1) === 'page'));
  }
  assert.equal(dock.pictures(), pictures, 'no picture was waited for');
});

test('the app does its own shortcuts from the page; the keyboard goes where they lead, or stays', async (t) => {
  const dock = await mountDock(t);
  const address = document.querySelector('.browser-pane-address');
  const line = document.querySelector('.browser-isolated-input');
  const control = { control: true };
  assert.equal(await dock.key('j', control), 'taken');
  assert.equal(await dock.key('B', { ...control, shift: true }), 'taken');
  assert.deepEqual(dock.ran, ['panel', 'side bar']);
  assert.notEqual(document.activeElement, line, 'the page is typed in on');

  // A page that is another by now, and chords it has a use for.
  dock.page.documentId = 'p1:2';
  for (const key of ['f', 'k', 'b', 'o', 'c', '/']) assert.equal(await dock.key(key, control), 'page', key);
  assert.equal(await dock.key('n', { ...control, alt: true }), 'page', 'AltGr+N types a letter');
  assert.deepEqual(dock.ran, ['panel', 'side bar']);

  assert.equal(await dock.key('p', control), 'window');
  assert.equal(dock.ran.at(-1), 'quick');
  // Nothing opened here: the page has the keyboard again as the shortcut ends.
  dock.asked.length = 0;
  await dock.release();
  assert.deepEqual(dock.asked, ['focus']);

  for (let time = 0; time < 2; time++) {
    let focused = 0;
    address.addEventListener('focus', () => focused++, { once: true });
    assert.equal(await dock.key('l', control), 'window');
    assert.equal(document.activeElement, address);
    assert.equal(focused, 1, 'also when it was the active one already');
    await dock.release();
  }
  assert.deepEqual(dock.asked, ['focus'], 'the address is typed in');
  assert.deepEqual(dock.sent.filter((type) => type === 'key' || type === 'text'), [], 'nothing is sent back to the page');
  assert.equal(await dock.key('F5'), 'taken');
  await act(async () => waitFor(() => dock.sent.includes('reload')));
});
