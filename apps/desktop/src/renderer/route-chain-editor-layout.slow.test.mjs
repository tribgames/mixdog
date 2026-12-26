import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import puppeteer from 'puppeteer-core';

// Stylesheets in the renderer's load order: desktop.css (route editor layer,
// then the shell overrides), then the chain editor's own chunk stylesheet.
const css = ['./desktop/23-route-editor.css', './desktop/shell-overrides.css', './route-chain-editor.css']
  .map((path) => readFileSync(new URL(path, import.meta.url), 'utf8'))
  .join('\n');
const html = (phone) => `<!doctype html><html${phone ? ' data-mixdog-mobile-tabs' : ''}><head>
<style>${css}</style></head><body>
<ul class="route-chain-list" style="width:320px"><li class="route-chain-row">
<button>::</button>
<div class="route-field"><button>GPT-6-Luna Auto</button></div>
</li></ul></body></html>`;

// A chain row's menu opens at the width of its field, so on a phone too the field
// must fill the row, or the open menu shrinks to the model's name and cuts its values.
test("a route chain row's field fills its row on desktop and phone", async (t) => {
  const browser = await puppeteer.launch({
    ...(process.env.CHROME_PATH ? { executablePath: process.env.CHROME_PATH } : { channel: 'chrome' }),
    headless: true,
  });
  t.after(() => browser.close());
  const page = await browser.newPage();
  for (const phone of [false, true]) {
    await page.setContent(html(phone));
    const m = await page.evaluate(() => {
      const row = document.querySelector('.route-chain-row').getBoundingClientRect();
      const field = document.querySelector('.route-field').getBoundingClientRect();
      return { fieldRight: field.right, rowRight: row.right, field: field.width };
    });
    const surface = phone ? 'phone' : 'desktop';
    assert.ok(m.field > 250, `${surface}: the field is wider than its text (${JSON.stringify(m)})`);
    assert.ok(Math.abs(m.fieldRight - m.rowRight) < 1, `${surface}: the field reaches the row's end`);
  }
});
