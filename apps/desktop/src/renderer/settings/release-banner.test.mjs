import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import { installTestDom } from '../test-support/test-dom.mjs';

const resizes = new Set();
const { window, document } = installTestDom(null, {
  expose: ['Element', 'HTMLElement', 'Node', 'Event', 'KeyboardEvent', 'navigator'],
  globals: {
    ResizeObserver: class {
      constructor(run) {
        this.run = run;
      }
      observe() {
        resizes.add(this.run);
      }
      disconnect() {
        resizes.delete(this.run);
      }
    },
  },
});
const { createRoot } = await import('react-dom/client');
const { ReleaseBanner } = await import('./ReleaseBanner.tsx');
const { isMobileRemoteSurface } = await import('../mobile-surface.ts');

test.after(() => window.close());

const WIDTH = 240;
const ITEMS = [
  { title: 'First', text: 'One.', picture: 'first.png', alt: 'The first', open: 'settings:composer' },
  { title: 'Second', text: 'Two.' },
  { title: 'Third', text: 'Three.', open: 'settings:theme-of-tomorrow' },
];

async function mount(t, items) {
  const release = { version: 'v4.1.0', date: '2026-10-12', body: '- notes', items };
  const calls = [];
  const container = document.createElement('div');
  document.body.append(container);
  const root = createRoot(container);
  // The strip's geometry: a page is WIDTH wide, and `scrolls` is what it was asked to scroll to.
  let width = WIDTH;
  const scrolls = [];
  const patch = (name, descriptor) => {
    const before = Object.getOwnPropertyDescriptor(window.Element.prototype, name);
    Object.defineProperty(window.Element.prototype, name, { configurable: true, ...descriptor });
    t.after(() => before && Object.defineProperty(window.Element.prototype, name, before));
  };
  patch('clientWidth', { get: () => width });
  patch('scrollTo', {
    value(options) {
      scrolls.push(options);
      if (options.behavior === 'instant') this.scrollLeft = options.left;
    },
    writable: true,
  });
  patch('setPointerCapture', { value() {} });
  t.after(async () => {
    await act(async () => root.unmount());
    container.remove();
  });
  await act(async () =>
    root.render(
      React.createElement(ReleaseBanner, {
        release,
        onNotes: (index) => calls.push(['notes', index]),
        onOpenPage: (page) => calls.push(['open', page]),
        onClose: () => calls.push(['close']),
      })
    )
  );
  const one = (selector) => container.querySelector(selector);
  const strip = one('.release-pages');
  const dots = [...container.querySelectorAll('.release-dots > button')];
  const click = (node) => act(async () => node.click());
  return {
    calls,
    scrolls,
    banner: one('.release-banner'),
    strip,
    dots,
    go: one('.release-banner-actions > .is-primary'),
    notes: one('.release-banner-notes'),
    close: one('.release-banner-close'),
    actions: one('.release-banner-actions'),
    click,
    /** A finger, a trackpad or a glide leaves the strip at `left`. */
    scrollTo: (left) =>
      act(async () => {
        strip.scrollLeft = left;
        strip.dispatchEvent(new window.Event('scroll'));
      }),
    grab: () => act(async () => strip.dispatchEvent(new window.Event('touchstart', { bubbles: true }))),
    /** The mouse on the strip, by its place across it. */
    mouse: (type, clientX) =>
      act(async () =>
        strip.dispatchEvent(
          Object.assign(new window.Event(type, { bubbles: true }), {
            pointerType: 'mouse',
            button: 0,
            pointerId: 1,
            clientX,
          })
        )
      ),
    key: (key, target = dots[0]) =>
      act(async () =>
        target.dispatchEvent(new window.KeyboardEvent('keydown', { key, bubbles: true, cancelable: true }))
      ),
    resize: (to) =>
      act(async () => {
        width = to;
        for (const run of resizes) run([]);
      }),
    shown: () => ({
      page: [...strip.children].findIndex((page) => !page.hasAttribute('inert')),
      dot: dots.findIndex((dot) => dot.hasAttribute('aria-current')),
    }),
  };
}

test('several items page by their dots and by the arrow keys, up to the ends', async (t) => {
  const { banner, scrolls, shown, click, key, dots } = await mount(t, ITEMS);
  assert.equal(banner.getAttribute('role'), 'group');
  assert.ok(banner.hasAttribute('data-no-edge-swipe'), 'a sideways drag pages; it does not close the phone’s drawer');
  assert.deepEqual(
    dots.map((dot) => dot.getAttribute('aria-label')),
    ITEMS.map((item) => item.title)
  );
  assert.deepEqual(shown(), { page: 0, dot: 0 });
  await key('ArrowLeft');
  assert.equal(shown().page, 0);
  await click(dots[2]);
  assert.deepEqual(shown(), { page: 2, dot: 2 });
  assert.equal(scrolls.at(-1).left, 2 * WIDTH);
  await key('ArrowRight');
  assert.equal(shown().page, 2);
  await key('ArrowLeft');
  assert.deepEqual(shown(), { page: 1, dot: 1 });
});

