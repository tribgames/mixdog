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
  expose: [
    ...['Node', 'Element', 'HTMLElement', 'HTMLInputElement', 'HTMLTextAreaElement', 'HTMLButtonElement'],
    ...['KeyboardEvent', 'Event', 'CustomEvent', 'navigator'],
  ],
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
/** What is drawn uppermost where the page and a card meet; the card itself unless said otherwise. */
let uppermost = null;
document.elementFromPoint = () => uppermost;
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
const { useComposerFocus, usePaneTypingFocus } = await import('./use-composer-focus.ts');
const { QuestionCard } = await import('./QuestionCard.tsx');
const { AskUserRecord } = await import('./ask-user-record.tsx');
const { AgentRoutineCard } = await import('./agent-chat-row.tsx');
const { watchPageKeys } = await import('../main/browser/page-keys.ts');

const QUESTION = { question: 'Which one?', options: [{ label: 'This' }, { label: 'That' }] };
const HANDOFF = {
  ...{ kind: 'tool', name: 'handoff_user', status: 'done', result: 'done' },
  args: { handoff: { url: 'https://a.example/' } },
};
const ROUTINE = {
  ...{ kind: 'notice', text: '' },
  routine: { kind: 'schedule', name: 'brief', status: 'completed', runId: 'run-1', summary: 'done' },
};

function Pane({ id, slot, approval, question, settled, dialog }) {
  const anchor = useRef(null);
  useComposerFocus({ textarea: anchor, transitioning: false, focusRequest: 0, paneActive: id === 'one' });
  return h(
    'div',
    { className: 'pane-cell', 'data-pane-id': id },
    h(
      'section',
      { className: 'conversation' },
      h('form', { className: 'composer composer-input-row' }, h('textarea', { ref: anchor })),
      settled &&
        h(
          'div',
          { 'data-over-the-page': '' },
          h(AskUserRecord, { item: HANDOFF }),
          h(AgentRoutineCard, { runs: [ROUTINE], sessionId: 'task' })
        ),
      question && h('div', { 'data-over-the-page': '' }, h(QuestionCard, { questions: [QUESTION], resolve: question }))
    ),
    slot,
    approval &&
      h(
        'div',
        approval === 'over' ? { 'data-over-the-page': '' } : null,
        h(ApprovalPrompt, {
          title: 'Run it?',
          kind: 'tool',
          buttons: [{ label: 'Allow', tone: 'primary', onPress() {} }],
        })
      ),
    dialog && h(ComposerPastedTextDialog, { anchor, text: '', onSave: () => '', onClose() {}, returnFocus() {} })
  );
}

async function mountDock(t) {
  const asked = [];
  const sent = [];
  let pictures = 0;
  let press;
  /** Where the window's keyboard is: with the page's own view, or with the app's document. */
  let pageTyped = false;
  let fullscreen;
  const left = [];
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
      const focused = !rect && pageTyped;
      if (rect ? placement.focus : focused) pageTyped = Boolean(rect);
      // The window's own document hears that it has the keyboard again.
      if (focused) window.dispatchEvent(new window.Event('focus'));
      return { enabled: true, shown: rect !== null, focused };
    },
    onBrowserFullscreenChanged: (listener) => {
      fullscreen = listener;
      return () => {};
    },
    browserLeaveFullscreen: async (session) => void left.push(session),
    onBrowserPageKey: (listener) => {
      press = listener;
      return () => {};
    },
  };
  const ran = [];
  const does = (name) => () => ran.push(name);
  const tab = { key: 'one', selection: { kind: 'session' } };
  function App({ leaf = 'one', ...asks }) {
    const controller = useSessionBrowserSurfaces();
    useWorkspaceShortcuts({
      ...{ tabs: [tab], activeTabKey: 'one', navigateTab: does('tab'), togglePanel: does('panel') },
      ...{ toggleSidebar: does('side bar'), openQuickAccess: does('quick') },
    });
    usePaneTypingFocus(leaf, 'session');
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
    ...{ asked, sent, ran, show, page, left },
    pictures: () => pictures,
    fullscreen: (active) => act(async () => fullscreen({ sessionId: 'task', active })),
    /** The person presses in the page itself: the document hears nothing of it. */
    typeInPage: () => (pageTyped = true),
    pageTyped: () => pageTyped,
    leavePage: () => (pageTyped = false),
    settle: () => act(async () => new Promise((resolve) => setTimeout(resolve, 60))),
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
  // The expanded pane covers its conversation: a card nobody sees there must not get the keys.
  uppermost = document.querySelector('.browser-isolated-surface');
  t.after(() => {
    uppermost = null;
  });
  dock.typeInPage();
  await still({ one: { approval: 'over' } }, 'an approval under the expanded page');
  await still({ one: { question: async () => true } }, 'a question under it');
  assert.equal(dock.pageTyped(), true);
  dock.leavePage();
  uppermost = null;
  await still({}, 'nothing asked');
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
  assert.deepEqual(
    dock.sent.filter((type) => type === 'key' || type === 'text'),
    [],
    'nothing is sent back to the page'
  );
  assert.equal(await dock.key('F5'), 'taken');
  await act(async () => waitFor(() => dock.sent.includes('reload')));
});

