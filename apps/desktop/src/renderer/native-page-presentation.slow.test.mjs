import assert from 'node:assert/strict';
import test from 'node:test';
import { fileURLToPath } from 'node:url';
import puppeteer from 'puppeteer-core';
import { launchPuppeteerBrowser } from '../../../../src/runtime/shared/browser-launch.mjs';
import { testVirtualModules } from '../../scripts/test-virtual-modules.mjs';
import { build, noLazyChunks } from './test-support/cached-build.mjs';
import { freshPage } from './test-support/shared-chrome.mjs';

/** The page's pane as the side panel frames it: rounded at the bottom, the zoom pill on it, a menu and a tooltip to come. */
const HARNESS = `
  import { createRoot } from 'react-dom/client';
  import { IsolatedBrowserView } from './IsolatedBrowserView';
  import { ZoomPill } from './ZoomPill';
  const frame = { documentId: 'p1:1', frameId: 'f1', webContentsId: 7, url: 'https://a.example/', title: '', loading: false,
    canGoBack: false, canGoForward: false, width: 400, height: 300, viewportWidth: 400, viewportHeight: 300 };
  window.asked = [];
  // Chrome would open a tab in front of this one.
  window.open = () => null;
  window.mixdogDesktop = {
    browserPageFrame: async () => frame,
    browserPageMetadata: async () => frame,
    browserPageControl: async () => {},
    browserPresentNative: async (_session, rect) => {
      window.asked.push(rect && [rect.x, rect.y, rect.width, rect.height]);
      return { enabled: true, shown: rect !== null };
    },
  };
  createRoot(document.getElementById('root')).render(
    <div className="browser-pane-content" style={{ position: 'relative', display: 'flex', width: 400, height: 300 }}>
      <IsolatedBrowserView sessionId="s" active native className="view" />
      <ZoomPill level={1} onChange={() => {}} />
    </div>
  );
  window.over = (style, text) => {
    const box = document.body.appendChild(document.createElement('div'));
    box.style.cssText = 'position:fixed;z-index:99;background:#222;' + style;
    box.textContent = text;
    return () => box.remove();
  };
`;

test('the page itself fills a pane with rounded corners, and leaves for anything drawn over it', async (t) => {
  const bundle = await build({
    stdin: { resolveDir: fileURLToPath(new URL('.', import.meta.url)), loader: 'tsx', contents: HARNESS },
    ...{ bundle: true, write: false, logLevel: 'error', format: 'iife', jsx: 'automatic', outdir: 'native-page' },
    define: { 'process.env.NODE_ENV': '"production"' },
    loader: { '.woff': 'dataurl', '.woff2': 'dataurl', '.ttf': 'dataurl', '.svg': 'dataurl', '.png': 'dataurl' },
    plugins: [testVirtualModules, noLazyChunks],
  });
  const [script, styles] = ['.js', '.css'].map((end) => bundle.outputFiles.find(({ path }) => path.endsWith(end)).text);
  const page = await freshPage(t, { launch: (options) => launchPuppeteerBrowser(puppeteer, options) });
  await page.setContent(
    `<!doctype html><style>${styles} body { margin: 0 } .view { width: 400px }</style>
     <div style="position:absolute;left:20px;top:10px;border-radius:12px;overflow:hidden"><div id="root"></div></div>`
  );
  await page.addScriptTag({ content: script });
  const last = (wanted) =>
    page.waitForFunction((want) => JSON.stringify(window.asked.at(-1)) === want, {}, JSON.stringify(wanted));
  const pane = [20, 10, 400, 300];
  await last(pane);
  for (const [style, text, gone] of [
    // Between the points a coarse look would take, and no target of the pointer.
    ['left:60px;top:40px;width:30px;height:12px;pointer-events:none', 'tip', null],
    ['left:0;top:0;width:900px;height:700px', '', null],
    ['left:60px;top:40px;width:30px;height:12px;opacity:0', 'unseen', pane],
    ['left:430px;top:40px;width:30px;height:12px', 'beside', pane],
  ]) {
    const remove = await page.evaluateHandle((style, text) => window.over(style, text), style, text);
    if (gone) {
      await new Promise((resolve) => setTimeout(resolve, 400));
      assert.deepEqual(await page.evaluate(() => window.asked.at(-1)), pane, text);
    } else await last(null);
    await remove.evaluate((take) => take());
    await last(pane);
  }
  await page.click('.browser-zoom-percent');
  await last(null);
});
