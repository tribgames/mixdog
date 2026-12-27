// Usage (from apps/desktop):
//   node scripts/probes/part-shot.mjs <part.tsx> --out=<dir> [--eval=<file.js> ...] [--only=desktop|phone]
//     [--theme=dark|white] [--lang=en|ko|...]
// Draws one part of the renderer in headless Chrome at the desktop's and the phone's size, over the app's own styles and
// fonts, with no app, core or sign-in. `part.tsx` may stand anywhere: it default-exports a component that fills the page,
// and imports renderer modules as `@renderer/<path>`. What the part asks of the host it answers itself, on
// `window.mixdogDesktop`.
// Writes <out>/<size>.png, then for each --eval file (an async function body; its `return` value is printed under
// "results") <out>/<size>-<file name>.png.
import { mkdir, mkdtemp, readFile, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { basename, dirname, join, resolve } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { parseArgs } from 'node:util';
import puppeteer from 'puppeteer-core';

import {
  buildPuppeteerLaunchArgs,
  resolveBrowserLaunchOptions,
} from '../../src/renderer/test-support/browser-launch.mjs';
import { build } from '../../src/renderer/test-support/cached-build.mjs';
import { leftOutLibraries } from '../../src/renderer/test-support/left-out-libraries.mjs';
import { testVirtualModules } from '../test-virtual-modules.mjs';
import { PHONE_USER_AGENT, pageSettled } from './page-settled.mjs';

const SIZES = {
  desktop: {
    userAgent:
      'Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/140 Electron/38',
    viewport: { width: 1100, height: 900 },
  },
  phone: { userAgent: PHONE_USER_AGENT, viewport: { width: 412, height: 915, isMobile: true, hasTouch: true } },
};
const app = fileURLToPath(new URL('../..', import.meta.url));
const renderer = join(app, 'src/renderer');

const { values, positionals } = parseArgs({
  allowPositionals: true,
  options: {
    out: { type: 'string' },
    eval: { type: 'string', multiple: true, default: [] },
    only: { type: 'string' },
    theme: { type: 'string', default: 'dark' },
    lang: { type: 'string', default: 'en' },
  },
});
if (positionals.length !== 1 || !values.out || (values.only && !SIZES[values.only]))
  throw new Error('usage: part-shot.mjs <part.tsx> --out=<dir> [--eval=<file.js> ...] [--only=desktop|phone]');
const part = resolve(positionals[0]);
const out = resolve(values.out);
const steps = await Promise.all(
  values.eval.map(async (file) => ({
    name: basename(file).replace(/\.[^.]+$/, ''),
    body: `(async () => { ${await readFile(file, 'utf8')} \n})()`,
  }))
);

const ENTRY = `
  import './process-shim';
  import { initUiLanguage, setUiLanguagePreference } from './i18n';
  import './font-faces-styles';
  import './bootstrap-styles';
  import { createElement } from 'react';
  import { createRoot } from 'react-dom/client';
  import { applyDesktopThemePreference } from './desktop-theme';
  import { installMobileSurfaceMarker } from './mobile-surface';
  window.mixdogDesktop = { invokeCapability: async () => ({ value: null }), perfLog() {} };
  installMobileSurfaceMarker();
  applyDesktopThemePreference(${JSON.stringify(values.theme)});
  setUiLanguagePreference(${JSON.stringify(values.lang)});
  // Labels made as a module loads take the language set before it.
  window.drawn = initUiLanguage().then(async () => {
    const { default: Part } = await import(${JSON.stringify(part)});
    createRoot(document.getElementById('root')).render(createElement(Part));
  });
`;

const site = await mkdtemp(join(tmpdir(), 'mixdog-part-'));
let browser;
try {
  const { outputFiles } = await build({
    stdin: { contents: ENTRY, loader: 'tsx', resolveDir: renderer },
    outdir: site,
    entryNames: 'part',
    bundle: true,
    splitting: true,
    write: false,
    format: 'esm',
    jsx: 'automatic',
    logLevel: 'error',
    alias: { '@renderer': renderer },
    nodePaths: [join(app, 'node_modules'), join(app, '../../node_modules')],
    define: { 'process.env.NODE_ENV': '"development"' },
    loader: Object.fromEntries(
      ['.svg', '.png', '.jpg', '.webp', '.gif', '.webm', '.woff', '.woff2', '.ttf'].map((kind) => [kind, 'file'])
    ),
    plugins: [testVirtualModules, leftOutLibraries],
  });
  for (const { path, contents } of outputFiles) {
    await mkdir(dirname(path), { recursive: true });
    await writeFile(path, contents);
  }
  const sheets = outputFiles.filter(({ path }) => path.endsWith('.css')).map(({ path }) => basename(path));
  const index = join(site, 'index.html');
  await writeFile(
    index,
    `<!doctype html><html><head><meta charset="utf-8"><meta name="viewport" content="width=device-width, initial-scale=1">
    ${sheets.map((sheet) => `<link rel="stylesheet" href="./${sheet}">`).join('')}
    <script type="module" src="./part.js"></script></head><body><div id="root"></div></body></html>`
  );
  await mkdir(out, { recursive: true });

  browser = await puppeteer.launch({
    ...resolveBrowserLaunchOptions(),
    headless: true,
    args: buildPuppeteerLaunchArgs(['--allow-file-access-from-files']),
  });
  const files = [];
  const results = {};
  const problems = [];
  for (const size of values.only ? [values.only] : Object.keys(SIZES)) {
    const page = await (await browser.createBrowserContext()).newPage();
    page.on('pageerror', (error) => problems.push(`${size}: ${error.stack ?? error}`));
    page.on('console', (message) => message.type() === 'error' && problems.push(`${size}: ${message.text()}`));
    await page.emulate(SIZES[size]);
    await page.goto(pathToFileURL(index).href);
    await page.evaluate(() => window.drawn);
    const shoot = async (name) => {
      if (!(await page.evaluate(pageSettled))) problems.push(`${name}: the page was still changing after 3 s`);
      const file = join(out, `${name}.png`);
      await page.screenshot({ path: file });
      files.push(file);
    };
    await shoot(size);
    for (const { name, body } of steps) {
      results[`${size}-${name}`] = await page.evaluate(body);
      await shoot(`${size}-${name}`);
    }
  }
  console.log(JSON.stringify({ files, results, problems }));
} finally {
  await browser?.close();
  await rm(site, { recursive: true, force: true });
}
