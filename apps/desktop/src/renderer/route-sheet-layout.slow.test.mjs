import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import puppeteer from 'puppeteer-core';

const css = ['01-tokens.css', '02-base.css', '23-route-editor.css', '30-dialogs.css']
  .map((name) => readFileSync(new URL(`./desktop/${name}`, import.meta.url), 'utf8'))
  .join('\n');
const rows = (count) =>
  `<button class="route-sheet-row"><span class="route-sheet-label">Speed</span><span class="route-sheet-value">Default</span></button>`.repeat(
    count
  );
const sheet = (count, height, attributes = '') => `<!doctype html><html><head><style>${css}</style></head><body>
<div class="route-sheet" data-state="open" data-placement="above" ${attributes}
  style="left:20px;top:20px;width:224px;height:${height}px;max-height:${height}px">
<div class="route-sheet-rows">${rows(count)}</div></div></body></html>`;

test('the model sheet shows a scrollbar only where the surface cuts it short', async (t) => {
  const browser = await puppeteer.launch({
    ...(process.env.CHROME_PATH ? { executablePath: process.env.CHROME_PATH } : { channel: 'chrome' }),
    headless: true,
    // Headless hides every scrollbar, and with it the width a scrollbar takes.
    ignoreDefaultArgs: ['--hide-scrollbars'],
  });
  t.after(() => browser.close());
  const page = await browser.newPage();

  await page.setContent(sheet(2, 80));
  const grown = await page.evaluate(async (more) => {
    const panel = document.querySelector('.route-sheet');
    const list = panel.firstElementChild;
    const settled = () => Promise.all(panel.getAnimations().map((animation) => animation.finished));
    await settled();
    const before = list.clientWidth;
    list.innerHTML = more;
    const picked = list.clientWidth;
    panel.style.height = '224px';
    panel.style.maxHeight = '224px';
    const easing = list.clientWidth;
    const eases = panel.getAnimations().length > 0;
    await settled();
    return { before, picked, easing, eases, after: list.clientWidth };
  }, rows(6));
  assert.ok(grown.eases, 'the sheet eases to its new height');
  assert.deepEqual(
    [grown.picked, grown.easing, grown.after],
    [grown.before, grown.before, grown.before],
    'the rows keep their width while the sheet grows'
  );

  await page.setContent(sheet(6, 100, 'data-capped=""'));
  const reached = await page.evaluate(() => {
    const panel = document.querySelector('.route-sheet');
    panel.scrollTop = 1000;
    return { top: panel.scrollTop, bar: panel.offsetWidth - panel.clientWidth };
  });
  assert.ok(reached.top > 0 && reached.bar >= 8, `a sheet without room scrolls (${JSON.stringify(reached)})`);
});
