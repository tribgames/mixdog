// The banner in a real Chrome: how it moves under the mouse, a finger and a trackpad, and where its parts stand.
import assert from 'node:assert/strict';
import test from 'node:test';
import { setTimeout as delay } from 'node:timers/promises';
import { fileURLToPath } from 'node:url';

import { testVirtualModules } from '../../../scripts/test-virtual-modules.mjs';
import { appStyles } from '../test-support/app-styles.mjs';
import { build } from '../test-support/cached-build.mjs';
import { freshPage } from '../test-support/shared-chrome.mjs';

/** A picture without a dark spot: the worst ground for the white words over it. */
const WHITE = `data:image/svg+xml,${encodeURIComponent('<svg xmlns="http://www.w3.org/2000/svg" width="1024" height="768"><rect width="1024" height="768" fill="#fff"/></svg>')}`;
const CHANGELOG = `## v4.1.0 - 2026-10-12

<!-- release banner
title: First
text: One.
picture: white.png
alt: Nothing but white
open: settings:composer

title: Second
text: Two, with a sentence so long that it takes more lines than any other one here.
picture: white.png
alt: White again

title: Third
text: Three.
-->

- notes
`;
const ENTRY = `
  import { createElement as h } from 'react';
  import { createRoot } from 'react-dom/client';
  import { parseChangelog } from './settings/changelog.ts';
  import { ReleaseBanner } from './settings/ReleaseBanner.tsx';
  import './ui/tokens.css';
  window.calls = [];
  const [release] = parseChangelog(${JSON.stringify(CHANGELOG)});
  createRoot(document.getElementById('root')).render(
    h('aside', { className: 'workbench-side-panel', 'data-side': 'left', style: { width: panelWidth, height: 700, display: 'flex', flexDirection: 'column' } },
      h('div', { className: 'session-sidebar-scroll', style: { flex: 1, minHeight: 0, overflow: 'auto' } }, h('div', { style: { height: 3000 } })),
      h(ReleaseBanner, {
        release,
        onNotes: (index) => calls.push('notes ' + index),
        onOpenPage: (page) => calls.push('open ' + page),
        onClose: () => calls.push('close'),
      })));
`;

/** Long enough for a drag to stand still before it is let go. */
const REST = 160;

