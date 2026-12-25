// The context panel's head and foot as Chrome lays them out on a narrow phone.
import assert from 'node:assert/strict';
import test from 'node:test';
import { dockPage, show } from '../test-support/composer-dock-page.mjs';

const PLACES = { 'below-right': [['model']], 'below-left': [['context']] };

async function openPanel(t, textScale) {
  const page = await dockPage(t, { phone: { width: 360, height: 760, deviceScaleFactor: 2 } });
  await page.evaluate((scale) => document.documentElement.style.setProperty('--mx-content-scale', scale), textScale);
  await show(page, { places: PLACES });
  await page.tap('.session-context-indicator > button');
  await page.waitForSelector('.composer-island-panel[data-panel="context"] .session-rail-context');
  await page.evaluate(() => window.settled());
  return page;
}

test('the figures stand whole beside the title at 360 px, with large text and a long title', async (t) => {
  const page = await openPanel(t, 1.4);
  for (const title of ['Context', 'コンテキスト']) {
    const head = await page.evaluate((words) => {
      const panel = document.querySelector('.composer-island-panel[data-panel="context"]');
      const [tab, meta, close] = ['tab', 'phead-meta', 'close'].map((part) =>
        panel.querySelector(`.composer-island-${part}`)
      );
      tab.lastChild.data = words;
      const figures = document.createRange();
      figures.selectNodeContents(meta);
      const name = document.createRange();
      name.selectNodeContents(tab);
      const box = (range) => range.getBoundingClientRect();
      const bounds = tab.parentElement.getBoundingClientRect();
      return {
        text: meta.textContent,
        apart: box(name).right < box(figures).left && box(figures).right <= close.getBoundingClientRect().left,
        whole:
          meta.scrollWidth <= meta.clientWidth &&
          box(figures).top >= bounds.top &&
          box(figures).bottom <= bounds.bottom,
      };
    }, title);
    assert.deepEqual(head, { text: '84k / 200k · 42.0%', apart: true, whole: true }, title);
  }
});

test('a refused Compact keeps its whole border', async (t) => {
  const page = await openPanel(t, 1);
  const button = await page.$('.composer-island-panel[data-panel="context"] .composer-island-button:disabled');
  const box = await button.evaluate((node) => {
    // The width a hairline was lost at: it ends on half a unit.
    node.style.width = '94.5px';
    const { x, y, width, height } = node.getBoundingClientRect();
    return { x: x - 4, y: y + height / 2, width: width + 8, height: 1 };
  });
  const row = await page.screenshot({ clip: box, encoding: 'base64' });
  const edges = await page.evaluate(async (image) => {
    const bitmap = await createImageBitmap(await (await fetch(`data:image/png;base64,${image}`)).blob());
    const canvas = new OffscreenCanvas(bitmap.width, 1);
    const context = canvas.getContext('2d');
    context.drawImage(bitmap, 0, 0);
    const { data } = context.getImageData(0, 0, bitmap.width, 1);
    const ink = (at) => Math.abs(data[at * 4] - data[0]);
    const strongest = (from, to) => Math.max(...Array.from({ length: to - from }, (_, index) => ink(from + index)));
    return { left: strongest(0, 12), right: strongest(bitmap.width - 12, bitmap.width) };
  }, row);
  assert.ok(edges.left > 4, `the left border is drawn: ${edges.left}`);
  assert.ok(edges.right >= edges.left / 2, `and so is the right one: ${JSON.stringify(edges)}`);
});