test('only a card that still waits for an answer takes the page, and only until it is answered', async (t) => {
  const dock = await mountDock(t);
  await dock.fullscreen(true);
  dock.asked.length = 0;
  await dock.show({ one: { settled: true } });
  await dock.settle();
  assert.equal(document.querySelectorAll('.question-card').length, 2, 'a finished handoff and a routine');
  assert.equal(dock.asked.includes('away'), false, 'they wait for nobody');
  assert.deepEqual(dock.left, [], 'a video stays in fullscreen');

  let answer;
  const question = () => new Promise((resolve) => (answer = resolve));
  await dock.show({ one: { settled: true, question } });
  assert.equal(dock.asked.at(-1), 'away', 'a waiting one beside them');
  assert.ok(dock.left.includes('task'));
  await act(async () => document.querySelector('.question-option').click());
  await act(async () => waitFor(() => dock.asked.at(-1) === 'page', { message: 'answered: the page is back' }));
  await act(async () => answer(null));
  assert.equal(dock.asked.at(-1), 'away', 'an answer that was not taken is asked for again');
  await dock.show({ one: { settled: true } });
  await act(async () => waitFor(() => dock.asked.at(-1) === 'page'));
});

test('the keys go to what takes the place of the page, and return with it; a text typed elsewhere is left alone', async (t) => {
  const dock = await mountDock(t);
  const address = document.querySelector('.browser-pane-address');
  const line = document.querySelector('.browser-isolated-input');
  const composer = document.querySelector('[data-pane-id="one"] textarea');
  const asks = {
    '.question-card[role="group"]:not(.mx-routine-card)': { settled: true, question: async () => true },
    '.approval-prompt': { settled: true, approval: 'over' },
    '[aria-modal="true"]': { settled: true, dialog: true },
  };
  // What the document had before the page was typed in.
  for (const before of [document.body, address, line, composer]) {
    for (const [selector, one] of Object.entries(asks)) {
      const what = `${selector} after ${before.className || before.tagName}`;
      if (before === composer) composer.value = 'a draft';
      if (before === document.body) document.activeElement.blur();
      else before.focus();
      dock.typeInPage();
      dock.asked.length = 0;
      await dock.show({ one });
      await waitFor(() => document.querySelector(selector)?.contains(document.activeElement));
      await dock.settle();
      const card = document.querySelector(selector);
      assert.deepEqual(dock.asked, ['away'], what);
      assert.ok(card.contains(document.activeElement), `${what}: ${document.activeElement.className}`);
      if (selector === '.approval-prompt') {
        const key = new window.KeyboardEvent('keydown', { key: 'Escape', bubbles: true, cancelable: true });
        document.activeElement.dispatchEvent(key);
        assert.equal(key.defaultPrevented, true, `${what}: Escape is the card's`);
      }
      await dock.show({});
      await act(async () => waitFor(() => dock.asked.at(-1) !== 'away'));
      if (selector !== '[aria-modal="true"]' && before !== composer)
        assert.equal(dock.pageTyped(), true, `${what}: back`);
    }
  }
  composer.value = '';

  for (const field of [composer, address]) {
    field.focus();
    field.value = 'half a';
    for (const one of Object.values(asks).slice(0, 2)) {
      dock.leavePage();
      await dock.show({ one });
      await dock.settle();
      assert.equal(document.activeElement, field, 'typed in on');
      await dock.show({});
      await act(async () => waitFor(() => dock.asked.at(-1) !== 'away'));
      assert.equal(dock.pageTyped(), false);
    }
  }
});

