// An update's popup and small card in a real Chrome: how they move under the mouse, a finger and a trackpad, and where the
// popup's parts stand.
import assert from 'node:assert/strict';
import test from 'node:test';
import { setTimeout as delay } from 'node:timers/promises';
import { fileURLToPath } from 'node:url';

import { testVirtualModules } from '../../../scripts/test-virtual-modules.mjs';
import { appStyles } from '../test-support/app-styles.mjs';
import { build } from '../test-support/cached-build.mjs';
import { freshPage } from '../test-support/shared-chrome.mjs';

const plain = (color) =>
  `data:image/svg+xml,${encodeURIComponent(`<svg xmlns="http://www.w3.org/2000/svg" width="1024" height="768"><rect width="1024" height="768" fill="${color}"/></svg>`)}`;
/** The two worst grounds for what lies over a picture. */
const PICTURES = { 'white.png': plain('#fff'), 'black.png': plain('#000'), 'release-default.png': plain('#888') };
const CHANGELOG = `## v4.1.0 - 2026-10-12

<!-- release banner
title: First
text: One.
picture: white.png
alt: Nothing but white
open: settings:composer

title: Second
text: Two, with a sentence so long that it takes more lines than any other one here.
picture: black.png
alt: Nothing but black

title: Third
text: Three.
-->

- notes
`;
/** The pictures the app draws. */
const DRAWN = `## v4.1.0 - 2026-10-12

<!-- release banner
${['composer', 'panels', 'windows']
  .map((name) => `title: ${name}\ntext: One.\npicture: drawn:${name}\nalt: ${name}`)
  .join('\n\n')}
-->

- notes
`;
const LONG = ['ru', 'fr', 'de'];
const ENTRY = `
  import i18next from 'i18next';
  import { createElement as h } from 'react';
  import { createRoot } from 'react-dom/client';
  import './i18n.ts';
  ${LONG.map((name) => `import ${name} from './locales/${name}.json';`).join('\n  ')}
  import { parseChangelog } from './settings/changelog.ts';
  import { ReleaseBanner, ReleasePopup } from './settings/ReleaseBanner.tsx';
  import './ui/tokens.css';
  window.calls = [];
  const [release] = parseChangelog(window.drawn ? ${JSON.stringify(DRAWN)} : ${JSON.stringify(CHANGELOG)});
  const does = { release, onNotes: () => calls.push('notes'), onClose: () => calls.push('close') };
  for (const [name, words] of Object.entries({ ${LONG.join(', ')} })) i18next.addResourceBundle(name, 'translation', words);
  void i18next.changeLanguage(window.words).then(() => createRoot(document.getElementById('root')).render(
    window.small
      ? h('aside', { className: 'workbench-side-panel', 'data-side': 'left', style: { width: 278, height: 700, display: 'flex', flexDirection: 'column' } },
          h('div', { className: 'session-sidebar-scroll', style: { flex: 1, minHeight: 0, overflow: 'auto' } }, h('div', { style: { height: 3000 } })),
          h(ReleaseBanner, does))
      : h(ReleasePopup, {
          ...does,
          leaving: false,
          placeOf: (open) => (open === 'settings:composer' ? () => {} : null),
          onFollow: () => calls.push('go'),
          onGone() {},
        })));
`;

/** Long enough for a drag to stand still before it is let go. */
const REST = 160;
const GO = '.release-foot > .mx-button';

