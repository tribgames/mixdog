// Node side of the session-switch rig: bundles session-switch-harness.jsx and the app's stylesheets, and opens them in
// a real Chrome. Each page is a fresh renderer (its own lane store, identity baseline and geometry cache).
import { fileURLToPath } from 'node:url';
import { build } from './cached-build.mjs';
import puppeteer from 'puppeteer-core';
import { testVirtualModules } from '../../../scripts/test-virtual-modules.mjs';
import { appStyles } from './app-styles.mjs';
import { readFileSync } from 'node:fs';
import { pageAssets } from './page-assets.mjs';
import { installVirtualClock, VIRTUAL_CLOCK_ARGS } from './virtual-clock.mjs';

const entry = fileURLToPath(new URL('./session-switch-harness.jsx', import.meta.url));
const assets = {
  '.woff': 'dataurl',
  '.woff2': 'dataurl',
  '.ttf': 'dataurl',
  '.svg': 'dataurl',
  '.png': 'dataurl',
  '.jpg': 'dataurl',
  '.webm': 'empty',
};

/** The phone app's own sheet (bootstrap-styles.ts), which no other surface's rules read. */
const PHONE_SHEET = new URL('../mobile-web-runtime.css', import.meta.url);
const LEFT_OUT = 'is left out of the session-switch rig';

let built;
function bundle() {
  built ??= Promise.all([
    build({
      entryPoints: [entry],
      outfile: 'session-switch.js',
      bundle: true,
      write: false,
      format: 'iife',
      jsx: 'automatic',
      logLevel: 'silent',
      define: { 'process.env.NODE_ENV': '"production"', 'import.meta.url': '"http://localhost/renderer/"' },
      // Shared modules read the platform at load.
      banner: { js: 'var process = { platform: "win32", env: {}, argv: [], versions: {} };' },
      // The sheets the components import themselves (session-rail.css, ...) come out beside the script.
      loader: assets,
      // The side dock's import graph reaches main/remote-access-window.ts, whose electron import is dynamic and never runs here.
      external: ['electron'],
      plugins: [
        testVirtualModules,
        {
          name: 'worker-stub',
          setup(builder) {
            builder.onResolve({ filter: /\?raw$/ }, (args) => ({ path: args.path, namespace: 'raw-stub' }));
            builder.onLoad({ filter: /.*/, namespace: 'raw-stub' }, () => ({ contents: '', loader: 'text' }));
            builder.onResolve({ filter: /\?worker$/ }, (args) => ({ path: args.path, namespace: 'worker-stub' }));
            builder.onLoad({ filter: /.*/, namespace: 'worker-stub' }, () => ({
              contents: 'export default class {};',
              loader: 'js',
            }));
            // The editor, terminal, diagram, chart and PDF libraries, which only panes and cards no case here opens load:
            // left out, they would be most of the script every page parses. A case that reaches one fails at once with a
            // page error naming it.
            builder.onResolve({ filter: /^(monaco-editor|mermaid|echarts|unpdf|@xterm\/[^/]+)(\/|$)/ }, (args) => ({
              path: args.path,
              namespace: 'left-out',
            }));
            builder.onLoad({ filter: /.*/, namespace: 'left-out' }, (args) => ({
              contents: `const error = new Error(${JSON.stringify(`${args.path} ${LEFT_OUT}`)});
                setTimeout(() => { throw error; });
                throw error;`,
              loader: 'js',
            }));
          },
        },
      ],
    }).then((result) => ({
      script: result.outputFiles.find((file) => file.path.endsWith('.js')).text,
      imported: result.outputFiles.find((file) => file.path.endsWith('.css'))?.text ?? '',
    })),
    appStyles(),
  ]).then(([{ script, imported }, styles]) => pageAssets(script, `${styles}\n${imported}`));
  return built;
}

const PAGE =
  '<!doctype html><html><head><meta name="viewport" content="width=device-width, initial-scale=1"><style>html,body{height:100%;margin:0}</style></head><body>' +
  '<div class="app-shell"><div class="desktop-body"><main class="workspace">' +
  '<div id="root" style="display:contents"></div></main></div></div></body></html>';

/** The caller closes it. `virtualTime`: for pages opened so. `dpr`: the screen's own pixel ratio, for pages opened with
 *  `phoneApp`: they lay out and scroll in its device pixels, where an emulated ratio scrolls in whole CSS pixels. */
export function launchSwitchBrowser({ virtualTime = false, dpr = 0 } = {}) {
  return puppeteer.launch({
    ...(process.env.CHROME_PATH ? { executablePath: process.env.CHROME_PATH } : { channel: 'chrome' }),
    headless: true,
    args: [...(virtualTime ? VIRTUAL_CLOCK_ARGS : []), ...(dpr ? [`--force-device-scale-factor=${dpr}`] : [])],
  });
}