test('a question that comes up while the page is typed in is answered by no key already on its way', async (t) => {
  // The test's own clock: a slow machine must not let the card's guard pass between two keys.
  const now = Date.now;
  const start = now();
  let skew = 0;
  Date.now = () => start + skew;
  t.after(() => {
    Date.now = now;
  });
  const dock = await mountDock(t);
  const answers = [];
  const question = async (answer) => {
    answers.push(answer);
    return true;
  };
  const composer = document.querySelector('[data-pane-id="one"] textarea');
  const press = (key, repeat = false) =>
    act(async () => {
      const init = { key, repeat, bubbles: true, cancelable: true };
      const kept = document.activeElement.dispatchEvent(new window.KeyboardEvent('keydown', init));
      // What the browser itself does with a key nobody took.
      if (key === 'Tab' && kept) document.querySelector('.question-close').focus();
      if (key === 'Enter' && kept) document.activeElement.closest('button')?.click();
      if (!repeat) document.activeElement.dispatchEvent(new window.KeyboardEvent('keyup', init));
    });
  const come = async () => {
    await dock.show({});
    await act(async () => waitFor(() => dock.asked.at(-1) !== 'away'));
    dock.typeInPage();
    await dock.show({ one: { question } });
    await waitFor(() => document.querySelector('.question-card')?.contains(document.activeElement));
    await dock.settle();
    return document.querySelector('.question-card');
  };
  for (const word of [['Enter'], ['Escape'], ['1'], ['Tab', 'Enter'], ['a', 'Enter'], ['ArrowDown', ' ', 'Enter']]) {
    const card = await come();
    for (const key of word) await press(key);
    assert.deepEqual(answers, [], word.join());
    assert.equal(document.activeElement, card, `${word.join()}: the keys stay with the card`);
  }
  // Typing that goes on is still the page's, however long it takes.
  await come();
  for (let stroke = 0; stroke < 4; stroke++) {
    skew += 300;
    await press('1');
  }
  assert.deepEqual(answers, [], 'a number typed into the page');
  for (const key of ['Enter', '1', 'Tab', 'a']) {
    const card = await come();
    for (let held = 0; held < 30; held++) {
      skew += 33;
      await press(key, true);
    }
    assert.deepEqual(answers, [], `${key} held`);
    if (key !== 'Tab') assert.equal(document.activeElement, card, `${key} held`);
  }

  await come();
  skew += 450;
  await press('ArrowDown');
  await press('Enter');
  await dock.settle();
  assert.equal(answers.length, 1, 'its own keys answer it from then on');
  answers.length = 0;
  await come();
  skew += 450;
  await press('2');
  assert.deepEqual(answers, [{ approved: true, answers: [{ selected: ['That'] }] }]);
  await come();
  skew += 450;
  await press('a');
  assert.equal(document.activeElement, composer, 'words are written in the composer, as before');

  // Another pane and back: the composer now hears a key after the card does.
  const card = await come();
  await dock.show({ leaf: 'two', one: { question } });
  await dock.show({ one: { question } });
  card.focus();
  skew += 450;
  answers.length = 0;
  await press('a');
  assert.equal(document.activeElement, composer, 'whichever of the two hears the key first');
  card.focus();
  await press('1');
  assert.deepEqual(answers, [], 'a number that belongs to the word');
});
