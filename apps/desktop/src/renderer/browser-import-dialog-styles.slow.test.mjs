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

async function show(t, { root = '', ...viewport }) {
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
  t.after(() => assert.deepEqual(errors, []));
  await page.emulateMediaFeatures([{ name: 'prefers-reduced-motion', value: 'reduce' }]);
  await page.setViewport(viewport);
  await page.setContent(`<!doctype html><html ${root}><body style="margin:0"><div id="root"></div></body></html>`);
  await page.addStyleTag({ content: styles.outputFiles[0].text });
  const css = bundle.outputFiles.find((file) => file.path.endsWith('.css'));
  if (css) await page.addStyleTag({ content: css.text });
  await page.addScriptTag({ content: 'window.process = { env: {}, platform: "win32", argv: [], versions: {} };' });
  await page.addScriptTag({ content: bundle.outputFiles.find((file) => file.path.endsWith('.js')).text });
  await page.waitForSelector('.browser-import-dialog .browser-import-item');
  return page;
}

test('raised over Settings before the browser pane has loaded, the import dialog is drawn as its card', async (t) => {
  const page = await show(t, { width: 1200, height: 800 });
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
  assert.ok(card.width <= 440, `the card's width: ${card.width}`);
  assert.notEqual(card.background, 'rgba(0, 0, 0, 0)', 'the card has its plate');
  assert.notEqual(card.radius, '0px', 'the card has its corners');
  assert.equal(card.primaryHeight, 32, 'the import button has its height');
});

test('on a phone it is a page behind a back arrow, and ends where the keyboard begins', async (t) => {
  const page = await show(t, { width: 390, height: 800, root: 'data-mixdog-mobile-tabs' });
  const box = (keyboard) =>
    page.evaluate(async (keyboard) => {
      const { documentElement: root } = document;
      if (keyboard) root.dataset.mixdogKeyboard = 'open';
      root.style.setProperty('--mx-visible-height', keyboard ? '480px' : '800px');
      await Promise.allSettled(document.getAnimations().map((running) => running.finished));
      const { left, top, width, height } = document.querySelector('.browser-import-dialog').getBoundingClientRect();
      return [left, top, width, height];
    }, keyboard);
  assert.deepEqual(await box(false), [0, 0, 390, 800]);
  assert.deepEqual(await box(true), [0, 0, 390, 480]);
});
