import assert from 'node:assert/strict';
import test from 'node:test';
import { fileURLToPath } from 'node:url';
import { build } from './test-support/cached-build.mjs';
import puppeteer from 'puppeteer-core';

// Android's shell resizes the WebView (layout and visual viewport shrink); iOS
// WKWebView keeps the layout viewport and only shrinks/pans the visual one.
const resolveDir = fileURLToPath(new URL('.', import.meta.url));
const loader = { '.woff': 'dataurl', '.woff2': 'dataurl', '.ttf': 'dataurl', '.svg': 'dataurl' };
const WIDTH = 412;
const FULL = 900;
const KEYBOARD = 360;

const PAGE = `<!doctype html><html data-mixdog-mobile-tabs><head>
  <meta name="viewport" content="width=device-width, initial-scale=1.0, minimum-scale=1.0, maximum-scale=1.0, user-scalable=no, viewport-fit=cover, interactive-widget=resizes-content">
  </head><body><div id="root"><div class="app-shell"><div class="desktop-body"><main class="workspace">
    <section class="conversation">
      <div class="transcript">${'<p>message</p>'.repeat(80)}<p id="latest">latest</p></div>
      <div class="composer-region"><form class="composer">
        <div class="composer-input-row"><textarea rows="1" aria-label="Message"></textarea></div>
        <div class="composer-footer"><button type="button" class="send-button">↑</button></div>
      </form></div>
    </section>
  </main></div></div></div></body></html>`;

test('phone composer follows the keyboard-shrunk viewport without a double offset', async (t) => {
  const [styles, script] = await Promise.all([
    build({
      stdin: {
        resolveDir,
        loader: 'css',
        contents:
          '@import "./font-faces.css"; @import "./ui/tokens.css"; @import "./styles.css"; @import "./desktop.css"; @import "./mobile-web-runtime.css";',
      },
      outfile: 'mobile-keyboard.css',
      bundle: true,
      write: false,
      loader,
    }),
    build({
      stdin: {
        resolveDir,
        loader: 'ts',
        contents:
          'import { installShellViewport } from "./shell-viewport"; window.__installShellViewport = installShellViewport;',
      },
      bundle: true,
      format: 'iife',
      write: false,
    }),
  ]);
  const browser = await puppeteer.launch({
    ...(process.env.CHROME_PATH ? { executablePath: process.env.CHROME_PATH } : { channel: 'chrome' }),
    headless: true,
  });
  t.after(() => browser.close());

  const open = async (stubVisualViewport) => {
    const page = await browser.newPage();
    await page.setViewport({ width: WIDTH, height: FULL, isMobile: true, hasTouch: true, deviceScaleFactor: 1 });
    await page.setContent(PAGE);
    await page.addStyleTag({ content: styles.outputFiles[0].text });
    await page.evaluate((stub) => {
      if (stub) {
        // iOS-style keyboard: the visual viewport is a separate, pannable frame.
        const visual = new EventTarget();
        Object.assign(visual, { width: innerWidth, height: innerHeight, offsetLeft: 0, offsetTop: 0 });
        Object.defineProperty(window, 'visualViewport', { configurable: true, value: visual });
      }
    }, stubVisualViewport);
    await page.addScriptTag({ content: script.outputFiles[0].text });
    await page.evaluate(() => {
      window.__installShellViewport();
      const transcript = document.querySelector('.transcript');
      transcript.scrollTop = transcript.scrollHeight;
    });
    return page;
  };
  const settle = (page) =>
    page.evaluate(() => new Promise((resolve) => requestAnimationFrame(() => requestAnimationFrame(resolve))));
  const waitForViewportHeight = (page, height) =>
    page.evaluate(async (expected) => {
      const frame = () => new Promise((resolve) => requestAnimationFrame(resolve));
      for (let count = 0; count < 60; count += 1) {
        const visible = Math.round(window.visualViewport?.height ?? window.innerHeight);
        if (visible === expected && document.documentElement.style.getPropertyValue('--vvh') === `${expected}px`) {
          break;
        }
        await frame();
      }
      await frame();
    }, height);
  // The home-bar room the dock gives up or takes back with the keyboard eases (07-mobile-chrome.css): read where it lands.
  const measure = (page) =>
    page.evaluate(async () => {
      await Promise.all(
        document
          .querySelector('.composer-region')
          .getAnimations()
          .map((motion) => motion.finished)
      );
      const rect = (selector) => document.querySelector(selector).getBoundingClientRect();
      const transcript = document.querySelector('.transcript');
      transcript.scrollTop = transcript.scrollHeight;
      return {
        body: { top: rect('body').top, bottom: rect('body').bottom },
        composer: rect('.composer').bottom,
        region: { top: rect('.composer-region').top, bottom: rect('.composer-region').bottom },
        transcript: { top: rect('.transcript').top, bottom: rect('.transcript').bottom },
        latest: rect('#latest').bottom,
      };
    });
  const assertFrame = (geometry, top, bottom) => {
    assert.equal(Math.round(geometry.body.top), top, 'body starts at the visible top');
    assert.equal(Math.round(geometry.body.bottom), bottom, 'body ends at the visible bottom (one offset only)');
    assert.equal(Math.round(geometry.region.bottom), bottom, 'composer region sits on the visible bottom');
    assert.ok(geometry.composer <= bottom && geometry.composer > bottom - 64, 'composer is above the keyboard');
    // The dock is the scroller's in-flow sibling: the scroller ends where the
    // dock starts, so its pinned last row lands right above the composer
    // instead of behind the keyboard.
    assert.equal(Math.round(geometry.transcript.top), top, 'transcript starts at the visible top');
    assert.equal(
      Math.round(geometry.transcript.bottom),
      Math.round(geometry.region.top),
      'transcript ends where the composer dock starts'
    );
    assert.ok(
      geometry.latest <= geometry.region.top && geometry.latest > top,
      'latest message stays above the composer'
    );
  };

  await t.test('Android shell: the WebView itself shrinks to the keyboard', async () => {
    const page = await open(false);
    await settle(page);
    const resting = await measure(page);
    assertFrame(resting, 0, FULL);
    await page.setViewport({
      width: WIDTH,
      height: FULL - KEYBOARD,
      isMobile: true,
      hasTouch: true,
      deviceScaleFactor: 1,
    });
    await waitForViewportHeight(page, FULL - KEYBOARD);
    assertFrame(await measure(page), 0, FULL - KEYBOARD);
    await page.setViewport({ width: WIDTH, height: FULL, isMobile: true, hasTouch: true, deviceScaleFactor: 1 });
    await waitForViewportHeight(page, FULL);
    assert.deepEqual(await measure(page), resting, 'closing the keyboard restores the resting frame');
    await page.close();
  });

  await t.test('iOS WKWebView: only the visual viewport shrinks and pans', async () => {
    const page = await open(true);
    await settle(page);
    const resting = await measure(page);
    assertFrame(resting, 0, FULL);
    const pan = 120;
    const setVisual = (height, offsetTop) =>
      page.evaluate(
        (height, offsetTop) => {
          Object.assign(window.visualViewport, { height, offsetTop });
          window.visualViewport.dispatchEvent(new Event('resize'));
          window.visualViewport.dispatchEvent(new Event('scroll'));
        },
        height,
        offsetTop
      );
    await setVisual(FULL - KEYBOARD, pan);
    await settle(page);
    assertFrame(await measure(page), pan, pan + FULL - KEYBOARD);
    await setVisual(FULL, 0);
    await settle(page);
    assert.deepEqual(await measure(page), resting, 'closing the keyboard restores the resting frame');
    await page.close();
  });
});
