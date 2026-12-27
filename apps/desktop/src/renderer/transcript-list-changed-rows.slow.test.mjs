// Every row whose size changed is measured, however the change came: with a box that lands in the same commit, or with no
// change in the page at all, and by the least layout counts in, which no resize tells of. A row the list missed ends off a
// device pixel, and what stands under it moves by that. In Chrome at a screen of one and a quarter.
import assert from 'node:assert/strict';
import test from 'node:test';
import puppeteer from 'puppeteer-core';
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
