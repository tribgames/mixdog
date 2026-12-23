// Every row whose size changed is measured, however the change came: with a box that lands in the same commit, or with no
// change in the page at all, and by the least layout counts in, which no resize tells of. A row the list missed ends off a
// device pixel, and what stands under it moves by that. In Chrome at a screen of one and a quarter.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { createRequire } from 'node:module';
import test from 'node:test';
import puppeteer from 'puppeteer-core';
import { launchSwitchBrowser, openSwitchPage, paneFrames } from './test-support/session-switch-rig.mjs';
import { openedList } from './test-support/transcript-list-page.mjs';

const RATIO = 1.25;
/** One layout unit on that screen, in CSS px. */
const UNIT = 1 / 64 / RATIO;
const launch = (options) =>
  puppeteer.launch({ ...options, args: [...(options.args ?? []), `--force-device-scale-factor=${RATIO}`] });

/** A conversation read a little above its end, with a box of its own (`nudges`) at the foot of two of the rows in view,
 *  each of them some whole 4 px tall: it ends on a device pixel without room added, and no resize tells of one layout unit
 *  more. */
async function openedNudged(t) {
  const page = await openedList(t, 400, { launch, ratio: 0 });
  assert.equal(await page.evaluate(() => devicePixelRatio), RATIO);
  const keys = await page.evaluate(async () => {
    const { settle, set, pause, scroll, view, rowOf, mounted } = window.fixture;
    pause();
    scroll(-300);
    await settle();
    const keys = mounted()
      .filter((key) => {
        const box = rowOf(key).getBoundingClientRect();
        return box.top > 0 && box.bottom < view().clientHeight && rowOf(key).querySelector('.message.assistant');
      })
      .slice(0, 2);
    const nudges = Object.fromEntries(keys.map((key, at) => [key, { name: 'ab'[at], px: 8 }]));
    set({ nudges });
    await settle();
    for (const key of keys) {
      const { height } = rowOf(key).getBoundingClientRect();
      nudges[key] = { ...nudges[key], px: 8 + Math.ceil(height / 4) * 4 - height };
    }
    set({ nudges: { ...nudges } });
    await settle();
    Object.assign(window.fixture, {
      keys,
      /** The row of `key` a box of its own `by` px taller, in the next commit. */
      nudged: (key, by, pending = false) => ({
        nudges: {
          ...window.fixture.state().nudges,
          [key]: { ...nudges[key], px: nudges[key].px + by, pending },
        },
      }),
      /** Rows the list holds at another size than they take, or that end off a device pixel. */
      missed: () =>
        [...document.querySelectorAll('.transcript-virtual-row')].flatMap((row) => {
          const size = row.getBoundingClientRect().height + (Number.parseFloat(row.style.marginBottom) || 0);
          const held = Number.parseFloat(row.style.getPropertyValue('--transcript-measured-height'));
          const off = Math.abs(size * devicePixelRatio - Math.round(size * devicePixelRatio));
          return off > 0.012 || Math.abs(size - held) > 0.012
            ? [`${row.dataset.timelineKey}: ${size}, held ${held}`]
            : [];
        }),
    });
    return keys;
  });
  assert.equal(keys.length, 2);
  assert.deepEqual(await page.evaluate(() => window.fixture.missed()), [], 'every row is measured to begin with');
  return page;
}

const answered = (at) => ({
  kind: 'tool',
  id: `late-${at}`,
  name: 'read',
  args: { path: 'src/y.ts' },
  result: 'ok',
  completedAt: at,
});

const LANDINGS = {
  'a card that lands at once under reduced motion': async (page) => {
    await page.emulateMediaFeatures([{ name: 'prefers-reduced-motion', value: 'reduce' }]);
    return (item) => ({ items: [...window.fixture.state().items, item] });
  },
  'a prompt that stands whole where it was sent': async () => () => ({
    items: [
      ...window.fixture.state().items,
      { kind: 'user', id: 'sent-now', text: 'And another thing', at: 9_500_000 },
    ],
  }),
  'cards still easing as the view is covered': async (page) => {
    await page.evaluate(async (item) => {
      const { set, state, frame } = window.fixture;
      set({ items: [...state().items, item] });
      await frame();
      await frame();
    }, answered(9_200_000));
    return () => ({ visit: 1 });
  },
};

for (const [name, prepare] of Object.entries(LANDINGS)) {
  test(`a row that changes in one commit with ${name} is measured`, async (t) => {
    const page = await openedNudged(t);
    const change = await prepare(page);
    const missed = await page.evaluate(
      async (source, item, unit) => {
        const { set, settle, nudged, keys, missed } = window.fixture;
        const other = new Function(`return (${source})`)();
        set({ ...other(item), ...nudged(keys[0], unit) });
        await settle();
        return missed();
      },
      String(change),
      answered(9_400_000),
      UNIT
    );
    assert.deepEqual(missed, []);
  });
}

