import assert from 'node:assert/strict';
import test from 'node:test';
import { fileURLToPath } from 'node:url';
import { build } from '../test-support/cached-build.mjs';
import puppeteer from 'puppeteer-core';

const ANDROID_UA =
  'Mozilla/5.0 (Linux; Android 14; Pixel 7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/130.0.0.0 Mobile Safari/537.36';

let browser;
let script;
let styles;
test.before(async () => {
  const resolveDir = fileURLToPath(new URL('..', import.meta.url));
  const [bundle, css] = await Promise.all([
    build({
      stdin: {
        resolveDir,
        loader: 'tsx',
        contents: `
          import "./process-shim";
          import React from "react";
          import { createRoot } from "react-dom/client";
          import { ModelManagementPanel } from "./settings/model-management-panel";

          const models = Array.from({ length: 60 }, (_, index) => ({
            provider: "openai-oauth",
            model: "gpt-model-" + index,
            display: "GPT model " + index,
            effortOptions: [],
            fastCapable: false,
            fastPreferred: false,
          }));
          const data = {
            providerSetup: {
              oauth: [{ id: "openai-oauth", name: "OpenAI", group: "oauth", authenticated: true }],
              api: [],
              local: [],
            },
            models,
            __loadedSections: ["providerSetup", "models"],
          };
          createRoot(document.getElementById("root")).render(
            <ModelManagementPanel
              api={{}}
              data={data}
              snapshot={{ provider: "openai-oauth", model: "gpt-model-0" }}
              pending=""
              run={async () => undefined}
              confirm={() => {}}
            />
          );
        `,
      },
      bundle: true,
      write: false,
      outfile: 'model-management-phone-scroll.js',
      loader: { '.svg': 'dataurl', '.png': 'dataurl', '.jpg': 'dataurl', '.woff': 'dataurl', '.woff2': 'dataurl' },
      format: 'iife',
      jsx: 'automatic',
      define: { 'process.env.NODE_ENV': '"production"', 'import.meta.url': '"http://mixdog.test/assets/index.js"' },
    }),
    build({
      stdin: {
        resolveDir,
        loader: 'css',
        contents:
          '@import "./font-faces.css"; @import "./ui/tokens.css"; @import "./styles.css"; @import "./desktop.css"; @import "./settings/settings.css"; @import "./mobile-web-runtime.css";',
      },
      outfile: 'model-management-phone-scroll.css',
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

async function openCard({ phone }) {
  const page = await browser.newPage();
  await page.emulateMediaFeatures([{ name: 'prefers-reduced-motion', value: 'reduce' }]);
  if (phone) {
    await page.setUserAgent(ANDROID_UA);
    await page.setViewport({ width: 412, height: 780, deviceScaleFactor: 2, isMobile: true, hasTouch: true });
  } else {
    await page.setViewport({ width: 1280, height: 800 });
  }
  await page.setContent(
    `<!doctype html><html${phone ? ' data-mixdog-mobile-tabs' : ''}><head><meta name="viewport" content="width=device-width, initial-scale=1"></head><body><div id="root"></div></body></html>`
  );
  await page.addStyleTag({ content: 'html, body { margin: 0; }' });
  for (const content of styles) await page.addStyleTag({ content });
  await page.addScriptTag({ content: script });
  await page.waitForSelector('[data-model-provider="openai-oauth"]', { timeout: 5000 });
  await page.click('[data-model-provider="openai-oauth"]');
  await page.waitForSelector('[data-model-card] .model-mgmt-row', { timeout: 5000 });
  await page.evaluate(async () => {
    await document.fonts.ready;
    await Promise.allSettled(
      document
        .getAnimations()
        .filter((animation) => animation.effect?.getComputedTiming().endTime !== Number.POSITIVE_INFINITY)
        .map((animation) => animation.finished)
    );
  });
  return page;
}

const layout = (page) =>
  page.evaluate(() => {
    const dialog = document.querySelector('.model-mgmt-dialog');
    const body = dialog.querySelector('.model-mgmt-dialog-body');
    const box = (node) => node.getBoundingClientRect();
    return {
      viewport: window.innerHeight,
      listInBody: body.contains(dialog.querySelector('.model-mgmt-list')),
      bodyOverflowY: getComputedStyle(body).overflowY,
      bodyClientHeight: body.clientHeight,
      bodyScrollHeight: body.scrollHeight,
      bodyScrollTop: body.scrollTop,
      cardScrollTop: dialog.scrollTop,
      headerTop: box(dialog.querySelector(':scope > header')).top,
      footerBottom: box(dialog.querySelector(':scope > footer')).bottom,
      swipeAt: (() => {
        const rows = box(body);
        return { x: rows.left + rows.width / 2, y: rows.top + rows.height * 0.75 };
      })(),
    };
  });

function assertScrollsInPlace(before, label) {
  const state = `${label}: ${JSON.stringify(before)}`;
  assert.ok(before.listInBody, state);
  assert.equal(before.bodyOverflowY, 'auto', state);
  assert.ok(before.bodyScrollHeight > before.bodyClientHeight + 200, `the rows outgrow the body: ${state}`);
  assert.ok(before.headerTop >= 0, `the header is on screen: ${state}`);
  assert.ok(before.footerBottom <= before.viewport + 0.5, `the actions are on screen: ${state}`);
}

test('on a phone a finger swipe over the model rows scrolls them while the header and actions stay put', async () => {
  const page = await openCard({ phone: true });
  const before = await layout(page);
  assertScrollsInPlace(before, 'phone');
  const { x, y } = before.swipeAt;
  await page.touchscreen.touchStart(x, y);
  for (let step = 1; step <= 6; step += 1) await page.touchscreen.touchMove(x, y - step * 40);
  await page.touchscreen.touchEnd();
  // The swipe's scroll lands on the compositor's time: a swipe that never lands fails below.
  await page
    .waitForFunction(() => document.querySelector('.model-mgmt-dialog-body').scrollTop > 0, { timeout: 5000 })
    .catch(() => {});
  const after = await layout(page);
  const state = JSON.stringify(after);
  assert.ok(after.bodyScrollTop > 0, `the swipe scrolls the rows: ${state}`);
  assert.equal(after.cardScrollTop, 0, `the card itself stays still: ${state}`);
  assert.equal(after.headerTop, before.headerTop, `the header stays: ${state}`);
  assert.equal(after.footerBottom, before.footerBottom, `the actions stay: ${state}`);
  await page.close();
});

test('on the desktop the model card keeps its scrolling body inside the window', async () => {
  const page = await openCard({ phone: false });
  assertScrollsInPlace(await layout(page), 'desktop');
  await page.close();
});
