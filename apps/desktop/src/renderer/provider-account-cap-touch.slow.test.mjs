import assert from 'node:assert/strict';
import test from 'node:test';
import { fileURLToPath } from 'node:url';
import { build } from './test-support/cached-build.mjs';
import puppeteer from 'puppeteer-core';

const ANDROID_UA =
  'Mozilla/5.0 (Linux; Android 14; Pixel 7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/130.0.0.0 Mobile Safari/537.36';

let browser;
let script;
let styles;
test.before(async () => {
  const resolveDir = fileURLToPath(new URL('.', import.meta.url));
  const [bundle, css] = await Promise.all([
    build({
      stdin: {
        resolveDir,
        loader: 'tsx',
        contents: `
          import "./process-shim";
          import React, { useState } from "react";
          import { createRoot } from "react-dom/client";
          import { AccountUsage } from "./provider-account-usage";

          window.caps = [];
          function Harness() {
            const [cap, setCap] = useState(50);
            return (
              <AccountUsage
                usage={{ windows: [{ label: "5H", usedPct: 20 }], checkedAt: Date.now(), rows: 1 }}
                name="Work"
                cap={cap}
                onCap={(percent) => {
                  window.caps.push(percent);
                  setCap(percent);
                }}
              />
            );
          }
          createRoot(document.getElementById("usage")).render(<Harness />);
        `,
      },
      bundle: true,
      write: false,
      outfile: 'provider-account-cap-touch.js',
      loader: { '.svg': 'dataurl', '.png': 'dataurl', '.jpg': 'dataurl', '.woff': 'dataurl', '.woff2': 'dataurl' },
      format: 'iife',
      jsx: 'automatic',
      define: { 'process.env.NODE_ENV': '"production"', 'import.meta.url': '"http://mixdog.test/assets/index.js"' },
    }),
    build({
      stdin: {
        resolveDir,
        loader: 'css',
        contents: '@import "./ui/tokens.css"; @import "./desktop.css"; @import "./provider-accounts.css";',
      },
      outfile: 'provider-account-cap-touch.css',
      bundle: true,
      write: false,
      loader: { '.woff': 'dataurl', '.woff2': 'dataurl', '.ttf': 'dataurl', '.svg': 'dataurl' },
    }),
  ]);
  script = bundle.outputFiles.find((file) => file.path.endsWith('.js')).text;
  styles = [
    css.outputFiles[0].text,
    ...bundle.outputFiles.filter((file) => file.path.endsWith('.css')).map((file) => file.text),
  ];
  browser = await puppeteer.launch({
    ...(process.env.CHROME_PATH ? { executablePath: process.env.CHROME_PATH } : { channel: 'chrome' }),
    headless: true,
  });
});
test.after(() => browser?.close());

async function openPhone() {
  const page = await browser.newPage();
  await page.setUserAgent(ANDROID_UA);
  await page.setViewport({ width: 412, height: 780, deviceScaleFactor: 2, isMobile: true, hasTouch: true });
  await page.setContent(
    '<!doctype html><html data-mixdog-mobile-tabs><head><meta name="viewport" content="width=device-width, initial-scale=1"></head>' +
      '<body style="margin:0"><div id="scroller" style="height:780px;overflow-y:auto">' +
      '<div style="height:300px"></div><div id="usage" style="width:212px;margin:0 100px"></div><div style="height:2000px"></div>' +
      '</div></body></html>'
  );
  for (const content of styles) await page.addStyleTag({ content });
  await page.addScriptTag({ content: script });
  await page.waitForSelector('.provider-account-cap input[type="range"]', { timeout: 5000 });
  // Every value the handle shows on its way, not only where it rests.
  await page.evaluate(() => {
    window.shown = [];
    const cap = document.querySelector('.provider-account-cap');
    new MutationObserver(() => window.shown.push(cap.style.getPropertyValue('--cap'))).observe(cap, {
      attributeFilter: ['style'],
    });
  });
  return page;
}