let assets;
async function open(t, { phone = false, reduced = false, dir = 'ltr' } = {}) {
  const resolveDir = fileURLToPath(new URL('..', import.meta.url));
  assets ??= Promise.all([
    appStyles(),
    build({
      stdin: { resolveDir, loader: 'tsx', contents: ENTRY },
      outfile: 'release-banner.js',
      bundle: true,
      write: false,
      logLevel: 'error',
      format: 'iife',
      platform: 'browser',
      jsx: 'automatic',
      define: { 'process.env.NODE_ENV': '"production"', 'import.meta.url': '"http://banner.test/"' },
      external: ['*.woff2', '*.woff', '*.ttf'],
      plugins: [testVirtualModules],
    }),
  ]);
  const [styles, bundle] = await assets;
  const file = (extension) => bundle.outputFiles.find(({ path }) => path.endsWith(extension)).text;
  const page = await freshPage(t);
  const errors = [];
  page.on('pageerror', (error) => errors.push(error.message));
  t.after(() => assert.deepEqual(errors, []));
  await page.setViewport({ width: 390, height: 760, hasTouch: phone });
  await page.emulateMediaFeatures([{ name: 'prefers-reduced-motion', value: reduced ? 'reduce' : 'no-preference' }]);
  await page.setContent(
    `<!doctype html><html lang="en" dir="${dir}"${phone ? ' data-mixdog-mobile-tabs' : ''}><head></head><body><div id="root"></div></body></html>`
  );
  await page.addStyleTag({ content: `${styles}\n${file('.css')}` });
  await page.evaluate(
    (white, width) => {
      window.panelWidth = width;
      window.mixdogAppMeta = {
        version: '4.1.0',
        changelog: {},
        pictures: { 'white.png': white, 'release-default.png': white },
      };
    },
    WHITE,
    phone ? 256 : 278
  );
  await page.addScriptTag({ content: file('.js') });
  await page.waitForFunction(() =>
    [...document.querySelectorAll('.release-picture')].every((picture) => picture.naturalWidth === 1024)
  );
  const cdp = await page.createCDPSession();
  const box = (selector) => page.$eval(selector, (node) => node.getBoundingClientRect().toJSON());
  const picture = await box('.release-pages');
  /** On the picture, `x` points from its left edge. */
  const at = (x) => [picture.x + x, picture.y + 100];
  /** A quick stroke by its own clock, so a slow machine does not make it a slow one: 16 ms a step. */
  const stroke = async (send, [x, y], dx, dy) => {
    let time = Date.now() / 1000;
    await send('start', x, y, time);
    for (let step = 1; step <= 4; step += 1) {
      time += 0.016;
      await send('move', x + (dx * step) / 4, y + (dy * step) / 4, time);
    }
    await send('end', x + dx, y + dy, time + 0.008);
  };
  const FINGER = { start: 'touchStart', move: 'touchMove', end: 'touchEnd' };
  const MOUSE = { start: 'mousePressed', move: 'mouseMoved', end: 'mouseReleased' };
  return {
    page,
    box,
    at,
    width: picture.width,
    /** The page shown, the one its dot names, and how far the strip stands beside it. */
    state: () =>
      page.evaluate(() => {
        const strip = document.querySelector('.release-strip');
        const shown = [...strip.children].findIndex((node) => !node.inert);
        const dot = [...document.querySelectorAll('.release-dots > button')].findIndex((node) => node.ariaCurrent);
        const { m41 } = new DOMMatrix(getComputedStyle(strip).transform);
        return { shown, dot, beside: Math.round(m41 + shown * strip.clientWidth) };
      }),
    settled: () =>
      page.waitForFunction(() => {
        const strip = document.querySelector('.release-strip');
        return !strip.getAnimations().length && !strip.closest('[data-carried]');
      }),
    /** Carries with the mouse and stands still; `drop` lets go there. */
    drag: async ([x, y], dx, { drop = true } = {}) => {
      await page.mouse.move(x, y);
      await page.mouse.down();
      await page.mouse.move(x + dx, y, { steps: 8 });
      await delay(REST);
      if (drop) await page.mouse.up();
    },
    flick: (from, dx) =>
      stroke(
        (type, x, y, timestamp) =>
          cdp.send('Input.dispatchMouseEvent', {
            type: MOUSE[type],
            x,
            y,
            timestamp,
            button: 'left',
            buttons: type === 'end' ? 0 : 1,
            clickCount: 1,
          }),
        from,
        dx,
        0
      ),
    swipe: (from, dx, dy = 0) =>
      stroke(
        (type, x, y, timestamp) =>
          cdp.send('Input.dispatchTouchEvent', {
            type: FINGER[type],
            timestamp,
            touchPoints: type === 'end' ? [] : [{ x, y }],
          }),
        from,
        dx,
        dy
      ),
    list: () => page.$eval('.session-sidebar-scroll', (node) => node.scrollTop),
    calls: () => page.evaluate(() => calls),
  };
}

for (const phone of [false, true]) {
  test(`the dots and the shortcut stand in one place on every page (${phone ? 'phone' : 'PC'})`, async (t) => {
    const { page, box, state, settled } = await open(t, { phone });
    const banner = await box('.release-banner');
    const picture = await box('.release-picture');
    assert.equal(picture.width, banner.width);
    assert.equal(picture.height, Math.round((banner.width * 3) / 4), 'four to three, in whole points');
    const places = () =>
      Promise.all(['.release-dots', '.release-banner-actions > .is-primary', '.release-banner'].map(box));
    const before = await places();
    const [dots, go] = before;
    assert.ok(dots.right <= go.x, 'the shortcut stands at the right of the dots');
    assert.equal(go.right, banner.right - 12);
    assert.ok(Math.abs(go.y + go.height / 2 - (dots.y + dots.height / 2)) <= 0.5, 'on one line');
    const first = await box('.release-dots > button');
    assert.ok(first.width >= (phone ? 44 : 24) && first.height >= (phone ? 44 : 24), 'a target of its size');
    for (const index of [1, 2]) {
      // At the dot itself: the buttons overlap, and the nearest dot takes the press.
      const { x, y, width, height } = await box(`.release-dots > button:nth-child(${index + 1})`);
      await page.mouse.click(x + width / 2, y + height / 2);
      await settled();
      assert.deepEqual(await state(), { shown: index, dot: index, beside: 0 });
      assert.deepEqual(await places(), before);
    }
    await page.mouse.move(0, 0);
    assert.equal(
      await page.$eval('.release-banner-actions > .is-primary', (node) => getComputedStyle(node).visibility),
      'hidden'
    );
  });
}

