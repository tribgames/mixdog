import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import { installTestDom } from '../test-support/test-dom.mjs';

const resizes = new Set();
const { window, document } = installTestDom(null, {
  expose: ['Element', 'HTMLElement', 'Node', 'Event', 'KeyboardEvent', 'navigator', 'getComputedStyle'],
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
    // jsdom lays nothing out: the strip always stands on its page. How it moves is release-banner.slow.test.mjs.
    DOMMatrix: class {
      m41 = 0;
    },
    mixdogAppMeta: {
      version: '4.1.0',
      changelog: {},
      pictures: { 'release-default.png': 'assets/release-default.png', 'first.png': 'assets/first.png' },
    },
  },
});
window.Element.prototype.animate = () => {};
const { createRoot } = await import('react-dom/client');
const { ReleaseBanner } = await import('./ReleaseBanner.tsx');
const { parseChangelog } = await import('./changelog.ts');
const { isMobileRemoteSurface } = await import('../mobile-surface.ts');

test.after(() => window.close());

/** The release as a changelog gives it, with these lines in its banner block (docs/release-notes.md). */
const releaseOf = (...lines) =>
  parseChangelog(['## v4.1.0 - 2026-10-12', '', '<!-- release banner', ...lines, '-->', '', '- notes'].join('\n'))[0];
const THREE = [
  'title: First',
  'text: One.',
  'picture: first.png',
  'alt: The first',
  'open: settings:composer',
  '',
  'title: Second',
  'text: Two.',
  '',
  'title: Third',
  'text: Three.',
  'open: settings:theme-of-tomorrow',
];

async function mount(t, ...lines) {
  const release = releaseOf(...lines);
  const calls = [];
  const container = document.createElement('div');
  document.body.append(container);
  const root = createRoot(container);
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
  const strip = one('.release-strip');
  const dots = [...container.querySelectorAll('.release-dots > button')];
  return {
    calls,
    banner: one('.release-banner'),
    strip,
    dots,
    pictures: [...container.querySelectorAll('.release-picture')],
    go: one('.release-banner-actions > .is-primary'),
    notes: one('.release-banner-notes'),
    close: one('.release-banner-close'),
    actions: one('.release-banner-actions'),
    click: (node) => act(async () => node.click()),
    key: (key) =>
      act(async () =>
        document.activeElement.dispatchEvent(
          new window.KeyboardEvent('keydown', { key, bubbles: true, cancelable: true })
        )
      ),
    resize: () =>
      act(async () => {
        for (const run of resizes) run([]);
      }),
    shown: () => ({
      page: [...strip.children].findIndex((page) => !page.hasAttribute('inert')),
      dot: dots.findIndex((dot) => dot.hasAttribute('aria-current')),
      at: strip.style.transform,
    }),
  };
}

test('a dot turns to its page and says which of them it is; no other button turns one', async (t) => {
  const { banner, shown, click, dots } = await mount(t, ...THREE);
  assert.equal(banner.getAttribute('role'), 'group');
  assert.ok(banner.hasAttribute('data-no-edge-swipe'), 'a sideways drag turns; it does not close the phone’s drawer');
  assert.deepEqual(
    dots.map((dot) => dot.getAttribute('aria-label')),
    ['1/3 First', '2/3 Second', '3/3 Third']
  );
  assert.equal(banner.querySelectorAll('button').length, 3 + 3, 'the dots, the notes, the X and the shortcut');
  assert.deepEqual(shown(), { page: 0, dot: 0, at: '' });
  await click(dots[2]);
  assert.deepEqual(shown(), { page: 2, dot: 2, at: 'translateX(calc(-200% + 0px))' });
  await click(dots[1]);
  assert.deepEqual(shown(), { page: 1, dot: 1, at: 'translateX(calc(-100% + 0px))' });
});

test('the arrow keys turn from the dots alone, up to the ends, and the keyboard goes along', async (t) => {
  const { shown, key, dots, notes } = await mount(t, ...THREE);
  const stops = () => dots.map((dot) => dot.tabIndex);
  assert.deepEqual(stops(), [0, -1, -1], 'the dots are one stop of the Tab key');
  notes.focus();
  await key('ArrowRight');
  assert.equal(shown().page, 0);
  dots[0].focus();
  await key('ArrowLeft');
  assert.equal(shown().page, 0);
  await key('ArrowRight');
  await key('ArrowRight');
  await key('ArrowRight');
  assert.deepEqual([shown().page, shown().dot], [2, 2]);
  assert.equal(document.activeElement, dots[2]);
  assert.deepEqual(stops(), [-1, -1, 0]);
  await key('ArrowLeft');
  assert.equal(document.activeElement, dots[1]);
});