const state = (page) =>
  page.evaluate(() => ({
    value: document.querySelector('.provider-account-cap input').value,
    shown: window.shown,
    caps: window.caps,
    scrollTop: document.getElementById('scroller').scrollTop,
  }));

const trackPoint = (page, share) =>
  page.evaluate((at) => {
    const box = document.querySelector('.provider-account-cap input').getBoundingClientRect();
    return { x: box.left + 6 + (box.width - 12) * at, y: box.top + box.height / 2 };
  }, share);

async function swipe(page, from, dx, dy) {
  await page.touchscreen.touchStart(from.x, from.y);
  for (let step = 1; step <= 8; step += 1)
    await page.touchscreen.touchMove(from.x + (dx * step) / 8, from.y + (dy * step) / 8);
  await page.touchscreen.touchEnd();
}

test('a vertical swipe that starts anywhere on the slider scrolls the page and never changes or saves the cap', async () => {
  const starts = [
    ['the track', 0.9, 0, 6],
    ['the thumb', 0.5, 0, 0],
    ['beside the thumb', 0.5, 11, 0],
    ['before the thumb', 0.5, -11, 0],
  ];
  for (const [where, share, offset, dx] of starts) {
    const page = await openPhone();
    const at = await trackPoint(page, share);
    assert.equal(await page.$eval('.provider-account-cap input', (input) => input.getBoundingClientRect().width), 212);
    await swipe(page, { x: at.x + offset, y: at.y }, dx, -260);
    // The swipe's scroll lands on the compositor's time: a swipe that never lands fails below.
    await page
      .waitForFunction(() => document.getElementById('scroller').scrollTop > 0, { timeout: 5000 })
      .catch(() => {});
    const scrolled = await state(page);
    const label = `${where}: ${JSON.stringify(scrolled)}`;
    assert.ok(scrolled.scrollTop > 0, `the page scrolls from ${label}`);
    assert.equal(scrolled.value, '50', `the cap stays from ${label}`);
    assert.deepEqual(scrolled.shown, [], `the cap never moves on the way from ${label}`);
    await page.evaluate(() => document.activeElement?.blur());
    const left = await state(page);
    assert.equal(left.value, '50', `${where}: leaving the slider keeps the cap: ${JSON.stringify(left)}`);
    assert.deepEqual(left.caps, [], `${where}: nothing is saved: ${JSON.stringify(left)}`);
    await page.close();
  }
});

test('a sideways drag along the cap track moves the cap and saves it once on release', async () => {
  const page = await openPhone();
  const from = await trackPoint(page, 0.5);
  const to = await trackPoint(page, 0.8);
  await swipe(page, from, to.x - from.x, 3);
  await page.waitForFunction(() => window.caps.length > 0, { timeout: 5000 }).catch(() => {});
  const after = await state(page);
  assert.equal(after.value, '80', `the cap follows the finger: ${JSON.stringify(after)}`);
  assert.deepEqual(after.caps, [80], `saved once: ${JSON.stringify(after)}`);
  assert.equal(after.scrollTop, 0);
  await page.close();
});

test('a tap on the cap track leaves the cap alone, and a mouse click there still sets it', async () => {
  const page = await openPhone();
  const at = await trackPoint(page, 0.9);
  await page.touchscreen.tap(at.x, at.y);
  await page.evaluate(() => new Promise((resolve) => setTimeout(resolve, 300)));
  const tapped = await state(page);
  assert.equal(tapped.value, '50', `a tap is no drag: ${JSON.stringify(tapped)}`);
  assert.deepEqual(tapped.caps, []);
  await page.mouse.click(at.x, at.y);
  await page.waitForFunction(() => window.caps.length > 0, { timeout: 5000 }).catch(() => {});
  const clicked = await state(page);
  assert.equal(clicked.value, '90', `the mouse sets it: ${JSON.stringify(clicked)}`);
  assert.deepEqual(clicked.caps, [90]);
  await page.close();
});