test('a body that finishes parsing in one commit with a card that lands is measured', async (t) => {
  const page = await openedNudged(t);
  const change = await LANDINGS['a card that lands at once under reduced motion'](page);
  const got = await page.evaluate(
    async (source, item, unit) => {
      const { set, settle, nudged, keys, missed, rowOf } = window.fixture;
      set(nudged(keys[0], 0, true));
      await settle();
      const pending = rowOf(keys[0]).querySelectorAll('[data-transcript-pending]').length;
      set({ ...new Function(`return (${source})`)()(item), ...nudged(keys[0], unit) });
      await settle();
      return { pending, missed: missed() };
    },
    String(change),
    answered(9_400_000),
    UNIT
  );
  assert.deepEqual(got, { pending: 1, missed: [] });
});

/** What changes rows with no change in the page to tell of it; each takes the least there is to one of them. */
const SILENT = {
  'the text size, which changes another row by more': ([a, b], unit) => {
    document.documentElement.style.setProperty(`--late-${a}`, '3px');
    document.documentElement.style.setProperty(`--late-${b}`, `${unit}px`);
  },
  'a font that comes in': async ([, b], unit, font) => {
    document.documentElement.style.setProperty(`--late-${b}`, `${unit}px`);
    const face = new FontFace('late', `url(data:font/woff2;base64,${font})`);
    document.fonts.add(face);
    await face.load();
  },
  'an image that comes in': async ([, b], unit) => {
    const { rowOf, keys } = window.fixture;
    const image = new Image();
    image.style.cssText = 'position:absolute;width:4px;height:4px';
    rowOf(keys[1]).querySelector('.nudge').append(image);
    await window.fixture.settle();
    document.documentElement.style.setProperty(`--late-${b}`, `${unit}px`);
    image.src = 'data:image/svg+xml,<svg xmlns="http://www.w3.org/2000/svg" width="4" height="4"/>';
    await image.decode();
  },
};

const FONT = readFileSync(
  createRequire(import.meta.url).resolve('katex/dist/fonts/KaTeX_Size3-Regular.woff2'),
  'base64'
);
for (const [name, change] of Object.entries(SILENT)) {
  test(`a row changed by ${name} is measured`, async (t) => {
    const page = await openedNudged(t);
    const got = await page.evaluate(
      async (source, unit, font) => {
        const { settle, missed, rowOf, keys } = window.fixture;
        const before = rowOf(keys[1]).getBoundingClientRect().height;
        await new Function(`return (${source})`)()(['a', 'b'], unit, font);
        await settle();
        return { grew: rowOf(keys[1]).getBoundingClientRect().height > before, missed: missed() };
      },
      String(change),
      UNIT,
      FONT
    );
    assert.deepEqual(got, { grew: true, missed: [] });
  });
}

test('every row is measured on a screen of another pixel ratio', async (t) => {
  const page = await openedNudged(t);
  await page.setViewport({ width: 1100, height: 900, deviceScaleFactor: 1.5 });
  const missed = await page.evaluate(async () => {
    // Chrome sends it as the page's zoom changes with the screen's, which an emulated ratio leaves as it was.
    window.dispatchEvent(new Event('resize'));
    await window.fixture.settle();
    return window.fixture.missed();
  });
  assert.equal(await page.evaluate(() => devicePixelRatio.toFixed(2)), '1.50');
  assert.deepEqual(missed, []);
});

// Rows are parsed above the view after it is shown, and take their own heights for the ones they were counted at.
test('a row that takes another height above the view leaves the room a closed strip left under the rows', async (t) => {
  const browser = await launchSwitchBrowser({ virtualTime: true });
  t.after(() => browser.close());
  const p = await openSwitchPage(browser, { virtualTime: true });
  await p.act(({ rig } = window) => {
    rig.core.seed('A', 20, { tools: 2 });
    rig.ws.open(rig.ws.session('A'));
    rig.core.todo('A', 5, 5);
  });
  const room = (view) => view.dock - view.last.bottom;
  const after = async (act) => paneFrames(await p.frames(act, { count: 90 })).at(-1);
  const open = await after(() => {});
  const closed = await after((rig) => rig.core.todo('A', 0, 0));
  assert.ok(room(closed) - room(open) > 40, 'the strip closed and left its room');
  const read = await after(() => {
    const view = document.querySelector('.persistent-pane-surface:not([data-retained]) .transcript');
    const above = [...view.querySelectorAll('.transcript-virtual-row')].findLast(
      (row) => row.getBoundingClientRect().bottom < view.getBoundingClientRect().top
    );
    above.firstElementChild.style.paddingBottom = '24px';
  });
  assert.equal(read.height - closed.height, 24, 'the row above took its height');
  assert.deepEqual([read.offsets, room(read)], [closed.offsets, room(closed)], 'no row in view moved');
  assert.deepEqual(p.errors, []);
  await p.close();
});