/** A fresh renderer showing one pane with a New Task draft. `run(fn, ...args)` evaluates in the page, where `rig` is
 *  the harness (`core`, `ws`, `view`, `frames`, `settle`, `wheel`). The Markdown body and the page's parser are loaded
 *  before it returns, as the app has them before it shows a transcript. `virtualTime`, for a case that waits out a
 *  deadline of the product: the page's time is virtual and passes only while a `run` is under way. Not for a case that
 *  reads composited frames, a running motion's state, or input typed while frames go by. `phoneApp`, with `phone`: the
 *  page as the phone app draws it (its runtime sheet and viewport variables), at the browser's own pixel ratio. */
export async function openSwitchPage(
  browser,
  { width = 1180, height = 820, phone = false, phoneApp = false, virtualTime = false } = {}
) {
  // A profile of its own: what the app keeps across windows (the chat text size a case set) is not what an earlier case
  // left.
  const profile = await browser.createBrowserContext();
  const [page, installAssets] = await Promise.all([profile.newPage(), bundle()]);
  const errors = [];
  let leftOut;
  // Rejects every wait on the page as soon as a case reaches a library left out of the bundle.
  const reached = new Promise((_, reject) => {
    leftOut = reject;
  });
  reached.catch(() => {});
  page.on('pageerror', (error) => {
    errors.push(
      String(error.stack ?? error)
        .split('\n')
        .slice(0, 4)
        .join(' <- ')
    );
    if (String(error.message ?? error).includes(LEFT_OUT)) leftOut(error);
  });
  const onPage = (promise) => Promise.race([promise, reached]);
  if (phone) await page.setUserAgent('Mozilla/5.0 (Linux; Android 14) Mobile Safari/537.36');
  await page.setViewport({ width, height, hasTouch: phone, ...(phoneApp ? { deviceScaleFactor: 0, isMobile: true } : {}) });
  // A real origin: stores that persist (font settings, panel state) refuse an opaque one.
  await page.setRequestInterception(true);
  page.on('request', (request) => request.respond({ contentType: 'text/html', body: PAGE }));
  await page.goto('http://mixdog.test/');
  if (phone) await page.evaluate(() => document.documentElement.setAttribute('data-mixdog-mobile-tabs', ''));
  if (virtualTime) await installVirtualClock(page);
  await onPage(installAssets(page, phoneApp ? readFileSync(PHONE_SHEET, 'utf8') : ''));
  if (phoneApp) await page.evaluate(() => window.rig.phoneViewport());
  await onPage(page.waitForSelector('.pane-cell', { timeout: 10_000 })).catch((error) => {
    throw new Error(`the workspace did not mount: ${errors.join('\n') || error.message}`);
  });
  if (virtualTime) await page.evaluate(() => window.virtualClock.hold());
  const run = (fn, ...args) =>
    onPage(
      virtualTime
        ? page.evaluate(
            (source, ...values) => window.virtualClock.during(() => new Function(`return (${source})`)()(...values)),
            fn.toString(),
            ...args
          )
        : page.evaluate(fn, ...args)
    );
  await run(async () => {
    await window.rig.loadParser();
    await window.rig.settle();
  });
  /** What every pane paints in each of `count` frames, `act(rig)` running in the first and `at[k](rig)` in the k-th,
   *  then once more when the panes have come to rest by their own signals (the last entry; `rest: false` leaves it
   *  out, for a case that ends with a request still unanswered). Each entry is one view per pane. */
  const frames = (act, { count = 12, at = {}, rest = true } = {}) =>
    run(
      async (source, total, later, settles) => {
        const call = (code) => new Function('rig', `return (${code})(rig)`)(window.rig);
        const hooks = Object.fromEntries(Object.entries(later).map(([frame, code]) => [frame, () => call(code)]));
        const painted = await window.rig.frames(total, () => call(source), hooks);
        if (!settles) return painted;
        await window.rig.settle();
        return [...painted, window.rig.view()];
      },
      act.toString(),
      count,
      Object.fromEntries(Object.entries(at).map(([frame, code]) => [frame, code.toString()])),
      rest
    );
  /** `act(rig)` in the page, then the views once the panes are at rest. */
  const act = async (fn, ...args) => {
    await run(fn, ...args);
    return run(async (paints) => {
      await window.rig.settle();
      const rested = window.rig.view();
      // The panes trace a visit as painted two frames after it is shown (use-session-entry-trace.ts): the frames pass
      // here, as none do between two runs in virtual time.
      for (let frame = 0; frame < paints; frame += 1) await new Promise(requestAnimationFrame);
      return rested;
    }, virtualTime ? 2 : 0);
  };
  /** The frames Chrome composites while `during()` runs (a screencast: what is painted, every layer and veil included,
   *  not a reading of the DOM), each `{ at, png }` with `at` its time on the page's wall clock (`rig.wallNow`). The first
   *  is what was painted before `during` began. Frames the compositor makes faster than they are acknowledged are
   *  dropped, never queued. */
  const cast = async (during) => {
    const cdp = await page.createCDPSession();
    const shots = [];
    let arrived = () => {};
    cdp.on('Page.screencastFrame', ({ data, metadata, sessionId }) => {
      shots.push({ at: metadata.timestamp * 1000, png: data });
      arrived();
      cdp.send('Page.screencastFrameAck', { sessionId }).catch(() => {});
    });
    /** A frame that shows the page as it is now: one with a mark in the window's corner, outside every pane, which goes
     *  up after all that is drawn already. A frame merely later in time may still be composited from the drawing before,
     *  its successor not yet rastered. The mark alternates: a page at rest composites nothing new. */
    const fresh = async () => {
      const area = { left: 0, top: page.viewport().height - 2, width: 2, height: 2 };
      let next = shots.length;
      await run(() => {
        const mark = document.createElement('div');
        mark.id = 'cast-mark';
        mark.style.cssText = 'position:fixed;left:0;bottom:0;width:2px;height:2px;z-index:99';
        document.body.append(mark);
        const tick = (at) => {
          mark.style.background = at % 2 ? 'rgb(0 255 0)' : 'rgb(0 254 0)';
          if (mark.isConnected) requestAnimationFrame(() => tick(at + 1));
        };
        tick(0);
      });
      for (; ; next += 1) {
        while (shots.length <= next) await new Promise((resolve) => (arrived = resolve));
        const [{ mark }] = await pixels([shots[next]], { area, colours: { mark: [0, 255, 0] } });
        if (mark > 0) break;
      }
      await run(() => document.getElementById('cast-mark').remove());
    };
    await cdp.send('Page.startScreencast', { format: 'png', everyNthFrame: 1 });
    try {
      await fresh();
      const result = await during();
      await fresh();
      return { result, shots: [...shots] };
    } finally {
      await cdp.send('Page.stopScreencast').catch(() => {});
      await cdp.detach().catch(() => {});
    }
  };
  /** Each frame of `shots` read by its pixels: `colours` counted over `area` (by name: how many of its pixels are that
   *  flat colour, within a channel tolerance), and the share of `compare`'s regions that differs from its frame (by name:
   *  `{ frame, box }`, a pixel differing when a channel moves by more than 16). */
  const pixels = (shots, { area, colours, compare = {} }) =>
    run(
      async (pngs, region, palette, against) => {
        const decode = async (png) => {
          const bytes = Uint8Array.fromBase64
            ? Uint8Array.fromBase64(png)
            : Uint8Array.from(atob(png), (char) => char.charCodeAt(0));
          const bitmap = await createImageBitmap(new Blob([bytes], { type: 'image/png' }));
          const canvas = new OffscreenCanvas(bitmap.width, bitmap.height);
          const context = canvas.getContext('2d', { willReadFrequently: true });
          context.drawImage(bitmap, 0, 0);
          bitmap.close();
          return context.getImageData(0, 0, canvas.width, canvas.height);
        };
        const images = [];
        for (const png of pngs) images.push(await decode(png));
        const scale = images[0].width / window.innerWidth;
        const span = (box) => ({
          left: Math.round(box.left * scale),
          top: Math.round(box.top * scale),
          right: Math.round((box.left + box.width) * scale),
          bottom: Math.round((box.top + box.height) * scale),
        });
        const box = span(region);
        const colours = Object.entries(palette);
        return images.map((image) => {
          const { data, width } = image;
          const counted = {};
          for (const [name, [r, g, b]] of colours) {
            let count = 0;
            for (let y = box.top; y < box.bottom; y += 1) {
              for (let x = box.left; x < box.right; x += 1) {
                const at = (y * width + x) * 4;
                if (
                  Math.abs(data[at] - r) <= 60 &&
                  Math.abs(data[at + 1] - g) <= 60 &&
                  Math.abs(data[at + 2] - b) <= 60
                )
                  count += 1;
              }
            }
            counted[name] = count;
          }
          const differs = {};
          for (const [name, { frame, box: where }] of Object.entries(against)) {
            const base = images[frame].data;
            const part = span(where);
            let changed = 0;
            for (let y = part.top; y < part.bottom; y += 1) {
              for (let x = part.left; x < part.right; x += 1) {
                const at = (y * width + x) * 4;
                if (
                  Math.abs(data[at] - base[at]) > 16 ||
                  Math.abs(data[at + 1] - base[at + 1]) > 16 ||
                  Math.abs(data[at + 2] - base[at + 2]) > 16
                )
                  changed += 1;
              }
            }
            differs[name] = changed / Math.max(1, (part.right - part.left) * (part.bottom - part.top));
          }
          return { ...counted, differs };
        });
      },
      shots.map((shot) => shot.png),
      area,
      colours,
      compare
    );
  return { page, errors, run, frames, act, cast, pixels, close: () => profile.close() };
}

/** One pane's view in every frame of `frames`. */
export const paneFrames = (frames, pane = 'pane-1') => frames.map((frame) => frame.find((view) => view.pane === pane));

/** The row keys a session of `turns` finished turns shows, oldest first (session-switch-harness.jsx `core.seed`). */
export function seededKeys(id, turns, { tools = 0 } = {}) {
  const keys = [];
  for (let n = 1; n <= turns; n += 1) {
    if (n > 1) keys.push(`${id}:gap:${id}-u${n}`);
    keys.push(`${id}:${id}-u${n}`);
    if (tools > 0) keys.push(`${id}:${id}-t${n}.0:tool-activity`);
    keys.push(`${id}:${id}-r${n}`);
  }
  return keys;
}