test('the words over a white picture keep 4.5:1', async (t) => {
  const { page, box } = await open(t);
  await page.addStyleTag({
    content: '.release-banner-top > button { color: transparent !important; text-shadow: none !important; }',
  });
  for (const part of ['.release-banner-notes', '.release-banner-close']) {
    const { x, y, width, height } = await box(part);
    const shot = await page.screenshot({ clip: { x, y, width, height }, encoding: 'base64' });
    const brightest = await page.evaluate(async (png) => {
      const bytes = Uint8Array.from(atob(png), (char) => char.charCodeAt(0));
      const image = await createImageBitmap(new Blob([bytes], { type: 'image/png' }));
      const canvas = new OffscreenCanvas(image.width, image.height).getContext('2d');
      canvas.drawImage(image, 0, 0);
      return Math.max(...canvas.getImageData(0, 0, image.width, image.height).data.filter((_, i) => i % 4 !== 3));
    }, shot);
    const channel = brightest / 255;
    const luminance = channel <= 0.04045 ? channel / 12.92 : ((channel + 0.055) / 1.055) ** 2.4;
    const contrast = 1.05 / (luminance + 0.05);
    assert.ok(contrast >= 4.5, `${part}: ${contrast.toFixed(2)}`);
  }
});

test('the mouse carries the strip along: a flick or a long way turns, a short way springs back, and the ends hold', async (t) => {
  const { state, settled, drag, flick, at, width, page } = await open(t);
  await drag(at(200), -50, { drop: false });
  const held = await state();
  assert.deepEqual([held.shown, held.beside < -40 && held.beside >= -50], [0, true], 'it follows');
  await page.mouse.up();
  await settled();
  assert.deepEqual(await state(), { shown: 0, dot: 0, beside: 0 }, 'a short way');
  await drag(at(200), -width / 2);
  await settled();
  assert.deepEqual(await state(), { shown: 1, dot: 1, beside: 0 }, 'a long way');
  await flick(at(200), -50);
  await settled();
  assert.deepEqual(await state(), { shown: 2, dot: 2, beside: 0 }, 'a flick');
  await drag(at(200), -150, { drop: false });
  const past = await state();
  assert.deepEqual([past.shown, past.beside < 0 && past.beside > -100], [2, true], 'past the end it follows less');
  await page.mouse.up();
  await settled();
  assert.deepEqual(await state(), { shown: 2, dot: 2, beside: 0 });
});

test('what was dragged was not pressed', async (t) => {
  const { box, drag, settled, calls, state, page } = await open(t);
  const { x, y, width, height } = await box('.release-banner-notes');
  await drag([x + width - 4, y + height / 2], -(width - 10));
  await settled();
  assert.deepEqual([await calls(), (await state()).shown], [[], 1]);
  await page.mouse.click(x + 10, y + height / 2);
  assert.deepEqual(await calls(), ['notes 1'], 'a press after it counts');
});

test('a finger’s flick over a button turns the page and presses nothing', async (t) => {
  const { page, box, swipe, settled, calls, state } = await open(t, { phone: true });
  const middle = ({ x, y, width, height }) => [x + width / 2, y + height / 2];
  const flicks = [
    ['.release-banner-actions > .is-primary', -40, 1],
    ['.release-banner-notes', 40, 0],
    ['.release-banner-close', -40, 1],
    ['.release-dots > button:nth-child(3)', 40, 0],
  ];
  for (const [button, dx, shown] of flicks) {
    const place = middle(await box(button));
    await swipe(place, dx);
    // iOS ends a short flick in a click on what the finger came down on; Chrome sends none.
    await page.$eval(
      button,
      (node, clientX) =>
        node.dispatchEvent(new MouseEvent('click', { bubbles: true, cancelable: true, detail: 1, clientX })),
      place[0]
    );
    await settled();
    assert.deepEqual([await calls(), await state()], [[], { shown, dot: shown, beside: 0 }], button);
  }
  await page.touchscreen.tap(...middle(await box('.release-banner-notes')));
  await page.waitForFunction(() => calls.length);
  assert.deepEqual(await calls(), ['notes 0'], 'a press after it counts');
});

test('a drag that loses the mouse, as when the window loses the focus, lets the strip go', async (t) => {
  const { page, state, settled, drag, at } = await open(t);
  await page.evaluate(() => {
    document.addEventListener('gotpointercapture', ({ target, pointerId }) => {
      window.loseCapture = () => target.releasePointerCapture(pointerId);
    });
  });
  await drag(at(200), -50, { drop: false });
  await page.evaluate(() => loseCapture());
  await page.mouse.move(...at(140));
  await settled();
  assert.deepEqual(await state(), { shown: 0, dot: 0, beside: 0 });
  await page.mouse.up();
});

