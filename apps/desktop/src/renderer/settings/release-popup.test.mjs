import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import { installTestDom } from '../test-support/test-dom.mjs';

const { window, document } = installTestDom(null, {
  expose: ['navigator', 'Element', 'HTMLElement', 'Node', 'Event', 'KeyboardEvent', 'MutationObserver'],
  globals: {
    getComputedStyle: (...asked) => window.getComputedStyle(...asked),
    // jsdom lays nothing out: the strip always stands on its page. How it moves is release-popup.slow.test.mjs.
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
window.matchMedia ??= () => ({ matches: false, addEventListener() {}, removeEventListener() {} });
window.Element.prototype.animate = () => {};
const { createRoot } = await import('react-dom/client');
const { ReleasePopup } = await import('./ReleasePopup.tsx');
const { parseChangelog } = await import('./changelog.ts');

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
  'picture: drawn:windows',
  'alt: The third',
  'open: window:conversation',
];

async function mount(t, lines, places = ['settings:composer']) {
  const calls = [];
  const container = document.body.appendChild(document.createElement('div'));
  const root = createRoot(container);
  t.after(async () => {
    await act(async () => root.unmount());
    container.remove();
  });
  const ways = new Map(places.map((place) => [place, () => calls.push(['went', place])]));
  await act(async () =>
    root.render(
      React.createElement(ReleasePopup, {
        release: releaseOf(...lines),
        leaving: false,
        placeOf: (open) => ways.get(open) ?? null,
        onNotes: () => calls.push(['notes']),
        onFollow: (go) => {
          calls.push(['follow']);
          go();
        },
        onClose: () => calls.push(['close']),
        onGone() {},
      })
    )
  );
  const card = document.querySelector('[role="dialog"]');
  const pages = [...card.querySelectorAll('.release-page')];
  const dots = [...card.querySelectorAll('.release-dots > button')];
  return {
    calls,
    card,
    dots,
    pictures: [...card.querySelectorAll('.release-picture')],
    go: card.querySelector('.release-foot > .mx-button'),
    notes: card.querySelector('.release-glass'),
    click: (node) => act(async () => node.click()),
    key: (key) =>
      act(async () =>
        document.activeElement.dispatchEvent(
          new window.KeyboardEvent('keydown', { key, bubbles: true, cancelable: true })
        )
      ),
    shown: () => ({
      page: pages.findIndex((page) => !page.hasAttribute('inert')),
      dot: dots.findIndex((dot) => dot.hasAttribute('aria-current')),
      at: card.querySelector('.release-strip').style.transform,
    }),
    playing: () => pages.flatMap((page, index) => (page.hasAttribute('data-play') ? [index] : [])),
  };
}

test('it is named by its version, and a dot turns to its page and says which of them it is', async (t) => {
  const { card, shown, click, dots, notes } = await mount(t, THREE);
  assert.equal(document.getElementById(card.getAttribute('aria-labelledby')).textContent, 'Update 4.1.0');
  assert.equal(notes.textContent, 'See all of 4.1.0');
  assert.deepEqual(
    dots.map((dot) => dot.getAttribute('aria-label')),
    ['1/3 First', '2/3 Second', '3/3 Third']
  );
  assert.equal(card.querySelectorAll('button').length, 3 + 3, 'the dots, the notes, the X and the way there');
  assert.deepEqual(shown(), { page: 0, dot: 0, at: '' });
  await click(dots[2]);
  assert.deepEqual(shown(), { page: 2, dot: 2, at: 'translateX(calc(-200% + 0px))' });
  await click(dots[1]);
  assert.deepEqual(shown(), { page: 1, dot: 1, at: 'translateX(calc(-100% + 0px))' });
});

test('a press on the picture goes on, from the last one to the first', async (t) => {
  const { shown, click, pictures } = await mount(t, THREE);
  const seen = [];
  for (const picture of pictures) {
    await click(picture);
    seen.push(shown().page);
  }
  assert.deepEqual(seen, [1, 2, 0]);
});

test('a picture plays its act when its page comes, and the page it left plays on until it is out of sight', async (t) => {
  const { playing, click, dots, card } = await mount(t, THREE);
  assert.deepEqual(playing(), [0]);
  await click(dots[2]);
  assert.deepEqual(playing(), [0, 2]);
  await act(async () =>
    card.querySelector('.release-strip').dispatchEvent(new window.Event('transitionend', { bubbles: true }))
  );
  assert.deepEqual(playing(), [2]);
});

test('the arrow keys turn from anywhere in it, up to the ends, and the keyboard goes along the dots', async (t) => {
  const { shown, key, dots, notes, card } = await mount(t, THREE);
  const stops = () => dots.map((dot) => dot.tabIndex);
  assert.equal(document.activeElement, card);
  assert.deepEqual(stops(), [0, -1, -1], 'the dots are one stop of the Tab key');
  await key('ArrowLeft');
  assert.equal(shown().page, 0);
  await key('ArrowRight');
  assert.deepEqual([shown().page, document.activeElement], [1, card]);
  notes.focus();
  await key('ArrowLeft');
  assert.deepEqual([shown().page, document.activeElement], [0, notes]);
  dots[0].focus();
  for (let press = 0; press < 3; press += 1) await key('ArrowRight');
  assert.deepEqual([shown().page, shown().dot], [2, 2]);
  assert.equal(document.activeElement, dots[2]);
  assert.deepEqual(stops(), [-1, -1, 0]);
});

test('“Go there” takes the way of the item shown, and is out of sight where this device has none', async (t) => {
  const { go, dots, click, calls, card } = await mount(t, THREE);
  await click(go);
  assert.deepEqual(calls, [['follow'], ['went', 'settings:composer']]);
  go.focus();
  await click(dots[1]);
  assert.equal(go.style.visibility, 'hidden', 'its room stays');
  assert.equal(document.activeElement, card, 'the keyboard stands on nothing invisible');
  await click(dots[2]);
  assert.equal(go.style.visibility, 'hidden', 'a phone has no windows');
});

test('a turn is read out, the first page as the popup opens is not said twice', async (t) => {
  const { card, click, dots } = await mount(t, THREE);
  const told = card.querySelectorAll('[aria-live]');
  assert.deepEqual([told.length, told[0].textContent], [1, '']);
  await click(dots[1]);
  assert.equal(told[0].textContent, '2/3 Second. Two.');
  await click(dots[0]);
  assert.equal(told[0].textContent, '1/3 First. One.');
});

test('no item with a way leaves no room for the button, and one item needs no dots', async (t) => {
  const { go, dots } = await mount(t, ['title: Only', 'text: One.', 'open: window:conversation']);
  assert.deepEqual([go, dots], [null, []]);
});

test('the notes, the X and Escape', async (t) => {
  const { card, notes, click, key, calls } = await mount(t, THREE);
  await click(notes);
  await click(card.querySelector('.mx-dialog-close'));
  await key('Escape');
  assert.deepEqual(calls, [['notes'], ['close'], ['close']]);
});

test('an item shows its file or the drawing of the app with its words for it, or the common picture', async (t) => {
  const { pictures } = await mount(t, THREE);
  assert.deepEqual(
    [pictures[0].getAttribute('src'), pictures[0].getAttribute('alt')],
    ['assets/first.png', 'The first']
  );
  assert.deepEqual(
    [pictures[1].getAttribute('src'), pictures[1].getAttribute('alt')],
    ['assets/release-default.png', '']
  );
  assert.deepEqual([pictures[2].getAttribute('role'), pictures[2].getAttribute('aria-label')], ['img', 'The third']);
  assert.ok(pictures[2].firstElementChild, 'drawn');
});

test('a picture that does not load, or that this build lacks, gives way to the common one without its words', async (t) => {
  const { pictures } = await mount(t, [
    ...THREE.slice(0, 8),
    '',
    'title: Third',
    'text: Three.',
    'picture: gone.png',
    'alt: The third',
  ]);
  const told = (picture) => ['src', 'alt'].map((name) => picture.getAttribute(name));
  const common = told(pictures[1]);
  assert.deepEqual(told(pictures[2]), common, 'not among the build’s pictures');
  for (const what of ['broken', 'the common one broken too']) {
    await act(async () => pictures[0].dispatchEvent(new window.Event('error')));
    assert.deepEqual(told(pictures[0]), common, what);
  }
});