test('the shortcut opens its item’s place, and is not there for a place this device lacks', async (t) => {
  const { go, notes, dots, click, calls } = await mount(t, ...THREE);
  await click(go);
  assert.deepEqual(calls, [['open', 'composer']]);
  go.focus();
  await click(dots[1]);
  assert.equal(go.style.visibility, 'hidden', 'its room stays');
  assert.equal(document.activeElement, notes, 'the keyboard stands on nothing invisible');
  await click(dots[2]);
  assert.equal(go.style.visibility, 'hidden', 'a page the settings do not list');

  const other = await mount(t, 'title: Only', 'text: One.', 'open: settings:theme-of-tomorrow');
  assert.equal(other.actions, null, 'one item without a shortcut has no row under it');
});

test('one item stands alone: a status without dots, its shortcut under it', async (t) => {
  const { banner, dots, go, click, calls } = await mount(t, 'title: Only', 'text: One.', 'open: settings:composer');
  assert.equal(banner.getAttribute('role'), 'status');
  assert.deepEqual(dots, []);
  await click(go);
  assert.deepEqual(calls, [['open', 'composer']]);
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
  const { go, click, calls } = await mount(t, ...THREE);
  assert.notEqual(go.style.visibility, 'hidden');
  await click(go);
  assert.deepEqual(calls, [['open', 'composer']]);
});

test('beside a shortcut too long for its half of the row the dots stand at the left', async (t) => {
  let goWidth = 60;
  const patch = (prototype, name, get) => {
    const before = Object.getOwnPropertyDescriptor(prototype, name);
    Object.defineProperty(prototype, name, { configurable: true, get });
    t.after(() => Object.defineProperty(prototype, name, before));
  };
  patch(window.HTMLElement.prototype, 'offsetWidth', function () {
    return this.classList.contains('is-primary') ? goWidth : 80;
  });
  patch(window.Element.prototype, 'clientWidth', () => 240);
  const { actions, resize } = await mount(t, ...THREE);
  await resize();
  assert.equal(actions.classList.contains('is-aside'), false);
  goWidth = 73;
  await resize();
  assert.equal(actions.classList.contains('is-aside'), true);
});

test('the notes open at the item shown, and the X closes', async (t) => {
  const { notes, close, dots, click, calls } = await mount(t, ...THREE);
  await click(dots[1]);
  await click(notes);
  await click(close);
  assert.deepEqual(calls, [['notes', 1], ['close']]);
});

test('an item shows its picture with its words for it, or the common one', async (t) => {
  const { pictures } = await mount(t, ...THREE);
  assert.equal(pictures[0].getAttribute('src'), 'assets/first.png');
  assert.equal(pictures[0].getAttribute('alt'), 'The first');
  assert.equal(pictures[1].getAttribute('src'), 'assets/release-default.png');
  assert.equal(pictures[1].getAttribute('alt'), '');
});

test('a picture that does not load, or that this build lacks, gives way to the common one without its words', async (t) => {
  const { pictures } = await mount(t, ...THREE, 'picture: gone.png', 'alt: The third');
  const told = (picture) => ['src', 'alt'].map((name) => picture.getAttribute(name));
  const common = told(pictures[1]);
  assert.deepEqual(told(pictures[2]), common, 'not among the build’s pictures');
  await act(async () => pictures[0].dispatchEvent(new window.Event('error')));
  assert.deepEqual(told(pictures[0]), common, 'broken');
  await act(async () => pictures[0].dispatchEvent(new window.Event('error')));
  assert.deepEqual(told(pictures[0]), common, 'the common one broken too');
});

test('a release without items is announced by its version', async (t) => {
  const { banner, strip, dots, actions, pictures } = await mount(t);
  assert.equal(banner.getAttribute('role'), 'status');
  assert.equal(strip.querySelector('b').textContent, 'New version v4.1.0');
  assert.equal(pictures[0].getAttribute('src'), 'assets/release-default.png');
  assert.deepEqual(dots, []);
  assert.equal(actions, null);
});
