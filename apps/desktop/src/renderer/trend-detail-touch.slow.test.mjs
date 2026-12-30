// A PC with a mouse and a touch screen: real touch input, so the browser itself sends the mouse events and leaves the
// `:hover` that follow a tap.
import assert from 'node:assert/strict';
import test from 'node:test';
import { fileURLToPath } from 'node:url';
import { build } from './test-support/cached-build.mjs';
import { freshPage } from './test-support/shared-chrome.mjs';

const ENTRY = `
  import { useState } from 'react';
  import { createRoot } from 'react-dom/client';
  import { CurveChart } from './stats/stats-curves.tsx';
  import { installTouchGestures } from './touch-gestures.ts';
  import { UsageTrend } from './UsageTrend.tsx';
  installTouchGestures();
  const hourly = Array.from({ length: 6 }, (_, hour) => ({
    key: String(hour), label: '0' + hour + ':00', tokens: 100 + hour, turns: 1, costUsd: 1, costKnownTurns: 1, providers: [],
  }));
  const days = Array.from({ length: 8 }, (_, at) => ({ ago: 7 - at, value: 10 + at }));
  const plan = { id: 'plan', name: 'Plan', note: '', days, said: '17', widest: '17', changes: [] };
  function Days() {
    const [day, setDay] = useState(null);
    return (
      <CurveChart id="days" label="Days" figures={{ to: '2026-12-24' }} span={7} curves={[plan]} high={240} onFront={() => {}}
        scale={{ step: 5, tick: String }} day={day} onDay={setDay} pointed={(ago) => [{ ...plan, says: [String(ago)] }]} />
    );
  }
  createRoot(document.getElementById('root')).render(
    <>
      <UsageTrend daily={[]} hourly={hourly} view="hour" providerOrder={[]} providers={[]} period={{}} loading={false} />
      <Days />
    </>
  );
`;

async function open(t) {
  const resolveDir = fileURLToPath(new URL('.', import.meta.url));
  const [script, styles] = await Promise.all([
    build({
      stdin: { resolveDir, loader: 'tsx', contents: ENTRY },
      bundle: true,
      write: false,
      format: 'iife',
      jsx: 'automatic',
      define: { 'process.env.NODE_ENV': '"production"' },
      loader: { '.css': 'empty' },
    }),
    build({
      stdin: {
        resolveDir,
        loader: 'css',
        contents: '@import "./ui/tokens.css"; @import "./desktop.css"; @import "./stats/stats.css";',
      },
      outfile: 'trend-detail-touch.css',
      bundle: true,
      write: false,
    }),
  ]);
  const page = await freshPage(t);
  await page.setViewport({ width: 800, height: 900 });
  await page.setContent('<!doctype html><body><div id="root" style="margin: 300px 40px 0"></div></body>');
  await page.addStyleTag({ content: styles.outputFiles[0].text });
  await page.addScriptTag({ content: script.outputFiles[0].text });
  const bars = await page.waitForSelector('.stats-trend-bar').then(() => page.$$('.stats-trend-bar'));
  assert.equal(await page.evaluate(() => matchMedia('(pointer: fine)').matches), true, 'its first pointer is a mouse');
  const middle = async (index) => {
    const { x, y, width, height } = await bars[index].boundingBox();
    return [x + width / 2, y + height / 2];
  };
  return {
    page,
    middle,
    tap: async (index) => page.touchscreen.tap(...(await middle(index))),
    /** Waits until the card tells of that bar, or of none. */
    tells: (wanted) =>
      page.waitForFunction(
        (wanted) => (document.querySelector('.stats-trend-detail-heading b')?.textContent ?? null) === wanted,
        { timeout: 5_000 },
        wanted
      ),
  };
}

test('one tap opens the card of a bar, the next closes it, and one on another bar or outside moves or closes it', async (t) => {
  const { page, tap, tells } = await open(t);
  await tap(1);
  await tells('01:00');
  await tap(1);
  await tells(null);
  await tap(1);
  await tells('01:00');
  await tap(4);
  await tells('04:00');
  await tap(4);
  await tells(null);
  await tap(4);
  await tells('04:00');
  await page.touchscreen.tap(400, 150);
  await tells(null);
});

test('a mouse that comes back after a finger opens the card by its first move onto a bar, and closes it as it leaves', async (t) => {
  const { page, middle, tap, tells } = await open(t);
  await tap(1);
  await tap(1);
  await tells(null);
  await page.mouse.move(...(await middle(3)));
  await tells('03:00');
  await page.mouse.move(400, 150);
  await tells(null);
});

test('a day of a chart is marked by a tap or a drag along it, never by a drag up, a second finger or a press beside it', async (t) => {
  const { page } = await open(t);
  // Nothing takes the drags over, so no pointercancel tells that they were no taps.
  await page.evaluate(() =>
    document.addEventListener('touchmove', (event) => event.preventDefault(), { passive: false })
  );
  const { x, y, width, height } = await (await page.$('.pubstats-chart')).boundingBox();
  const [midX, midY] = [x + width / 2, y + height / 2];
  const marked = () =>
    page.evaluate(
      () =>
        new Promise((resolve) =>
          requestAnimationFrame(() =>
            requestAnimationFrame(() =>
              resolve(document.querySelector('.pubstats-chart [role="status"] li > b')?.textContent)
            )
          )
        )
    );
  const down = (dx = 0, dy = 0) => page.touchscreen.touchStart(midX + dx, midY + dy);

  await page.touchscreen.tap(x + width - 14, midY);
  assert.equal(await marked(), '0', 'a tap');
  const up = await down();
  for (const dy of [-6, -20, -50]) await up.move(midX + 3, midY + dy);
  assert.equal(await marked(), undefined, 'a drag up');
  await up.end();
  assert.equal(await marked(), undefined, 'the lift after it');

  for (const [name, beside] of [
    ['on the chart', midY + 40],
    ['beside it', y - height / 2],
  ]) {
    const first = await down();
    const second = await page.touchscreen.touchStart(midX + 60, beside);
    await first.move(midX - 80, midY);
    await second.move(midX + 140, beside);
    await second.end();
    await first.end();
    assert.equal(await marked(), undefined, `a second finger ${name}`);
  }

  const along = await down();
  await along.move(midX + 2, midY);
  assert.equal(await marked(), undefined, 'a finger that has not left its place yet');
  await along.move(x + width - 14, midY + 4);
  assert.equal(await marked(), '0', 'a drag along it');
  await along.end();
  assert.equal(await marked(), '0', 'the lift after it');
  await page.mouse.click(400, 150);
  assert.equal(await marked(), undefined, 'a mouse pressed beside it');
});
