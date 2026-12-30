import { fileURLToPath } from 'node:url';
import { build, noLazyChunks } from './cached-build.mjs';
import puppeteer from 'puppeteer-core';
import { launchPuppeteerBrowser } from './browser-launch.mjs';
import { PREVIEW_FRAME_PATH, sendPreviewFrame } from '../../../../relay/lib/relay-preview-frame.mjs';
import { testVirtualModules } from '../../../scripts/test-virtual-modules.mjs';
import { freshPage } from './shared-chrome.mjs';

const RELAY_ORIGIN = 'https://relay.test';

const BODY = `<div id="root"><div class="app-shell"><div class="pane-side-dock" data-open="true"><div class="pane-side-dock-main">
  <aside class="workbench-side-panel" data-side="right" data-embedded="true"><div class="workbench-side-panel-content">
  <div class="workbench-side-panel-body"><section class="workbench-side-section" data-sectioned="false">
  <div class="workbench-side-section-body"></div></section></div></div></aside></div></div></div></div><div id="viewer"></div>`;
const VIEWPORT =
  'width=device-width, initial-scale=1.0, minimum-scale=1.0, maximum-scale=1.0, user-scalable=no, viewport-fit=cover';

export const wait = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

/** Chrome as people run it: Puppeteer turns off the process a frame without an origin has of its own. */
export async function launchIsolatingFrames(options) {
  const defaults = await puppeteer.defaultArgs(options);
  const disabled = defaults.filter((flag) => flag.startsWith('--disable-features=') && /IsolateSandbox/.test(flag));
  return launchPuppeteerBrowser(puppeteer, { ...options, ignoreDefaultArgs: disabled });
}

const PHONE = { width: 390, height: 844, deviceScaleFactor: 1, isMobile: true, hasTouch: true };

/** In the page: from now on, notes the events of a tap at `x`, `y` and what lies under that point. */
function noteTap(x, y) {
  window.tapNote?.stop();
  const name = (element) => element?.outerHTML?.slice(0, element.outerHTML.indexOf('>') + 1) ?? null;
  const under = () => document.elementFromPoint(x, y);
  const before = under();
  const events = [];
  const stop = new AbortController();
  for (const type of ['touchstart', 'touchend', 'touchcancel', 'contextmenu', 'click'])
    addEventListener(
      type,
      (event) => events.push({ type, target: name(event.target), underChanged: under() !== before }),
      { capture: true, passive: true, signal: stop.signal }
    );
  window.tapNote = {
    stop: () => stop.abort(),
    report: () => ({ at: [x, y], under: name(before), underNow: name(under()), changed: under() !== before, events }),
  };
}

/** `relay`: the shell is served from a relay origin that answers /preview-frame. `isolateFrames` holds for the whole test file.
 *  `viewport`: another screen than the phone's; on one without `hasTouch` the page has a mouse, and `tap` a finger beside it. */
export async function openPhone(t, harness, name, { relay = false, isolateFrames = false, viewport = PHONE } = {}) {
  const resolveDir = fileURLToPath(new URL('..', import.meta.url));
  const assets = { '.woff': 'dataurl', '.woff2': 'dataurl', '.ttf': 'dataurl', '.svg': 'dataurl', '.png': 'dataurl' };
  const [bundle, styles] = await Promise.all([
    build({
      stdin: { resolveDir, loader: 'tsx', contents: harness },
      bundle: true,
      write: false,
      logLevel: 'error',
      format: 'iife',
      jsx: 'automatic',
      outdir: name,
      define: { 'process.env.NODE_ENV': '"production"' },
      loader: assets,
      plugins: [testVirtualModules, noLazyChunks],
    }),
    build({
      stdin: {
        resolveDir,
        loader: 'css',
        contents:
          '@import "./ui/tokens.css"; @import "./styles.css"; @import "./desktop.css"; @import "./pane-layout.css"; @import "./pane-side-dock-bottom.css"; @import "./mobile-web-runtime.css";',
      },
      outfile: `${name}.css`,
      bundle: true,
      write: false,
      logLevel: 'error',
      loader: { ...assets, '.jpg': 'dataurl' },
    }),
  ]);
  const css = [styles, bundle].flatMap((result) => result.outputFiles.filter((file) => file.path.endsWith('.css')));
  const launch = isolateFrames ? launchIsolatingFrames : (options) => launchPuppeteerBrowser(puppeteer, options);
  const page = await freshPage(t, { launch });
  if (viewport.isMobile)
    await page.setUserAgent({
      userAgent:
        'Mozilla/5.0 (Linux; Android 14; Pixel 7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/130.0.0.0 Mobile Safari/537.36',
    });
  await page.setViewport(viewport);
  const messages = [];
  page.on('pageerror', (error) => messages.push(error.message));
  page.on('console', (message) => messages.push(message.text()));
  const shell = `<!doctype html><html data-mixdog-mobile-tabs><head><meta name="viewport" content="${VIEWPORT}"><style>${css
    .map((file) => file.text)
    .join('\n')}</style></head><body>${BODY}</body></html>`;
  if (relay) {
    // The relay's own /preview-frame (its page and headers), so a page reaches
    // its frame the way it does on a paired phone, scripts and paint report included.
    const frame = {};
    sendPreviewFrame(
      { method: 'GET' },
      { writeHead: (status, headers) => Object.assign(frame, { status, headers }), end: (body) => (frame.body = body) }
    );
    await page.setRequestInterception(true);
    page.on('request', (request) => {
      const url = new URL(request.url());
      if (url.origin !== RELAY_ORIGIN) return request.continue();
      if (url.pathname === PREVIEW_FRAME_PATH) return request.respond(frame);
      return request.respond({ status: 200, contentType: 'text/html; charset=utf-8', body: shell });
    });
    await page.goto(`${RELAY_ORIGIN}/`);
  } else await page.setContent(shell);
  await page.addScriptTag({ content: bundle.outputFiles.find((file) => file.path.endsWith('.js')).text });
  const cdp = await page.target().createCDPSession();
  if (viewport.hasTouch) await cdp.send('Emulation.setTouchEmulationEnabled', { enabled: true, maxTouchPoints: 5 });
  let last = 0;
  // At a finger's pace and with the browser's own time stamps: Chrome moves a scroll by the stamps of the touches against
  // the time of its frames, and with others a swipe that is over leaves the page partway.
  const touch = async (type, points) => {
    await wait(last + 16 - Date.now());
    last = Date.now();
    await cdp.send('Input.dispatchTouchEvent', {
      type,
      touchPoints: points.map(([x, y], id) => ({ x, y, id: id + 1 })),
    });
  };
  let tapped = false;
  const tap = async (x, y) => {
    await page.evaluate(noteTap, x, y);
    tapped = true;
    await touch('touchStart', [[x, y]]);
    await touch('touchEnd', []);
  };
  // A tap can get lost without a trace: a wait that fails after one says what the page got of it.
  for (const method of ['waitForFunction', 'waitForSelector']) {
    const original = page[method].bind(page);
    page[method] = (...args) =>
      original(...args).catch(async (error) => {
        if (tapped) {
          const note = await page.evaluate(() => window.tapNote?.report()).catch((failure) => failure.message);
          error.message += `\nlast tap: ${JSON.stringify(note)}`;
        }
        throw error;
      });
  }
  return { page, messages, touch, tap };
}