let assets;
async function open(
  t,
  {
    phone = false,
    reduced = false,
    dir = 'ltr',
    small = false,
    words = 'en',
    drawn = false,
    size = phone ? { width: 412, height: 915 } : { width: 900, height: 760 },
  } = {}
) {
  const resolveDir = fileURLToPath(new URL('..', import.meta.url));
  assets ??= Promise.all([
    appStyles(),
    build({
      stdin: { resolveDir, loader: 'tsx', contents: ENTRY },
      outfile: 'release-popup.js',
      bundle: true,
      write: false,
      logLevel: 'error',
      format: 'iife',
      platform: 'browser',
      jsx: 'automatic',
      define: { 'process.env.NODE_ENV': '"production"', 'import.meta.url': '"http://popup.test/"' },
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
  await page.setViewport({ ...size, hasTouch: phone });
  await page.emulateMediaFeatures([{ name: 'prefers-reduced-motion', value: reduced ? 'reduce' : 'no-preference' }]);
  await page.setContent(
    `<!doctype html><html lang="en" dir="${dir}"${phone ? ' data-mixdog-mobile-tabs' : ''}><head></head><body><div id="root"></div></body></html>`
  );
  await page.addStyleTag({ content: `${styles}\n${file('.css')}` });
  await page.evaluate(
    (pictures, told) => {
      Object.assign(window, told);
      window.mixdogAppMeta = { version: '4.1.0', changelog: {}, pictures };
    },
    PICTURES,
    { small, words, drawn }
  );
  await page.addScriptTag({ content: file('.js') });
  await page.waitForSelector(small ? '.release-banner' : '.mx-dialog-card');
  await page.waitForFunction(
    () =>
      [...document.querySelectorAll('img.release-picture')].every((picture) => picture.naturalWidth === 1024) &&
      !document.querySelector('.mx-dialog-card')?.getAnimations().length
  );
  const cdp = await page.createCDPSession();
  const box = (selector) => page.$eval(selector, (node) => node.getBoundingClientRect().toJSON());
  const ground = await box(small ? '.release-banner' : '.release-pages');
  /** On the picture, `x` points from its left edge. */
  const at = (x) => [ground.x + x, ground.y + 100];
  /** A quick stroke by its own clock, so a slow machine does not make it a slow one: `pace` ms a step. */
  const stroke = async (send, [x, y], dx, dy, pace = 16) => {
    let time = Date.now() / 1000;
    await send('start', x, y, time);
    for (let step = 1; step <= 4; step += 1) {
      time += pace / 1000;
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
    width: ground.width,
    middle: async (selector) => {
      const { x, y, width, height } = await box(selector);
      return [x + width / 2, y + height / 2];
    },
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
        const card = strip.closest('.mx-dialog-card');
        return !strip.getAnimations().length && !card.getAnimations().length && !card.matches('[data-carried]');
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
    swipe: (from, dx, dy = 0, pace) =>
      stroke(
        (type, x, y, timestamp) =>
          cdp.send('Input.dispatchTouchEvent', {
            type: FINGER[type],
            timestamp,
            touchPoints: type === 'end' ? [] : [{ x, y }],
          }),
        from,
        dx,
        dy,
        pace
      ),
    list: () => page.$eval('.session-sidebar-scroll', (node) => node.scrollTop),
    calls: () => page.evaluate(() => calls),
  };
}

for (const phone of [false, true]) {
  test(`the card, the dots and the way there stand in one place on every page (${phone ? 'phone' : 'PC'})`, async (t) => {
    const { page, box, state, settled } = await open(t, { phone });
    const card = await box('.mx-dialog-card');
    assert.deepEqual([card.width, card.bottom === 915], phone ? [412, true] : [520, false]);
    const picture = await box('.release-picture');
    assert.deepEqual(
      [picture.height, picture.y],
      [phone ? 262 : 240, card.y + (phone ? 0 : 1)],
      'to the edge of the card'
    );
    const places = () => Promise.all(['.mx-dialog-card', '.release-dots', GO].map(box));
    const before = await places();
    const [, dots, go] = before;
    assert.ok(go.bottom <= dots.y, 'the dots stand under the button');
    for (const part of [dots, go]) assert.ok(Math.abs(part.x + part.width / 2 - (card.x + card.width / 2)) <= 0.5);
    const first = await box('.release-dots > button');
    assert.deepEqual([first.width, first.height], phone ? [44, 44] : [24, 24], 'a target of its size');
    for (const index of [1, 2]) {
      const { x, y, width, height } = await box(`.release-dots > button:nth-child(${index + 1})`);
      await page.mouse.click(x + width / 2, y + height / 2);
      await settled();
      assert.deepEqual(await state(), { shown: index, dot: index, beside: 0 });
      assert.deepEqual(await places(), before);
    }
    assert.equal(await page.$eval(GO, (node) => getComputedStyle(node).visibility), 'hidden');
  });
}

test('the words over a white and over a black picture keep 4.5:1', async (t) => {
  const { page, box, settled } = await open(t);
  const ink = await page.$eval('.release-glass', (node) =>
    getComputedStyle(node)
      .color.match(/[\d.]+/g)
      .map(Number)
  );
  await page.addStyleTag({ content: '.mx-dialog-head button { color: transparent !important; }' });
  await page.addStyleTag({ content: '.mx-dialog-head button > * { visibility: hidden !important; }' });
  const luminance = (rgb) => {
    const [r, g, b] = rgb.map((value) => {
      const channel = value / 255;
      return channel <= 0.04045 ? channel / 12.92 : ((channel + 0.055) / 1.055) ** 2.4;
    });
    return 0.2126 * r + 0.7152 * g + 0.0722 * b;
  };
  for (const picture of ['white', 'black']) {
    for (const part of ['.release-glass', '.mx-dialog-close']) {
      const { x, y, width, height } = await box(part);
      const clip = { x: x + width / 2 - 2, y: y + height / 2 - 2, width: 4, height: 4 };
      const shot = await page.screenshot({ clip, encoding: 'base64' });
      const ground = await page.evaluate(async (png) => {
        const bytes = Uint8Array.from(atob(png), (char) => char.charCodeAt(0));
        const image = await createImageBitmap(new Blob([bytes], { type: 'image/png' }));
        const canvas = new OffscreenCanvas(image.width, image.height).getContext('2d');
        canvas.drawImage(image, 0, 0);
        return [...canvas.getImageData(1, 1, 1, 1).data].slice(0, 3);
      }, shot);
      const contrast = (luminance(ground) + 0.05) / (luminance(ink) + 0.05);
      assert.ok(contrast >= 4.5, `${part} over ${picture}: ${contrast.toFixed(2)}`);
    }
    await page.keyboard.press('ArrowRight');
    await settled();
  }
});

test('the mouse carries the strip along: a flick or a long way turns, a short way springs back, and the ends hold', async (t) => {
  const { state, settled, drag, flick, at, width, page } = await open(t);
  await drag(at(300), -50, { drop: false });
  const held = await state();
  assert.deepEqual([held.shown, held.beside < -40 && held.beside >= -50], [0, true], 'it follows');
  await page.mouse.up();
  await settled();
  assert.deepEqual(await state(), { shown: 0, dot: 0, beside: 0 }, 'a short way');
  await drag(at(300), -width / 2);
  await settled();
  assert.deepEqual(await state(), { shown: 1, dot: 1, beside: 0 }, 'a long way');
  await flick(at(300), -50);
  await settled();
  assert.deepEqual(await state(), { shown: 2, dot: 2, beside: 0 }, 'a flick');
  await drag(at(300), -150, { drop: false });
  const past = await state();
  assert.deepEqual([past.shown, past.beside < 0 && past.beside > -100], [2, true], 'past the end it follows less');
  await page.mouse.up();
  await settled();
  assert.deepEqual(await state(), { shown: 2, dot: 2, beside: 0 });
});

test('what was dragged was not pressed', async (t) => {
  const { box, drag, settled, calls, state, page } = await open(t);
  const { x, y, width, height } = await box('.release-glass');
  await drag([x + width - 4, y + height / 2], -(width - 10));
  await settled();
  assert.deepEqual([await calls(), (await state()).shown], [[], 0]);
  await page.mouse.click(x + 10, y + height / 2);
  assert.deepEqual(await calls(), ['notes'], 'a press after it counts');
});

test('a finger’s flick over a button turns the page and presses nothing', async (t) => {
  const { page, middle, swipe, settled, calls, state } = await open(t, { phone: true });
  const flicks = [
    [GO, -40, 1],
    ['.release-glass', 40, 0],
    ['.mx-dialog-close', -40, 1],
    ['.release-dots > button:nth-child(3)', 40, 0],
  ];
  for (const [button, dx, shown] of flicks) {
    const place = await middle(button);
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
  await page.touchscreen.tap(...(await middle('.release-glass')));
  await page.waitForFunction(() => calls.length);
  assert.deepEqual(await calls(), ['notes'], 'a press after it counts');
});

test('a drag that loses the mouse, as when the window loses the focus, lets the strip go', async (t) => {
  const { page, state, settled, drag, at } = await open(t);
  await page.evaluate(() => {
    document.addEventListener('gotpointercapture', ({ target, pointerId }) => {
      window.loseCapture = () => target.releasePointerCapture(pointerId);
    });
  });
  await drag(at(300), -50, { drop: false });
  await page.evaluate(() => loseCapture());
  await page.mouse.move(...at(240));
  await settled();
  assert.deepEqual(await state(), { shown: 0, dot: 0, beside: 0 });
  await page.mouse.up();
});

test('a drag let go while the right button is down ends there', async (t) => {
  const { page, state, settled, drag, at } = await open(t);
  await drag(at(300), -50, { drop: false });
  await page.mouse.down({ button: 'right' });
  await page.mouse.up();
  await page.mouse.move(...at(200));
  await settled();
  assert.deepEqual(await state(), { shown: 0, dot: 0, beside: 0 });
  await page.mouse.up({ button: 'right' });
});

test('where the text runs from right to left the pages and their dots still follow one another to the right', async (t) => {
  const { box, state, settled, drag, at, width } = await open(t, { dir: 'rtl' });
  const window = await box('.release-pages');
  const pageAt = async (index) => (await box(`.release-page:nth-child(${index})`)).x - window.x;
  assert.deepEqual([await pageAt(1), await pageAt(2)], [0, width]);
  await drag(at(300), -width / 2);
  await settled();
  assert.deepEqual(await state(), { shown: 1, dot: 1, beside: 0 });
  assert.equal(await pageAt(2), 0, 'the second page is in sight');
  const dots = await Promise.all([1, 2, 3].map((index) => box(`.release-dots > button:nth-child(${index})`)));
  assert.ok(dots[0].x < dots[1].x && dots[1].x < dots[2].x, 'the right arrow goes to the dot on the right');
});

test('a mouse let go outside the card carries nothing when it comes back', async (t) => {
  const { box, page, state } = await open(t);
  const card = await box('.mx-dialog-card');
  await page.mouse.move(card.x + 40, card.bottom - 2);
  await page.mouse.down();
  await page.mouse.move(card.x + 40, card.bottom + 2);
  await page.mouse.up();
  await page.mouse.move(card.x + 40, card.bottom - 60);
  await page.mouse.move(card.x + 140, card.bottom - 60);
  assert.deepEqual(await state(), { shown: 0, dot: 0, beside: 0 });
});

test('a finger swipes to the next page; down it pulls the sheet away, and a short slow way springs back', async (t) => {
  const { page, box, state, settled, swipe, at, calls } = await open(t, { phone: true });
  await swipe(at(300), -160);
  await settled();
  assert.deepEqual(await state(), { shown: 1, dot: 1, beside: 0 });
  await swipe(at(100), 160);
  await settled();
  assert.deepEqual(await state(), { shown: 0, dot: 0, beside: 0 });
  const top = async () => (await box('.mx-dialog-card')).y;
  const stands = await top();
  await swipe(at(100), 0, 40, 100);
  await settled();
  assert.deepEqual([await top(), await calls()], [stands, []]);
  await swipe(at(100), 0, -90);
  await settled();
  assert.deepEqual([await top(), await calls()], [stands, []], 'up it stands');
  await swipe(at(100), 0, 160);
  assert.deepEqual([await calls(), (await state()).shown], [['close'], 0]);
  assert.ok((await page.$eval('.mx-dialog-card', (card) => card.style.translate)) !== '', 'it goes on from there');
});

test('on a low screen a finger moves the sheet’s words, and pulls it away only down from their top', async (t) => {
  const size = { width: 412, height: 380 };
  const { page, box, settled, swipe, at, calls } = await open(t, { phone: true, size });
  const scrolled = () => page.$eval('.mx-dialog-main', (main) => main.scrollTop);
  const stands = (await box('.mx-dialog-card')).y;
  await page.evaluate(() => {
    window.pulls = 0;
    new MutationObserver((changes) => {
      window.pulls += changes.length;
    }).observe(document.querySelector('.mx-dialog-card'), { attributeFilter: ['data-pulled'] });
  });
  /** Until the words stand still: Chrome lets no page hold a finger that comes down while they still run on. */
  const scroll = async (from, dy) => {
    await page.$eval('.mx-dialog-main', (main) => {
      window.still = false;
      main.addEventListener('scrollend', () => Object.assign(window, { still: true }), { once: true });
    });
    await swipe(from, 0, dy);
    await page.waitForFunction(() => still);
    await settled();
  };
  await scroll(at(100), -120);
  const down = await scrolled();
  assert.ok(down > 40, `up it went on to ${down}`);
  await scroll([100, 200], 60);
  const back = await scrolled();
  assert.ok(back < down, `down it went back to ${back}`);
  assert.deepEqual(
    [(await box('.mx-dialog-card')).y, await calls(), await page.evaluate(() => pulls)],
    [stands, [], 0]
  );
  await page.$eval('.mx-dialog-main', (main) => {
    main.scrollTop = 0;
  });
  await swipe([100, 120], 0, 200);
  assert.deepEqual(await calls(), ['close']);
});

test('long languages stay inside what holds them: the pill beside the X, and the words of the drawn pictures', async (t) => {
  for (const words of LONG) {
    for (const phone of [false, true]) {
      const size = phone ? { width: 320, height: 700 } : undefined;
      const { page, box } = await open(t, { phone, words, drawn: true, size });
      const [pill, close] = [await box('.release-glass'), await box('.mx-dialog-close')];
      assert.ok(pill.right <= close.left, `${words}, ${phone ? 'phone' : 'PC'}: the pill`);
      const over = await page.evaluate(() =>
        [
          ...document.querySelectorAll(
            '.release-art :is(.art-composer, .art-chip, .art-tabs, .art-tabs > *, header, p)'
          ),
        ]
          .filter((part) => {
            const room = part.getBoundingClientRect();
            const range = document.createRange();
            return [...part.childNodes].some((child) => {
              if (child.nodeType === 1 && child.matches('.art-pointer, .art-mark')) return false;
              range.selectNodeContents(child);
              const box = child.nodeType === 1 ? child.getBoundingClientRect() : range.getBoundingClientRect();
              return box.width > 0 && box.right > room.right + 0.5;
            });
          })
          .map((part) => `${part.className || part.localName}: ${part.textContent}`)
      );
      assert.deepEqual(over, [], `${words}, ${phone ? 'phone' : 'PC'}`);
    }
  }
});

test('a trackpad’s swipe turns by one however long it runs on', async (t) => {
  const { page, state, settled, at } = await open(t);
  await page.mouse.move(...at(100));
  for (const deltaX of [60, 120, 120, 90, 60, 40, 30, 24, 18, 12, 8, 5, 3, 2, 1]) await page.mouse.wheel({ deltaX });
  await settled();
  assert.deepEqual(await state(), { shown: 1, dot: 1, beside: 0 });
});

test('with reduced motion a swipe turns at once and nothing slides', async (t) => {
  const { page, state, drag, at } = await open(t, { reduced: true });
  await drag(at(300), -260, { drop: false });
  assert.deepEqual(await state(), { shown: 0, dot: 0, beside: 0 }, 'it stands still under the mouse');
  await page.mouse.up();
  assert.deepEqual(await state(), { shown: 1, dot: 1, beside: 0 });
  await page.keyboard.press('ArrowRight');
  assert.deepEqual(await state(), { shown: 2, dot: 2, beside: 0 });
  await page.keyboard.press('ArrowRight');
  assert.equal(await page.$eval('.release-strip', (strip) => strip.getAnimations().length), 0);
});

test('up or down over the small card the panel’s list moves', async (t) => {
  const { page, middle, list, swipe } = await open(t, { small: true, phone: true });
  const card = await middle('.release-banner');
  await page.mouse.move(...card);
  await page.mouse.wheel({ deltaY: 120 });
  await page.waitForFunction(() => document.querySelector('.session-sidebar-scroll').scrollTop > 0);
  assert.equal(await list(), 120);
  await swipe(card, 0, -90);
  assert.ok((await list()) > 160, `the list went on to ${await list()}`);
});
