import assert from 'node:assert/strict';
import test from 'node:test';
import { fileURLToPath } from 'node:url';
import { build } from './test-support/cached-build.mjs';
import puppeteer from 'puppeteer-core';

const resolveDir = fileURLToPath(new URL('.', import.meta.url));
const loader = { '.woff': 'dataurl', '.woff2': 'dataurl', '.ttf': 'dataurl', '.svg': 'dataurl' };

// The dialog alone with what every window loads: Settings raises it before the browser pane (and anything it loads) ever has.
const HARNESS = `
  import { flushSync } from 'react-dom';
  import { createRoot } from 'react-dom/client';
  import { BrowserImportDialog } from './BrowserImportDialog';

  window.mixdogDesktop = {
    browserProfileImportSources: async () => [{
      id: 'chrome',
      name: 'Google Chrome',
      profiles: [{ id: 'Default', name: 'Person 1' }],
      supports: { passwords: true, cookies: true, history: true },
    }],
    onBrowserProfileImportProgress: () => () => {},
  };
  flushSync(() => createRoot(document.getElementById('root')).render(
    <BrowserImportDialog open layer="settings" onClose={() => {}} />
  ));
`;

test('raised over Settings before the browser pane has loaded, the import dialog is drawn as its card', async (t) => {
  const [bundle, styles] = await Promise.all([
    build({
      stdin: { resolveDir, loader: 'tsx', contents: HARNESS },
      outfile: 'browser-import-dialog-styles.js',
      bundle: true,
      write: false,
      format: 'iife',
      jsx: 'automatic',
      define: { 'process.env.NODE_ENV': '"production"', 'import.meta.url': '"http://localhost/renderer/"' },
      loader,
    }),
    build({
      stdin: {
        resolveDir,
        loader: 'css',
        contents:
          '@import "./font-faces.css"; @import "./ui/tokens.css"; @import "./styles.css"; @import "./desktop.css";',
      },
      outfile: 'browser-import-dialog-base.css',
      bundle: true,
      write: false,
      loader,
    }),
  ]);
  const browser = await puppeteer.launch({
    ...(process.env.CHROME_PATH ? { executablePath: process.env.CHROME_PATH } : { channel: 'chrome' }),
    headless: true,
  });
  t.after(() => browser.close());
  const page = await browser.newPage();
  const errors = [];
  page.on('pageerror', (error) => errors.push(error.message));
  await page.setViewport({ width: 1200, height: 800 });
  await page.setContent('<!doctype html><html><body style="margin:0"><div id="root"></div></body></html>');
  await page.addStyleTag({ content: styles.outputFiles[0].text });
  const css = bundle.outputFiles.find((file) => file.path.endsWith('.css'));
  if (css) await page.addStyleTag({ content: css.text });
  await page.addScriptTag({ content: 'window.process = { env: {}, platform: "win32", argv: [], versions: {} };' });
  await page.addScriptTag({ content: bundle.outputFiles.find((file) => file.path.endsWith('.js')).text });
  await page.waitForSelector('.browser-import-dialog .browser-import-item');
  const card = await page.evaluate(() => {
    const dialog = document.querySelector('.browser-import-dialog');
    const style = getComputedStyle(dialog);
    const primary = document.querySelector('.browser-import-primary').getBoundingClientRect();
    return {
      width: dialog.getBoundingClientRect().width,
      background: style.backgroundColor,
      radius: style.borderTopLeftRadius,
      primaryHeight: primary.height,
    };
  });
  assert.deepEqual(errors, []);
  assert.ok(card.width <= 440, `the card's width: ${card.width}`);
  assert.notEqual(card.background, 'rgba(0, 0, 0, 0)', 'the card has its plate');
  assert.notEqual(card.radius, '0px', 'the card has its corners');
  assert.equal(card.primaryHeight, 32, 'the import button has its height');
});
