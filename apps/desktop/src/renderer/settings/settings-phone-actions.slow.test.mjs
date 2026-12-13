import assert from 'node:assert/strict';
import test from 'node:test';
import { fileURLToPath } from 'node:url';
import { build } from '../test-support/cached-build.mjs';
import puppeteer from 'puppeteer-core';

const lazyChunkBoundary = {
  name: 'lazy-chunk-boundary',
  setup(pluginBuild) {
    pluginBuild.onResolve({ filter: /.*/ }, (args) =>
      args.kind === 'dynamic-import' ? { path: args.path, external: true } : null
    );
  },
};

const ANDROID_UA =
  'Mozilla/5.0 (Linux; Android 14; Pixel 7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/130.0.0.0 Mobile Safari/537.36';

test('a phone Settings page lines its actions up: an icon action square, one height, a 40dp touch each', async (t) => {
  const resolveDir = fileURLToPath(new URL('..', import.meta.url));
  const [bundle, styles] = await Promise.all([
    build({
      stdin: {
        resolveDir,
        loader: 'tsx',
        contents: `
          import "./process-shim";
          import React from "react";
          import { createRoot } from "react-dom/client";
          import { SettingsView } from "./settings/SettingsView";

          // Every call answers like a capability AND is its own unsubscribe.
          const reply = () => {
            const answer = Promise.resolve({ value: {} });
            return Object.assign(() => {}, {
              then: (...handlers) => answer.then(...handlers),
              catch: (handler) => answer.catch(handler),
              finally: (handler) => answer.finally(handler),
            });
          };
          const api = new Proxy({}, { get: () => reply });
          createRoot(document.getElementById("root")).render(<SettingsView api={api} open onClose={() => {}} />);
        `,
      },
      bundle: true,
      write: false,
      outfile: 'settings-phone-actions.js',
      loader: {
        '.jpg': 'dataurl',
        '.png': 'dataurl',
        '.svg': 'dataurl',
        '.woff': 'dataurl',
        '.woff2': 'dataurl',
        '.webm': 'file',
      },
      format: 'iife',
      jsx: 'automatic',
      define: { 'process.env.NODE_ENV': '"production"', 'import.meta.url': '"http://mixdog.test/assets/index.js"' },
      plugins: [lazyChunkBoundary],
    }),
    build({
      stdin: {
        resolveDir,
        loader: 'css',
        contents:
          '@import "./font-faces.css"; @import "./ui/tokens.css"; @import "./desktop.css"; @import "./mobile-web-runtime.css";',
      },
      outfile: 'settings-phone-actions.css',
      bundle: true,
      write: false,
      loader: { '.woff': 'dataurl', '.woff2': 'dataurl', '.ttf': 'dataurl', '.svg': 'dataurl' },
    }),
  ]);
  const browser = await puppeteer.launch({
    ...(process.env.CHROME_PATH ? { executablePath: process.env.CHROME_PATH } : { channel: 'chrome' }),
    headless: true,
  });
  t.after(() => browser.close());
  const page = await browser.newPage();
  await page.emulateMediaFeatures([{ name: 'prefers-reduced-motion', value: 'reduce' }]);
  await page.setUserAgent(ANDROID_UA);
  await page.setViewport({ width: 412, height: 915, deviceScaleFactor: 2, isMobile: true, hasTouch: true });
  await page.setContent(
    '<!doctype html><html data-mixdog-mobile-tabs><head><meta name="viewport" content="width=device-width, initial-scale=1"></head><body><div id="root"></div></body></html>'
  );
  await page.addStyleTag({ content: 'html, body { margin: 0; }' });
  await page.addStyleTag({ content: styles.outputFiles[0].text });
  for (const file of bundle.outputFiles.filter((output) => output.path.endsWith('.css'))) {
    await page.addStyleTag({ content: file.text });
  }
  await page.addScriptTag({ content: bundle.outputFiles.find((file) => file.path.endsWith('.js')).text });

  await page.waitForSelector('.mixdog-settings__rail-group button[aria-label="Worktrees"]', { timeout: 5000 });
  await page.tap('.mixdog-settings__rail-group button[aria-label="Worktrees"]');
  await page.waitForSelector('.worktree-list-actions .settings-action', { timeout: 5000 });
  const actions = await page.evaluate(async () => {
    await document.fonts.ready;
    // Wait for Settings' entrance animation (mx-dialog-in scales from 0.98) to finish before reading boxes.
    await Promise.allSettled(
      document
        .getAnimations()
        .filter((animation) => animation.effect?.getComputedTiming().endTime !== Number.POSITIVE_INFINITY)
        .map((animation) => animation.finished)
    );
    const measure = (element) => {
      const box = element.getBoundingClientRect();
      const x = box.left + box.width / 2;
      const y = box.top + box.height / 2;
      const reach = [
        [x - 19.5, y],
        [x + 19.5, y],
        [x, y - 19.5],
        [x, y + 19.5],
      ];
      return {
        width: box.width,
        height: box.height,
        touch40: reach.every(([px, py]) => element.contains(document.elementFromPoint(px, py))),
      };
    };
    return {
      icon: measure(document.querySelector('.worktree-list-actions .extensions-action')),
      labelled: measure(document.querySelector('.worktree-list-actions .settings-action')),
    };
  });
  assert.equal(actions.icon.width, actions.icon.height, 'the icon action is square');
  assert.equal(actions.icon.height, actions.labelled.height, 'the icon and labelled actions stand at one height');
  assert.ok(actions.icon.touch40, 'the icon action takes a 40dp touch');
  assert.ok(actions.labelled.touch40, 'the labelled action takes a 40dp touch');
});