test('a drag let go while the right button is down ends there', async (t) => {
  const { page, state, settled, drag, at } = await open(t);
  await drag(at(200), -50, { drop: false });
  await page.mouse.down({ button: 'right' });
  await page.mouse.up();
  await page.mouse.move(...at(100));
  await settled();
  assert.deepEqual(await state(), { shown: 0, dot: 0, beside: 0 });
  await page.mouse.up({ button: 'right' });
});

test('where the text runs from right to left the pages and their dots still follow one another to the right', async (t) => {
  const { page, box, state, settled, drag, at, width } = await open(t, { dir: 'rtl' });
  const window = await box('.release-pages');
  const pageAt = async (index) => (await box(`.release-page:nth-child(${index})`)).x - window.x;
  assert.deepEqual([await pageAt(1), await pageAt(2)], [0, width]);
  await drag(at(200), -width / 2);
  await settled();
  assert.deepEqual(await state(), { shown: 1, dot: 1, beside: 0 });
  assert.equal(await pageAt(2), 0, 'the second page is in sight');
  const dots = await Promise.all([1, 2, 3].map((index) => box(`.release-dots > button:nth-child(${index})`)));
  assert.ok(dots[0].x < dots[1].x && dots[1].x < dots[2].x, 'the right arrow goes to the dot on the right');
  await page.focus('.release-dots > button[aria-current]');
  await page.keyboard.press('ArrowRight');
  await settled();
  assert.deepEqual([(await state()).shown, await pageAt(3)], [2, 0]);
  assert.equal(await page.$eval('.release-copy', (copy) => getComputedStyle(copy).direction), 'rtl');
});

test('a mouse let go outside the banner carries nothing when it comes back', async (t) => {
  const { box, page, state } = await open(t);
  const banner = await box('.release-banner');
  await page.mouse.move(banner.x + 40, banner.bottom - 2);
  await page.mouse.down();
  await page.mouse.move(banner.x + 40, banner.bottom + 2);
  await page.mouse.up();
  await page.mouse.move(banner.x + 40, banner.bottom - 60);
  await page.mouse.move(banner.x + 140, banner.bottom - 60);
  assert.deepEqual(await state(), { shown: 0, dot: 0, beside: 0 });
});

test('a finger swipes to the next page, and up it moves the panel’s list', async (t) => {
  const { state, settled, swipe, at, list } = await open(t, { phone: true });
  await swipe(at(180), -120);
  await settled();
  assert.deepEqual(await state(), { shown: 1, dot: 1, beside: 0 });
  await swipe(at(60), 120);
  await settled();
  assert.deepEqual(await state(), { shown: 0, dot: 0, beside: 0 });
  assert.equal(await list(), 0);
  await swipe(at(100), 0, -90);
  await settled();
  assert.equal((await state()).shown, 0);
  assert.ok((await list()) > 40, `the list went on by ${await list()}`);
});

test('a trackpad’s swipe turns by one however long it runs on, and up or down it moves the panel’s list', async (t) => {
  const { page, state, settled, at, list } = await open(t);
  await page.mouse.move(...at(100));
  for (const deltaX of [30, 60, 60, 50, 40, 30, 24, 18, 12, 8, 5, 3, 2, 1]) await page.mouse.wheel({ deltaX });
  await settled();
  assert.deepEqual(await state(), { shown: 1, dot: 1, beside: 0 });
  await page.mouse.wheel({ deltaY: 120 });
  await page.waitForFunction(() => document.querySelector('.session-sidebar-scroll').scrollTop > 0);
  assert.equal(await list(), 120);
  assert.equal((await state()).shown, 1);
});

test('with reduced motion a swipe turns at once and nothing slides', async (t) => {
  const { page, state, drag, at } = await open(t, { reduced: true });
  await drag(at(200), -140, { drop: false });
  assert.deepEqual(await state(), { shown: 0, dot: 0, beside: 0 }, 'it stands still under the mouse');
  await page.mouse.up();
  assert.deepEqual(await state(), { shown: 1, dot: 1, beside: 0 });
  await page.focus('.release-dots > button[aria-current]');
  await page.keyboard.press('ArrowRight');
  assert.deepEqual(await state(), { shown: 2, dot: 2, beside: 0 });
  await page.keyboard.press('ArrowRight');
  assert.equal(await page.$eval('.release-strip', (strip) => strip.getAnimations().length), 0);
});