test('the mouse drags the strip along and leaves it on the next page, or on its own after a short way', async (t) => {
  const { scrolls, shown, strip, mouse, scrollTo } = await mount(t, ITEMS);
  await mouse('pointerdown', 200);
  await mouse('pointermove', 190);
  assert.deepEqual(scrolls.at(-1), { left: 10, behavior: 'instant' });
  assert.ok(strip.hasAttribute('data-dragged'));
  await mouse('lostpointercapture', 190);
  assert.deepEqual([shown().page, scrolls.at(-1)], [0, { left: 0 }]);
  await scrollTo(0);
  assert.equal(strip.hasAttribute('data-dragged'), false, 'standing on a page, it snaps to pages again');
  await mouse('pointerdown', 200);
  await mouse('pointermove', 120);
  await mouse('lostpointercapture', 120);
  assert.deepEqual([shown().page, scrolls.at(-1)], [1, { left: WIDTH }]);
  await mouse('pointermove', 60);
  assert.deepEqual(scrolls.at(-1), { left: WIDTH }, 'let go, the mouse moves nothing');
});

test('a swipe turns the page where the strip comes to stand', async (t) => {
  const { scrollTo, shown } = await mount(t, ITEMS);
  await scrollTo(WIDTH * 0.4);
  assert.equal(shown().page, 0);
  await scrollTo(WIDTH * 1.9);
  assert.equal(shown().page, 2);
});

test('while a glide runs its page counts as shown, until a finger takes the strip over', async (t) => {
  const { scrollTo, shown, click, dots, grab } = await mount(t, ITEMS);
  await click(dots[1]);
  await scrollTo(WIDTH * 0.2);
  assert.equal(shown().page, 1);
  await click(dots[2]);
  await scrollTo(WIDTH * 0.6);
  assert.equal(shown().page, 2);
  await grab();
  await scrollTo(WIDTH * 0.7);
  assert.equal(shown().page, 1);
});

test('a panel hidden and shown again, or made wider, keeps the page', async (t) => {
  const { scrollTo, shown, scrolls, resize } = await mount(t, ITEMS);
  await scrollTo(WIDTH);
  await resize(0);
  await scrollTo(0);
  assert.equal(shown().page, 1);
  await resize(300);
  assert.deepEqual(scrolls.at(-1), { left: 300, behavior: 'instant' });
});

test('the shortcut opens its item’s place, and is not there for a place this device lacks', async (t) => {
  const { go, notes, dots, click, calls } = await mount(t, ITEMS);
  await click(go);
  assert.deepEqual(calls, [['open', 'composer']]);
  go.focus();
  await click(dots[1]);
  assert.equal(go.style.visibility, 'hidden', 'its room stays');
  assert.equal(document.activeElement, notes, 'the keyboard stands on nothing invisible');
  await click(dots[2]);
  assert.equal(go.style.visibility, 'hidden', 'a page the settings do not list');

  const phone = await mount(t, [{ title: 'Only', text: 'One.', open: 'settings:mcp' }]);
  assert.equal(phone.go, null);
  assert.equal(phone.actions, null, 'one item without a shortcut has no row under it');
});

test('a phone has the page of the composer, and the shortcut to it', async (t) => {
  const own = window.navigator;
  const phone = { userAgent: 'Mozilla/5.0 (Linux; Android 16) Mobile', platform: 'Linux', maxTouchPoints: 5 };
  Object.defineProperty(globalThis, 'navigator', { value: phone, configurable: true });
  window.mixdogRemoteServer = 'https://pc.test';
  t.after(() => {
    Object.defineProperty(globalThis, 'navigator', { value: own, configurable: true });
    delete window.mixdogRemoteServer;
  });
  assert.equal(isMobileRemoteSurface(), true);
  const { go, click, calls } = await mount(t, ITEMS);
  assert.notEqual(go.style.visibility, 'hidden');
  await click(go);
  assert.deepEqual(calls, [['open', 'composer']]);
});

test('a shortcut too long for its side of the dots takes the next line', async (t) => {
  let goWidth = 60;
  Object.defineProperty(window.HTMLElement.prototype, 'offsetWidth', {
    configurable: true,
    get() {
      return this.classList.contains('is-primary') ? goWidth : 80;
    },
  });
  t.after(() => delete window.HTMLElement.prototype.offsetWidth);
  const { actions, resize } = await mount(t, ITEMS);
  assert.equal(actions.classList.contains('is-stacked'), false);
  goWidth = 90;
  await resize(WIDTH);
  assert.equal(actions.classList.contains('is-stacked'), true);
});

test('the notes open at the item shown, and the X closes', async (t) => {
  const { notes, close, dots, click, calls } = await mount(t, ITEMS);
  await click(dots[1]);
  await click(notes);
  await click(close);
  assert.deepEqual(calls, [['notes', 1], ['close']]);
});

test('an item shows its picture with its words for it, or the common one', async (t) => {
  const { strip } = await mount(t, ITEMS);
  const pictures = [...strip.querySelectorAll('.release-picture')];
  assert.equal(pictures[0].getAttribute('alt'), 'The first');
  assert.match(pictures[1].getAttribute('src'), /release-default\.png$/);
  assert.equal(pictures[1].getAttribute('alt'), '');
  assert.ok(pictures.every((picture) => picture.getAttribute('loading') === 'lazy'));
});

test('a release without items is announced by its version', async (t) => {
  const { banner, strip, dots, actions } = await mount(t, []);
  assert.equal(banner.getAttribute('role'), 'status');
  assert.equal(strip.querySelector('b').textContent, 'New version v4.1.0');
  assert.match(strip.querySelector('img').getAttribute('src'), /release-default\.png$/);
  assert.deepEqual(dots, []);
  assert.equal(actions, null);
});
